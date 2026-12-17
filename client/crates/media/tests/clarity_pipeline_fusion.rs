//! 屏幕清晰度融合提升全链路回归测试：
//! 覆盖真实脏区面积窗口 + 4:4:4 自适应、BT.709 Full Range Professional 精度、AMD FidelityFX CAS
//! 零光晕锐化（含 Windows HLSL 编译）、Lanczos-2/Area 高质量缩放、分辨率感知码率、
//! MF 办公质量档与 2×/1.0s VBV、NVENC P4/2-Pass 策略及 AV1 OBU 参数集/色彩头解析。

use nndesk_application::ports::media::{DirtyRect, EncoderConfig};
use nndesk_domain::{
    ChromaSubsampling, ColorDepth, QualityPreset, SharpnessMode, StreamProfile, VideoCodecKind,
};
use nndesk_media::{
    codec::ParameterSetCache,
    color::{
        ColorSpace, Nv12Layout, P010Layout, Yuv444Layout, apply_cas_sharpen_bgra8_into,
        bgra_to_nv12_into, bgra_to_yuv444_into, nv12_to_bgra_into, p010_to_bgra_into,
        scale_bgra8_high_quality_into, yuv444_to_bgra_into,
    },
    pipeline::still_keepalive::{DirtyRatioWindow, compute_dirty_area_ratio},
};
use nndesk_uu_engine::chroma_adaptive::{AdaptiveChromaArbiter, FrameMotionSample};

#[test]
fn dirty_area_ratio_and_window_drive_adaptive_444_upgrade_and_downgrade() {
    let tiny_typing = [DirtyRect {
        x: 100,
        y: 200,
        width: 120,
        height: 40,
    }];
    let ratio = compute_dirty_area_ratio(&tiny_typing, 1920, 1080, 0.5);
    assert!(ratio > 0.0 && ratio < 0.01);

    let full_video = [DirtyRect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    }];
    assert!((compute_dirty_area_ratio(&full_video, 1920, 1080, 0.0) - 1.0).abs() < 1e-5);
    assert!((compute_dirty_area_ratio(&[], 1920, 1080, 0.35) - 0.35).abs() < 1e-5);

    let mut win = DirtyRatioWindow::default();
    assert_eq!(win.take_window_ratio(), 0.0);
    win.record_motion(ratio);
    win.record_motion(ratio);
    let calm_ratio = win.take_window_ratio();
    assert!(calm_ratio < 0.05);

    let mut arbiter = AdaptiveChromaArbiter::new(true, ChromaSubsampling::Yuv420, 6);
    let mut upgraded = None;
    for sec in 1..=5 {
        upgraded = arbiter.observe(
            sec,
            FrameMotionSample {
                dirty_area_ratio: calm_ratio,
                current_fps: 60.0,
                encode_ms: 3.0,
                congested: false,
                peer_supports_444: true,
            },
        );
        if upgraded.is_some() {
            break;
        }
    }
    assert_eq!(upgraded, Some(ChromaSubsampling::Yuv444));

    let mut downgraded = None;
    for sec in 11..=14 {
        downgraded = arbiter.observe(
            sec,
            FrameMotionSample {
                dirty_area_ratio: 0.85,
                current_fps: 60.0,
                encode_ms: 5.0,
                congested: false,
                peer_supports_444: true,
            },
        );
        if downgraded.is_some() {
            break;
        }
    }
    assert_eq!(downgraded, Some(ChromaSubsampling::Yuv420));
}

#[test]
fn bt709_full_range_professional_yuv444_roundtrip_preserves_full_tonal_range() {
    let (w, h) = (16u32, 16u32);
    let mut src = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let off = ((y * w + x) * 4) as usize;
            let v = (y * 16 + x) as u8;
            src[off] = v;
            src[off + 1] = 255 - v;
            src[off + 2] = if (x + y) % 2 == 0 { 255 } else { 0 };
            src[off + 3] = 255;
        }
    }
    let yuv_layout = Yuv444Layout::packed(w, h).expect("valid yuv444 layout");
    let mut yuv = Vec::new();
    bgra_to_yuv444_into(&src, w * 4, yuv_layout, ColorSpace::Bt709Full, &mut yuv)
        .expect("bgra -> yuv444 full");
    let mut dst = Vec::new();
    yuv444_to_bgra_into(&yuv, yuv_layout, ColorSpace::Bt709Full, w * 4, &mut dst)
        .expect("yuv444 -> bgra full");
    for idx in 0..(w * h) as usize {
        for ch in 0..3 {
            let diff = src[idx * 4 + ch].abs_diff(dst[idx * 4 + ch]);
            assert!(
                diff <= 2,
                "Full Range 4:4:4 像素 {idx} 通道 {ch} 误差过大: src={} dst={}",
                src[idx * 4 + ch],
                dst[idx * 4 + ch]
            );
        }
    }

    let nv12_layout = Nv12Layout::packed(w, h).expect("valid nv12 layout");
    let mut nv12 = Vec::new();
    bgra_to_nv12_into(&src, w * 4, nv12_layout, ColorSpace::Bt709Full, &mut nv12)
        .expect("bgra -> nv12 full");
    let mut dst_nv12 = Vec::new();
    nv12_to_bgra_into(&nv12, nv12_layout, ColorSpace::Bt709Full, w * 4, &mut dst_nv12)
        .expect("nv12 -> bgra full");
    assert_eq!(dst_nv12.len(), src.len());
}

#[test]
fn cas_sharpen_enhances_soft_edge_without_ringing_halo() {
    let (w, h) = (9u32, 9u32);
    let mut src = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let val = match x {
                0..=3 => 60u8,
                4 => 140u8,
                _ => 200u8,
            };
            let off = ((y * w + x) * 4) as usize;
            src[off] = val;
            src[off + 1] = val;
            src[off + 2] = val;
            src[off + 3] = 255;
        }
    }

    let mut off_out = Vec::new();
    apply_cas_sharpen_bgra8_into(&src, w, h, w * 4, SharpnessMode::Off, &mut off_out)
        .expect("cas off");
    assert_eq!(off_out, src);

    let mut crisp_out = Vec::new();
    apply_cas_sharpen_bgra8_into(&src, w, h, w * 4, SharpnessMode::Crisp, &mut crisp_out)
        .expect("cas crisp");
    let center_off = ((4 * w + 4) * 4) as usize;
    // 防振铃钳制：输出必须严格保持在邻域 [60, 200] 极值内，绝不产生亮晕或黑边。
    assert!(crisp_out[center_off + 1] >= 60 && crisp_out[center_off + 1] <= 200);
    // 软过渡边缘应被适度拉向更锐利的对比度方向。
    assert_ne!(crisp_out[center_off + 1], src[center_off + 1]);
}

#[test]
fn lanczos2_high_quality_downscale_averages_checkerboard_cleanly() {
    let (sw, sh) = (8u32, 8u32);
    let mut src = vec![0u8; (sw * sh * 4) as usize];
    for y in 0..sh {
        for x in 0..sw {
            let v = if (x + y) % 2 == 0 { 240u8 } else { 20u8 };
            let off = ((y * sw + x) * 4) as usize;
            src[off] = v;
            src[off + 1] = v;
            src[off + 2] = v;
            src[off + 3] = 255;
        }
    }
    let mut dst = Vec::new();
    scale_bgra8_high_quality_into(&src, sw, sh, sw * 4, 4, 4, &mut dst)
        .expect("lanczos2 downscale");
    assert_eq!(dst.len(), 4 * 4 * 4);
    // 抗混叠缩放棋盘格应汇聚至中灰 (~130)，而不会像最近邻那样产生纯黑或纯白撕裂。
    let mid = dst[((2 * 4 + 2) * 4) as usize];
    assert!(
        (100..=160).contains(&mid),
        "棋盘格 Lanczos-2 缩降后应收敛到中灰，实际为 {mid}"
    );
}

#[test]
fn resolution_aware_bitrate_and_office_quality_tier_rules() {
    let balanced = StreamProfile::balanced();
    assert_eq!(balanced.resolution_aware_max_bitrate_kbps(1920, 1080), 65_000);
    assert_eq!(balanced.resolution_aware_max_bitrate_kbps(2560, 1440), 100_000);
    assert_eq!(balanced.resolution_aware_max_bitrate_kbps(3840, 2160), 160_000);
    assert!(balanced.prefers_office_quality_tier());

    let office = StreamProfile::office_true_color();
    assert_eq!(office.resolution_aware_max_bitrate_kbps(3840, 2160), 200_000);
    assert!(office.prefers_office_quality_tier());

    let game = StreamProfile::high_refresh_game();
    assert!(!game.prefers_office_quality_tier());

    let mut custom = StreamProfile::balanced();
    custom.quality_preset = QualityPreset::Custom;
    custom.max_bitrate_kbps = 14_000;
    assert_eq!(custom.resolution_aware_max_bitrate_kbps(3840, 2160), 14_000);
}

#[test]
fn av1_obu_parameter_set_cache_preserves_raw_obu_without_annex_b_start_codes() {
    // 构造合法 AV1 OBU_SEQUENCE_HEADER (type=1, has_size=1, len=4) + KEY_FRAME OBU_FRAME (type=6, has_size=1, len=2)
    let seq_hdr_obu = [0x0A, 0x04, 0x00, 0x00, 0x00, 0x00];
    let key_frame_obu = [0x32, 0x02, 0x00, 0x01]; // show_existing=0, frame_type=0 (KEY_FRAME)
    let mut packet_with_seq = Vec::new();
    packet_with_seq.extend_from_slice(&seq_hdr_obu);
    packet_with_seq.extend_from_slice(&key_frame_obu);

    let mut cache = ParameterSetCache::new();
    let summary = cache.inspect_and_update(VideoCodecKind::Av1, &packet_with_seq);
    assert!(summary.has_sps);
    assert!(summary.has_idr);
    assert!(cache.has_complete_sets(VideoCodecKind::Av1));
    assert_eq!(
        cache.to_annex_b_parameter_sets(VideoCodecKind::Av1),
        seq_hdr_obu
    );

    // 关键帧缺失 Sequence Header 时自动前置原始 OBU（不破坏 OBU 边界、不插入 Annex-B 00 00 00 01）。
    let mut key_only = key_frame_obu.to_vec();
    let s2 = cache.inspect_and_update(VideoCodecKind::Av1, &key_only);
    assert!(!s2.has_sps);
    assert!(s2.has_idr);
    cache.ensure_parameter_sets_on_idr(VideoCodecKind::Av1, s2, &mut key_only);
    assert_eq!(key_only, packet_with_seq);
}

#[test]
fn p010_to_bgra_ordered_dither_keeps_pure_black_and_white_clean() {
    let layout = P010Layout::packed(4, 4).expect("p010 layout");
    let mut p010 = vec![0u8; layout.total_len];
    // Y 平面写入 BT.709 Limited 纯白 (940 << 6 = 0xEB00) 与纯黑 (64 << 6 = 0x1000)，UV 居中 (512 << 6 = 0x8000)
    for y in 0..4 {
        for x in 0..4 {
            let sample = if y < 2 { 940u16 << 6 } else { 64u16 << 6 };
            let off = (y * 4 + x) * 2;
            p010[off..off + 2].copy_from_slice(&sample.to_le_bytes());
        }
    }
    let neutral_uv = (512u16 << 6).to_le_bytes();
    for chunk in p010[layout.y_len..].as_chunks_mut::<2>().0 {
        chunk.copy_from_slice(&neutral_uv);
    }
    let mut scratch = Vec::new();
    let mut bgra = Vec::new();
    p010_to_bgra_into(
        &p010,
        layout,
        ColorSpace::Bt709Limited,
        16,
        &mut scratch,
        &mut bgra,
    )
    .expect("p010 -> bgra");
    // 纯白与纯黑行保持纯净（>=253 / <=2），绝不因抖动产生白底杂点。
    assert!(bgra[0] >= 253 && bgra[1] >= 253 && bgra[2] >= 253);
    let black_off = 2 * 16;
    assert!(bgra[black_off] <= 2 && bgra[black_off + 1] <= 2 && bgra[black_off + 2] <= 2);
}

#[cfg(windows)]
#[test]
fn windows_gpu_cas_shader_compiles_and_encoder_tuning_policies_match() {
    use nndesk_media::codec::{
        win_d3d11_cas::cas_shader_bytecode,
        win_mf_common::{MF_VIDEO_FORMAT_AV1, codec_to_mf_subtype},
        win_mf_tuning::{compute_mf_rate_control_budget, resolve_mf_quality_vs_speed},
        win_nvenc_config::{
            NvencTuningProfile, preferred_nvenc_tuning_profile, resolve_nvenc_tuning_params,
        },
        win_nvenc_ffi::{
            NV_ENC_MULTI_PASS_DISABLED, NV_ENC_PRESET_P1_GUID, NV_ENC_PRESET_P3_GUID,
            NV_ENC_PRESET_P4_GUID, NV_ENC_TWO_PASS_QUARTER_RESOLUTION,
        },
    };

    let (vs, ps) = cas_shader_bytecode().expect("CAS HLSL should compile via d3dcompiler_47");
    assert!(!vs.is_empty() && !ps.is_empty());

    assert_eq!(
        codec_to_mf_subtype(VideoCodecKind::Av1).expect("AV1 MF subtype"),
        MF_VIDEO_FORMAT_AV1
    );

    let cfg_60 = EncoderConfig {
        width: 1920,
        height: 1080,
        target_fps: 60,
        bitrate_kbps: 20_000,
        chroma: ChromaSubsampling::Yuv420,
        color_depth: ColorDepth::Bit8,
        intra_refresh: true,
    };
    assert_eq!(resolve_mf_quality_vs_speed(&cfg_60, true), 55);
    assert_eq!(resolve_mf_quality_vs_speed(&cfg_60, false), 33);
    let mut cfg_144 = cfg_60.clone();
    cfg_144.target_fps = 144;
    assert_eq!(resolve_mf_quality_vs_speed(&cfg_144, true), 33);

    let (mean_bps, max_bps, vbv_bytes) = compute_mf_rate_control_budget(20_000);
    assert_eq!(mean_bps, 20_000_000);
    assert_eq!(max_bps, 40_000_000);
    assert_eq!(vbv_bytes, 2_500_000);

    assert_eq!(
        preferred_nvenc_tuning_profile(60, true),
        NvencTuningProfile::UltraSharpTwoPass
    );
    assert_eq!(
        preferred_nvenc_tuning_profile(144, true),
        NvencTuningProfile::PrimarySharpLowLatency
    );
    let (p4, _, mp4) = resolve_nvenc_tuning_params(NvencTuningProfile::UltraSharpTwoPass);
    assert_eq!(p4, NV_ENC_PRESET_P4_GUID);
    assert_eq!(mp4, NV_ENC_TWO_PASS_QUARTER_RESOLUTION);
    let (p3, _, mp3) = resolve_nvenc_tuning_params(NvencTuningProfile::PrimarySharpLowLatency);
    assert_eq!(p3, NV_ENC_PRESET_P3_GUID);
    assert_eq!(mp3, NV_ENC_MULTI_PASS_DISABLED);
    let (p1, _, _) = resolve_nvenc_tuning_params(NvencTuningProfile::UniversalCompatUltraLowLatency);
    assert_eq!(p1, NV_ENC_PRESET_P1_GUID);
}
