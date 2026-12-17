//! 跟鼠平滑放大虚拟镜头（防越界硬钳制 + 弹簧阻尼）与 AI 可视化配置规范化回归测试。
//!
//! @author kongweiguang

use nndesk_domain::{
    AutoZoomCamera, AutoZoomTriggerMode, TutorialAiConfig, TutorialAiProviderPreset,
    TutorialRecordRegion, TutorialVideoQualityPreset, TutorialVideoRecordConfig,
    ZoomTimelineSegment, clamp_viewport_inside_region,
};

#[test]
fn clamped_viewport_never_exceeds_recording_region_even_at_corners_or_out_of_bounds() {
    let (rw, rh) = (1920u32, 1080u32);
    for zoom in [1.0, 1.5, 1.75, 2.0, 2.5, 4.0] {
        for (cx, cy) in [
            (0.0, 0.0),
            (1920.0, 0.0),
            (0.0, 1080.0),
            (1920.0, 1080.0),
            (-500.0, -300.0),
            (4000.0, 3000.0),
            (960.0, 540.0),
        ] {
            let vp = clamp_viewport_inside_region(rw, rh, cx, cy, zoom);
            assert!(vp.x >= 0.0, "x 不得小于 0：{vp:?}");
            assert!(vp.y >= 0.0, "y 不得小于 0：{vp:?}");
            assert!(
                vp.x + vp.width <= f64::from(rw) + 1e-6,
                "右边界绝不能超出录制宽度：{vp:?}"
            );
            assert!(
                vp.y + vp.height <= f64::from(rh) + 1e-6,
                "底边界绝不能超出录制高度：{vp:?}"
            );
        }
    }
}

#[test]
fn auto_zoom_camera_springs_smoothly_on_click_and_recovers_without_overflow() {
    let cfg = TutorialVideoRecordConfig {
        record_video: true,
        auto_zoom_follow_cursor: true,
        zoom_scale_x100: 200,
        zoom_hold_ms: 1_200,
        quality_preset: TutorialVideoQualityPreset::Balanced,
        show_click_ripple: true,
        promo_backdrop: true,
        vector_cursor_overlay: true,
        zoom_trigger_mode: AutoZoomTriggerMode::ClickFollow,
        show_live_viewfinder_hud: false,
        adaptive_sharpen_on_zoom: true,
        record_mic_audio: false,
        record_system_audio: false,
        capture_region: Some(TutorialRecordRegion {
            x: 100,
            y: 80,
            width: 1280,
            height: 720,
        }),
    };
    let mut cam = AutoZoomCamera::new(1280, 720, &cfg);

    // 点击贴近右下角的位置，模拟 30fps 推进 30 帧（1秒）
    cam.notify_click(100, 1260.0, 710.0);
    assert_eq!(cam.active_ripples(150).len(), 1);

    let mut max_zoom = 1.0_f64;
    for i in 1..=30u64 {
        let now_ms = 100 + i * 33;
        let vp = cam.step(1.0 / 30.0, now_ms, 1275.0, 715.0);
        max_zoom = max_zoom.max(vp.zoom);
        assert!(vp.x >= 0.0 && vp.y >= 0.0);
        assert!(vp.x + vp.width <= 1280.0 + 1e-6);
        assert!(vp.y + vp.height <= 720.0 + 1e-6);
    }
    assert!(max_zoom > 1.85, "点击后镜头应平滑推进接近 2.0x，实际 {max_zoom}");

    // 超过 hold_ms 后再推进 2 秒，镜头应平滑回退到 1.0x 全景
    let mut final_vp = cam.step(1.0 / 30.0, 1400, 640.0, 360.0);
    for i in 1..=60u64 {
        final_vp = cam.step(1.0 / 30.0, 1400 + i * 33, 640.0, 360.0);
    }
    assert!(
        final_vp.zoom < 1.05,
        "空闲超时后镜头应平滑恢复 1.0x，实际 {}",
        final_vp.zoom
    );
    assert!(cam.active_ripples(2000).is_empty(), "点击涟漪应按期消散");
}

#[test]
fn tutorial_ai_config_presets_and_url_normalization_work() {
    let mut cfg = TutorialAiConfig::default();
    assert!(!cfg.is_configured());

    cfg.apply_preset(TutorialAiProviderPreset::Ollama);
    assert!(cfg.is_configured(), "本地 Ollama 应允许免 API Key 就绪");
    assert!(cfg.enable_vision);

    cfg.apply_preset(TutorialAiProviderPreset::DeepSeek);
    assert!(!cfg.is_configured(), "云端模型未填 API Key 时不得标记就绪");
    cfg.api_key = "sk-test-123".to_owned();
    assert!(cfg.is_configured());

    cfg.api_url = "https://api.example.com".to_owned();
    assert_eq!(
        cfg.normalized_chat_completions_url(),
        "https://api.example.com/v1/chat/completions"
    );
    cfg.api_url = "https://api.example.com/v1/".to_owned();
    assert_eq!(
        cfg.normalized_chat_completions_url(),
        "https://api.example.com/v1/chat/completions"
    );
}

#[test]
fn video_record_config_audio_track_flags_and_labels_work() {
    let mut cfg = TutorialVideoRecordConfig::default();
    assert!(!cfg.wants_audio());
    assert_eq!(cfg.audio_mode_label(), "纯画面无音轨");

    cfg.record_mic_audio = true;
    assert!(cfg.wants_audio());
    assert_eq!(cfg.audio_mode_label(), "麦克风旁白 (AAC)");

    cfg.record_system_audio = true;
    assert_eq!(cfg.audio_mode_label(), "麦克风 + 系统声 (AAC)");

    cfg.record_mic_audio = false;
    assert_eq!(cfg.audio_mode_label(), "系统声音 (AAC)");
}

#[test]
fn manual_hotkey_and_smart_auto_timeline_script_replay_work() {
    // 1. 手动热键模式下点击不自动放大，Alt+Z 锁定放大后再按 Alt+Z 退回全景
    let cfg = TutorialVideoRecordConfig {
        zoom_trigger_mode: AutoZoomTriggerMode::ManualHotkey,
        zoom_scale_x100: 160,
        ..TutorialVideoRecordConfig::default()
    };
    let mut cam = AutoZoomCamera::new(1920, 1080, &cfg);
    cam.notify_click(100, 960.0, 540.0);
    let vp_after_click = cam.step(1.0 / 30.0, 200, 960.0, 540.0);
    assert!(vp_after_click.zoom < 1.01, "手动热键模式下点击不得误触发放大");

    assert!(cam.toggle_manual_zoom(300, 500.0, 300.0));
    let mut locked_vp = vp_after_click;
    for i in 1..=25u64 {
        locked_vp = cam.step(1.0 / 30.0, 300 + i * 33, 520.0, 310.0);
    }
    assert!(locked_vp.zoom > 1.5, "Alt+Z 手动锁定后应推进至目标倍率");
    assert!(cam.live_status(1_100).manual_locked);

    assert!(!cam.toggle_manual_zoom(1_500, 520.0, 310.0));
    let timeline = cam.finish_timeline(2_000);
    assert_eq!(timeline.len(), 1);
    assert_eq!(timeline[0].trigger_source, "Alt+Z 手动锁定");
    assert_eq!(timeline[0].zoom_x100, 160);

    // 2. 禁用时间轴片段后按脚本回放应保持 1.0x 全景
    let mut disabled_segments = timeline.clone();
    disabled_segments[0].enabled = false;
    let mut replay = AutoZoomCamera::new(1920, 1080, &cfg);
    for i in 0..40u64 {
        let vp = replay.step_with_script(1.0 / 30.0, i * 33, &disabled_segments);
        assert!((vp.zoom - 1.0).abs() < 1e-4, "禁用的放大段重渲染时必须恢复 1.0× 全景");
    }
}

/// 在同一个工具栏内移动、连续点击时，相对静止参考镜头不应产生二次摇移。
#[test]
fn nearby_actions_keep_the_clicked_composition() {
    let cfg = TutorialVideoRecordConfig::default();
    let mut camera = AutoZoomCamera::new(1920, 1080, &cfg);
    camera.notify_click(0, 960.0, 540.0);
    let mut reference = camera.clone();
    let mut max_drift = 0.0_f64;
    for frame in 1..=120 {
        let now = frame * 1000 / 60;
        let direction = if (frame / 12) % 2 == 0 { 1.0 } else { -1.0 };
        let x = 960.0 + direction * 96.0;
        let y = 540.0 - direction * 48.0;
        if frame % 24 == 0 {
            camera.notify_click(now, x, y);
        }
        let actual = camera.step(1.0 / 60.0, now, x, y);
        let still = reference.step(1.0 / 60.0, now, 960.0, 540.0);
        max_drift = max_drift.max((actual.x - still.x).hypot(actual.y - still.y));
    }
    assert!(max_drift < 0.01, "邻近操作带动画面偏移 {max_drift:.3} 源像素");
    let segments = camera.finish_timeline(2000);
    assert_eq!(segments.len(), 1);
    assert_eq!((segments[0].focus_x_norm, segments[0].focus_y_norm), (5000, 5000));
}

/// 四角推进和回退期间都要看见点击点，缩放与平移不能互相追赶。
#[test]
fn edge_click_stays_in_view_through_push_and_pull() {
    let cfg = TutorialVideoRecordConfig {
        zoom_trigger_mode: AutoZoomTriggerMode::ClickFollow,
        zoom_scale_x100: 200,
        zoom_hold_ms: 1200,
        ..TutorialVideoRecordConfig::default()
    };
    for fps in [15_u64, 30, 60, 120] {
        for (x, y) in [(1.0, 1.0), (1919.0, 1.0), (1.0, 1079.0), (1919.0, 1079.0)] {
            let mut camera = AutoZoomCamera::new(1920, 1080, &cfg);
            camera.notify_click(0, x, y);
            let mut cropped = 0;
            for frame in 1..=fps * 3 {
                let now = frame * 1000 / fps;
                let vp = camera.step(1.0 / fps as f64, now, x, y);
                if x < vp.x || x > vp.x + vp.width || y < vp.y || y > vp.y + vp.height {
                    cropped += 1;
                }
            }
            assert_eq!(cropped, 0, "{fps} FPS，角落 ({x}, {y}) 被裁掉的帧数");
        }
    }
}

/// 在重剪页面选了高于全局预设的倍率，段落完结后也应沿曲线平稳拉回全景。
#[test]
fn edited_zoom_above_default_never_snaps_at_segment_end() {
    let cfg = TutorialVideoRecordConfig::default();
    let mut camera = AutoZoomCamera::new(1920, 1080, &cfg);
    let script = [ZoomTimelineSegment {
        id: 1,
        start_ms: 0,
        end_ms: 1000,
        zoom_x100: 250,
        focus_x_norm: 7000,
        focus_y_norm: 4900,
        trigger_source: "自定焦点".into(),
        enabled: true,
    }];
    let mut last = 1.0;
    for frame in 1..=60 {
        last = camera.step_with_script(1.0 / 60.0, frame * 1000 / 60, &script).zoom;
    }
    assert!(last > 2.49);
    let first_exit = camera.step_with_script(1.0 / 60.0, 1017, &script).zoom;
    assert!((0.0..0.06).contains(&(last - first_exit)), "首次退镜 {last:.4} → {first_exit:.4}");
}

/// 水平拖动时的垂直小偏差不应带偏另一轴，转向后在缓冲区内折返也不应拉回镜头。
#[test]
fn dragging_follows_one_axis_without_reversing_on_small_corrections() {
    let cfg = TutorialVideoRecordConfig {
        zoom_scale_x100: 200,
        ..TutorialVideoRecordConfig::default()
    };
    for fps in [15_u64, 30, 60, 120] {
        let dt = 1.0 / fps as f64;
        let mut camera = AutoZoomCamera::new(1920, 1080, &cfg);
        assert!(camera.toggle_manual_zoom(0, 960.0, 540.0));
        for frame in 1..=2 * fps {
            camera.step(dt, frame * 1000 / fps, 960.0, 540.0);
        }
        let mut previous = 480.0;
        for frame in 1..=2 * fps {
            let x = if frame <= fps {
                960.0 + 900.0 * frame as f64 / fps as f64
            } else {
                1860.0 - 120.0 * (frame - fps) as f64 / fps as f64
            };
            let y = if frame % 2 == 0 { 575.0 } else { 505.0 };
            let vp = camera.step(dt, 2000 + frame * 1000 / fps, x, y);
            assert!(vp.x >= previous - 0.001, "拖动时镜头反向 {previous} → {}", vp.x);
            assert!((vp.y - 270.0).abs() < 0.001);
            assert!(x >= vp.x && x < vp.x + vp.width);
            previous = vp.x;
        }
        assert!(previous > 940.0);
        // 录制窗口之外的鼠标移动不会驱动镜头，回到另一角时要立刻看见光标。
        let outside = camera.step(dt, 4100, -100.0, 500.0);
        assert!((outside.x - previous).abs() < 0.01);
        let opposite = camera.step(dt, 4200, 4.0, 1077.0);
        assert!(opposite.x <= 4.0 && opposite.y + opposite.height >= 1077.0);
    }
}

/// 固定点击点的整段动画按实际时间推进，各种帧率在相同时间戳应投影到相同的像素。
#[test]
fn a_stationary_focus_follows_the_same_arc_across_frame_rates() {
    let cfg = TutorialVideoRecordConfig {
        zoom_scale_x100: 225,
        ..TutorialVideoRecordConfig::default()
    };
    let sample = |fps: u64| {
        let mut camera = AutoZoomCamera::new(2560, 1440, &cfg);
        camera.notify_click(0, 1920.0, 405.0);
        let mut path = Vec::new();
        for frame in 1..=fps {
            let vp = camera.step(1.0 / fps as f64, frame * 1000 / fps, 1920.0, 405.0);
            if frame % (fps / 15) == 0 {
                path.push(vp);
            }
        }
        path
    };
    let reference = sample(15);
    for fps in [30, 60, 120] {
        for (expected, actual) in reference.iter().zip(sample(fps)) {
            assert!((expected.zoom - actual.zoom).abs() < 1e-6);
            assert!((expected.x - actual.x).hypot(expected.y - actual.y) < 0.001);
        }
    }
}

/// 快速切换时立即平稳换向，片段终点采用闭区间，重剪不能把两次手动特写粘在一起。
#[test]
fn short_manual_toggles_do_not_overshoot_or_merge_time_ranges() {
    let cfg = TutorialVideoRecordConfig {
        zoom_trigger_mode: AutoZoomTriggerMode::ManualHotkey,
        zoom_scale_x100: 200,
        ..TutorialVideoRecordConfig::default()
    };
    let mut camera = AutoZoomCamera::new(1280, 720, &cfg);
    let mut path = Vec::new();
    for now in (0..=280).step_by(20) {
        if matches!(now, 0 | 80 | 120 | 200) {
            camera.toggle_manual_zoom(now, 320.0, 180.0);
        }
        let vp = camera.step(0.02, now, 320.0, 180.0);
        if let Some(previous) = path.last() {
            if camera.live_status(now).manual_locked {
                assert!(vp.zoom >= *previous);
            } else {
                assert!(vp.zoom <= *previous);
            }
        }
        path.push(vp.zoom);
    }
    let segments = camera.finish_timeline(280);
    assert_eq!(segments.len(), 2);
    assert_eq!((segments[0].start_ms, segments[0].end_ms), (0, 79));
    assert_eq!((segments[1].start_ms, segments[1].end_ms), (120, 199));
    let mut replay = AutoZoomCamera::new(1280, 720, &cfg);
    for (now, zoom) in (0..=280).step_by(20).zip(path) {
        assert_eq!(replay.step_with_script(0.02, now, &segments).zoom, zoom);
    }
}

/// 逐帧光标驱动原片回放，连续跟随不会把最后一次移动写成整段的入镜焦点。
#[test]
fn tracked_replay_matches_live_and_honors_reframed_manual_segments() {
    let cfg = TutorialVideoRecordConfig::default();
    for manual in [false, true] {
        let mut camera = AutoZoomCamera::new(1920, 1080, &cfg);
        camera.notify_click(0, 150.0, 1070.0);
        assert!(!camera.live_status(0).is_following);
        if manual {
            camera.toggle_manual_zoom(100, 480.0, 540.0);
        } else {
            camera.notify_click(100, 480.0, 540.0);
        }
        let mut path = Vec::new();
        for frame in 0..=100 {
            let now = 100 + frame * 1000 / 30;
            let x = 480.0 + 24.0 * (frame as f64 - 15.0).clamp(0.0, 58.0);
            if frame == 55 {
                camera.notify_keyboard_activity(now);
            }
            if manual && frame == 87 {
                camera.toggle_manual_zoom(now, x, 540.0);
            }
            let viewport = camera.step(1.0 / 30.0, now, x, 540.0);
            if frame == 72 {
                assert!(camera.live_status(now).is_following);
            }
            path.push((now, x, viewport));
        }
        let mut segments = camera.finish_timeline(3500);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].focus_x_norm, 2500);
        let mut replay = AutoZoomCamera::new(1920, 1080, &cfg);
        for &(now, x, vp) in &path {
            let rendered = replay.step_with_script_and_cursor(1.0 / 30.0, now, &segments, x, 540.0);
            assert_eq!(vp, rendered, "原片回放在 {now}ms 偏离实录");
        }
        segments[0].focus_x_norm = 7500;
        if !manual {
            segments[0].trigger_source = "指定焦点".into();
        }
        let mut edited = AutoZoomCamera::new(1920, 1080, &cfg);
        let mut fixed = AutoZoomCamera::new(1920, 1080, &cfg);
        for &(now, x, _) in &path {
            let rendered = edited.step_with_script_and_cursor(1.0 / 30.0, now, &segments, x, 540.0);
            assert_eq!(rendered, fixed.step_with_script(1.0 / 30.0, now, &segments));
        }
    }
}
