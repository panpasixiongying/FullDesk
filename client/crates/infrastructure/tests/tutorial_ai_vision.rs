//! 图文教程工作室配置持久化、多模态 Vision 请求体构建与 MP4 产物挂载回归测试。

use nndesk_domain::{
    TutorialActionKind, TutorialAiConfig, TutorialAiProviderPreset, TutorialVideoArtifact,
    TutorialVideoQualityPreset, TutorialVideoRecordConfig,
};
use nndesk_infrastructure::{TutorialRecorderService, build_openai_polish_request_body};
use tempfile::TempDir;

fn make_tiny_png() -> Vec<u8> {
    let mut rgba = vec![0u8; 32 * 24 * 4];
    for px in rgba.as_chunks_mut::<4>().0 {
        px[0] = 30;
        px[1] = 144;
        px[2] = 255;
        px[3] = 255;
    }
    let mut out = Vec::new();
    let enc = image::codecs::png::PngEncoder::new(&mut out);
    image::ImageEncoder::write_image(enc, &rgba, 32, 24, image::ExtendedColorType::Rgba8)
        .expect("encode png");
    out
}

#[test]
fn studio_config_persists_ai_and_video_settings_and_builds_vision_payload() {
    let tmp = TempDir::new().expect("tempdir");
    let svc = TutorialRecorderService::new(tmp.path().to_path_buf());

    let mut ai_cfg = TutorialAiConfig::default();
    ai_cfg.apply_preset(TutorialAiProviderPreset::Qwen);
    ai_cfg.api_key = "sk-qwen-test".to_owned();
    let snap = svc
        .update_ai_config(ai_cfg.clone())
        .expect("save ai config");
    assert!(snap.external_ai_configured);
    assert_eq!(snap.ai_config.model, "qwen-vl-plus");

    let video_cfg = TutorialVideoRecordConfig {
        record_video: true,
        auto_zoom_follow_cursor: true,
        zoom_scale_x100: 200,
        zoom_hold_ms: 2_500,
        quality_preset: TutorialVideoQualityPreset::Cinema,
        show_click_ripple: true,
        promo_backdrop: true,
        vector_cursor_overlay: true,
        zoom_trigger_mode: nndesk_domain::AutoZoomTriggerMode::SmartAuto,
        show_live_viewfinder_hud: true,
        adaptive_sharpen_on_zoom: true,
        record_mic_audio: true,
        record_system_audio: false,
        capture_region: None,
    };
    svc.update_video_config(video_cfg.clone())
        .expect("save video config");

    // 重新实例化服务，确认 studio_config.json 持久化生效
    let reloaded = TutorialRecorderService::new(tmp.path().to_path_buf());
    let reloaded_snap = reloaded.snapshot();
    assert_eq!(reloaded_snap.ai_config, ai_cfg);
    assert_eq!(reloaded_snap.video_config, video_cfg);

    // 录制一步带 PNG 截图的步骤，校验多模态 Vision 请求体携带 image_url data URI
    reloaded.start_recording(Some("Vision 测试教程")).expect("start");
    let png = make_tiny_png();
    reloaded
        .append_captured_step(
            TutorialActionKind::LeftClick,
            "设置".to_owned(),
            "保存".to_owned(),
            "Button".to_owned(),
            None,
            Some((16, 12)),
            (32, 24),
            Some(&png),
        )
        .expect("append step");
    let active_dir = reloaded.active_tutorial_dir().expect("active dir");
    let doc = reloaded
        .snapshot()
        .active_tutorial
        .expect("active doc");

    let vision_body = build_openai_polish_request_body("qwen-vl-plus", &doc, &active_dir, true);
    let content_arr = vision_body["messages"][1]["content"]
        .as_array()
        .expect("开启 Vision 时 content 应为多模态数组");
    assert!(
        content_arr.iter().any(|part| {
            part["type"] == "image_url"
                && part["image_url"]["url"]
                    .as_str()
                    .is_some_and(|u| u.starts_with("data:image/png;base64,"))
        }),
        "多模态请求体必须包含 base64 PNG image_url"
    );

    let text_body = build_openai_polish_request_body("deepseek-chat", &doc, &active_dir, false);
    assert!(
        text_body["messages"][1]["content"].is_string(),
        "关闭 Vision 时应发送纯文本 content"
    );

    // 校验 MP4 视频产物绑定与持久化
    let artifact = TutorialVideoArtifact {
        file_name: "recording.mp4".to_owned(),
        full_path: active_dir.join("recording.mp4").to_string_lossy().into_owned(),
        duration_ms: 12_500,
        file_size_bytes: 1_048_576,
        width: 1920,
        height: 1080,
        fps: 60,
        frame_count: 750,
        auto_zoom_used: true,
        encoder_label: "H.264 硬件编码 (Nvenc)".to_owned(),
        has_audio: true,
        audio_summary: "麦克风旁白 (AAC 128k)".to_owned(),
        zoom_segments: Vec::new(),
        raw_source_path: None,
        timeline_json_path: None,
    };
    let with_video = reloaded
        .attach_video_artifact(artifact.clone())
        .expect("attach video");
    assert_eq!(
        with_video.active_tutorial.and_then(|d| d.video_artifact),
        Some(artifact)
    );
}
