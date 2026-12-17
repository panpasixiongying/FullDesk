//! 静帧无损补丁端到端测试：
//! 覆盖纯 Rust QOI BGRA8 零拷贝无损编解码、桌面 UI 压缩率、脏区合并与 400 KiB 预算护栏、
//! `StillLosslessPatchScheduler` 180ms 驻留与四重护栏、`ViewerStillLosslessCompositor` 叠加与 CAS 自动避让，
//! 以及 `ViewerMediaRunner` 真实解码线程闭环集成。
//!
//! @author kongweiguang

use std::time::{Duration, Instant};

use nndesk_application::{
    AppError, ShutdownDeadline,
    ports::media::{DecodedFrame, DirtyRect, EncodedFrame, PixelFormat, VideoDecoder},
};
use nndesk_domain::{
    ClarityEnhancementPolicy, EncodePreference, QualityPreset, SharpnessMode,
    StillLosslessGateInput, VideoCodecKind,
};
use nndesk_media::{
    DEFAULT_STILL_LOSSLESS_SETTLE_MS, StillLosslessPatchRequest, StillLosslessPatchScheduler,
    ViewerMediaRunner, ViewerStillLosslessCompositor, apply_still_lossless_patch_to_bgra8,
    build_still_lossless_patch, coalesce_dirty_rects, decode_qoi_into_bgra8_region,
    encode_bgra8_region_to_qoi,
};
use nndesk_protocol::{
    DEFAULT_STILL_PATCH_BUDGET_BYTES, FrameFlags, StillLosslessPatch, VideoFrameHeader,
    WireVideoCodec,
};

/// 构造模拟桌面编辑器/表格 UI 的 BGRA8 画布（纯色窗口底 + 1px 红蓝交替细线 + 模拟文字笔画）。
fn build_synthetic_desktop_bgra(width: u32, height: u32, stride: u32) -> Vec<u8> {
    let mut buf = vec![0u8; (stride as usize) * (height as usize)];
    for y in 0..height {
        let row = (y as usize) * (stride as usize);
        for x in 0..width {
            let off = row + (x as usize) * 4;
            let px = if y < 24 {
                [44u8, 42, 38, 255]
            } else if (40..64).contains(&y) && (20..220).contains(&x) {
                if x % 2 == 0 { [0, 0, 255, 255] } else { [255, 0, 0, 255] }
            } else if (80..200).contains(&y)
                && (32..280).contains(&x)
                && (y % 14 == 2 || y % 14 == 6)
                && ((x / 3) % 4 != 0)
            {
                if x % 5 == 0 { [120, 220, 140, 255] } else { [235, 235, 235, 255] }
            } else {
                [30, 30, 30, 255]
            };
            buf[off..off + 4].copy_from_slice(&px);
        }
    }
    buf
}

#[test]
fn qoi_lossless_roundtrip_is_bit_exact_and_compresses_desktop_ui_under_25_percent() {
    let (w, h) = (320u32, 240u32);
    let stride = w * 4 + 16;
    let src = build_synthetic_desktop_bgra(w, h, stride);
    let full_rect = DirtyRect { x: 0, y: 0, width: w, height: h };

    let mut encoded = Vec::new();
    encode_bgra8_region_to_qoi(&src, w, h, stride, full_rect, &mut encoded)
        .expect("encode desktop ui");
    let ratio = (encoded.len() as f64) / ((w * h * 4) as f64);
    assert!(ratio < 0.25, "合成桌面 UI QOI 压缩比应 < 25%，实际 {:.2}%", ratio * 100.0);

    let mut dst = vec![0x77u8; (stride as usize) * (h as usize)];
    decode_qoi_into_bgra8_region(&encoded, &mut dst, w, h, stride, full_rect)
        .expect("decode desktop ui");
    for y in 0..h as usize {
        let row = y * (stride as usize);
        let valid = (w as usize) * 4;
        assert_eq!(&dst[row..row + valid], &src[row..row + valid], "第 {y} 行不一致");
    }

    // 覆盖局部子矩形、非 255 Alpha、DIFF/LUMA/RUN 操作码，确保矩形外零污染。
    let mut alpha_src = vec![0x11u8; (64 * 48 * 4) as usize];
    for y in 0..48u32 {
        for x in 0..64u32 {
            let off = ((y * 64 + x) * 4) as usize;
            alpha_src[off..off + 4].copy_from_slice(&[
                ((x * 7 + y * 3) & 0xFF) as u8,
                ((x * 3 + y * 5) & 0xFF) as u8,
                ((x + y * 2) & 0xFF) as u8,
                if (x + y) % 7 == 0 { 128 } else { 255 },
            ]);
        }
    }
    let sub_rect = DirtyRect { x: 11, y: 7, width: 31, height: 19 };
    let mut sub_qoi = Vec::new();
    encode_bgra8_region_to_qoi(&alpha_src, 64, 48, 64 * 4, sub_rect, &mut sub_qoi)
        .expect("encode sub rect");
    let mut canvas = vec![0xEEu8; alpha_src.len()];
    decode_qoi_into_bgra8_region(&sub_qoi, &mut canvas, 64, 48, 64 * 4, sub_rect)
        .expect("decode sub rect");
    for y in 0..48u32 {
        for x in 0..64u32 {
            let off = ((y * 64 + x) * 4) as usize;
            let inside = (11..42).contains(&x) && (7..26).contains(&y);
            let expected = if inside { &alpha_src[off..off + 4] } else { &[0xEE; 4] };
            assert_eq!(&canvas[off..off + 4], expected);
        }
    }

    // 畸形 QOI 载荷拒绝校验。
    let mut bad_magic = sub_qoi.clone();
    bad_magic[0] = b'X';
    assert!(decode_qoi_into_bgra8_region(&bad_magic, &mut canvas, 64, 48, 64 * 4, sub_rect).is_err());
    let mut bad_end = sub_qoi.clone();
    *bad_end.last_mut().expect("non-empty") = 0;
    assert!(decode_qoi_into_bgra8_region(&bad_end, &mut canvas, 64, 48, 64 * 4, sub_rect).is_err());
    assert!(decode_qoi_into_bgra8_region(&sub_qoi[..sub_qoi.len() - 9], &mut canvas, 64, 48, 64 * 4, sub_rect).is_err());
}

#[test]
fn dirty_rect_coalescing_and_400kib_budget_guard() {
    let raw = [
        DirtyRect { x: 10, y: 10, width: 0, height: 20 },
        DirtyRect { x: 2000, y: 10, width: 50, height: 50 },
        DirtyRect { x: 10, y: 20, width: 30, height: 30 },
        DirtyRect { x: 35, y: 25, width: 25, height: 20 },
        DirtyRect { x: 60, y: 20, width: 10, height: 30 },
        DirtyRect { x: 90, y: 80, width: 50, height: 40 },
    ];
    assert_eq!(
        coalesce_dirty_rects(&raw, 120, 100, 16),
        vec![
            DirtyRect { x: 10, y: 20, width: 60, height: 30 },
            DirtyRect { x: 90, y: 80, width: 30, height: 20 },
        ]
    );

    let disjoint: Vec<DirtyRect> = (0..10)
        .map(|i| DirtyRect { x: i * 10, y: i * 10, width: 4, height: 4 })
        .collect();
    assert_eq!(
        coalesce_dirty_rects(&disjoint, 200, 200, 4),
        vec![DirtyRect { x: 0, y: 0, width: 94, height: 94 }]
    );

    // 高熵随机噪声超 400 KiB 预算时返回 Ok(None)。
    let (nw, nh) = (512u32, 320u32);
    let mut noise = vec![0u8; (nw * nh * 4) as usize];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    for px in noise.as_chunks_mut::<4>().0 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        px.copy_from_slice(&[state as u8, (state >> 8) as u8, (state >> 16) as u8, 255]);
    }
    let full = [DirtyRect { x: 0, y: 0, width: nw, height: nh }];
    assert!(
        build_still_lossless_patch(&noise, nw, nh, nw * 4, &full, DEFAULT_STILL_PATCH_BUDGET_BYTES)
            .expect("budget check ok")
            .is_none()
    );

    // 桌面文字小脏区在预算内成功封装并叠加还原。
    let ui = build_synthetic_desktop_bgra(320, 240, 320 * 4);
    let dirty = [DirtyRect { x: 16, y: 36, width: 220, height: 40 }];
    let patch = build_still_lossless_patch(&ui, 320, 240, 320 * 4, &dirty, DEFAULT_STILL_PATCH_BUDGET_BYTES)
        .expect("build patch")
        .expect("within budget");
    let mut target = vec![0x55u8; ui.len()];
    assert_eq!(apply_still_lossless_patch_to_bgra8(&patch, &mut target, 320, 240, 320 * 4).expect("apply"), 1);
    for y in 36..76u32 {
        let off = ((y * 320 + 16) * 4) as usize;
        assert_eq!(&target[off..off + 220 * 4], &ui[off..off + 220 * 4]);
    }
    assert_eq!(&target[0..4], &[0x55; 4]);
}

#[test]
fn scheduler_enforces_180ms_dwell_emit_once_reset_and_four_guardrails() {
    assert_eq!(DEFAULT_STILL_LOSSLESS_SETTLE_MS, 180);
    let (w, h) = (160u32, 120u32);
    let bgra = build_synthetic_desktop_bgra(w, h, w * 4);
    let dirty = [DirtyRect { x: 20, y: 40, width: 80, height: 24 }];
    let t0 = Instant::now();
    let policy = ClarityEnhancementPolicy::default();
    let ok_gate = StillLosslessGateInput {
        target_fps: 60,
        preset: QualityPreset::Balanced,
        is_hdr10: false,
        is_relay: false,
        is_congested: false,
        peer_supports_still_lossless: true,
    };

    let mut sched = StillLosslessPatchScheduler::default();
    sched.record_motion_dirty_rects(&dirty, w, h, t0);

    let make_req = |now, policy, gate_input, frame_seq, capture_ts_us, display_id, codec| {
        StillLosslessPatchRequest {
            now,
            policy,
            gate_input,
            cached_bgra: &bgra,
            full_w: w,
            full_h: h,
            stride: w * 4,
            frame_seq,
            capture_ts_us,
            display_id,
            codec,
            budget_bytes: DEFAULT_STILL_PATCH_BUDGET_BYTES,
        }
    };

    // 驻留不足 180ms 不发送。
    assert!(
        sched
            .maybe_build_patch_frame(make_req(
                t0 + Duration::from_millis(179),
                policy,
                ok_gate,
                10,
                1000,
                0,
                VideoCodecKind::H264,
            ))
            .is_none()
    );

    // 四重护栏：HDR / >=90fps / Relay / 拥塞 / LowLatency / 开关关闭 / 对端不支持。
    let blocked = [
        (policy, StillLosslessGateInput { is_hdr10: true, ..ok_gate }),
        (policy, StillLosslessGateInput { target_fps: 90, ..ok_gate }),
        (policy, StillLosslessGateInput { is_relay: true, ..ok_gate }),
        (policy, StillLosslessGateInput { is_congested: true, ..ok_gate }),
        (policy, StillLosslessGateInput { preset: QualityPreset::LowLatencyGame, ..ok_gate }),
        (ClarityEnhancementPolicy { encode_preference: EncodePreference::LowLatency, ..policy }, ok_gate),
        (ClarityEnhancementPolicy { still_lossless_enabled: false, ..policy }, ok_gate),
        (policy, StillLosslessGateInput { peer_supports_still_lossless: false, ..ok_gate }),
    ];
    for (p, g) in blocked {
        assert!(
            sched
                .maybe_build_patch_frame(make_req(
                    t0 + Duration::from_millis(200),
                    p,
                    g,
                    10,
                    1000,
                    0,
                    VideoCodecKind::H264,
                ))
                .is_none()
        );
    }
    assert!(!sched.has_emitted_for_current_still());

    // 满 180ms 且护栏全通，精确派发一次。
    let emitted = sched
        .maybe_build_patch_frame(make_req(
            t0 + Duration::from_millis(180),
            policy,
            ok_gate,
            11,
            2000,
            1,
            VideoCodecKind::Hevc,
        ))
        .expect("emit still lossless patch");
    let flags = emitted.header.frame_flags().expect("valid flags");
    assert!(flags.is_still_lossless_patch() && flags.is_end_of_access_unit() && !flags.is_key_frame());
    assert_eq!((emitted.header.frame_seq, emitted.header.display_id), (11, 1));
    assert!(StillLosslessPatch::decode(&emitted.payload).is_ok());
    assert!(sched.has_emitted_for_current_still());

    // 同一静止期不再重复发送。
    assert!(
        sched
            .maybe_build_patch_frame(make_req(
                t0 + Duration::from_millis(500),
                policy,
                ok_gate,
                12,
                3000,
                1,
                VideoCodecKind::Hevc,
            ))
            .is_none()
    );

    // 新运动到达后重置，再次静置 180ms 允许再次发送。
    let t1 = t0 + Duration::from_millis(600);
    sched.record_motion_dirty_rects(&dirty, w, h, t1);
    assert!(!sched.has_emitted_for_current_still());
    assert!(
        sched
            .maybe_build_patch_frame(make_req(
                t1 + Duration::from_millis(180),
                policy,
                ok_gate,
                13,
                4000,
                1,
                VideoCodecKind::Hevc,
            ))
            .is_some()
    );
}

#[test]
fn viewer_compositor_overlays_patch_skips_cas_and_resets_on_next_video_frame() {
    let (w, h) = (64u32, 48u32);
    let base_bgra = vec![40u8; (w * h * 4) as usize];
    let crisp_bgra = build_synthetic_desktop_bgra(w, h, w * 4);
    let dirty = [DirtyRect { x: 8, y: 8, width: 32, height: 24 }];

    let mut compositor = ViewerStillLosslessCompositor::new();
    assert!(!compositor.is_lossless_overlay_active() && !compositor.should_skip_cas_sharpen());

    let video_frame = DecodedFrame {
        frame_seq: 1,
        capture_timestamp_us: 100,
        decode_time_us: 50,
        width: w,
        height: h,
        stride: w * 4,
        pixel_format: PixelFormat::Bgra8,
        data: base_bgra.clone(),
    };
    compositor.on_video_frame_decoded(&video_frame);

    let patch = build_still_lossless_patch(&crisp_bgra, w, h, w * 4, &dirty, DEFAULT_STILL_PATCH_BUDGET_BYTES)
        .expect("build")
        .expect("some");
    let patch_bytes = patch.to_bytes().expect("wire");
    let patch_pkt = EncodedFrame {
        header: VideoFrameHeader::new(
            2, 200, 0, WireVideoCodec::H264,
            FrameFlags::empty().with(FrameFlags::STILL_LOSSLESS_PATCH).with(FrameFlags::END_OF_ACCESS_UNIT),
            patch_bytes.len() as u32,
        ),
        payload: patch_bytes,
    };

    let composited = compositor.apply_lossless_patch_packet(&patch_pkt).expect("apply").expect("frame");
    assert!(compositor.is_lossless_overlay_active() && compositor.should_skip_cas_sharpen());
    assert_eq!(composited.frame_seq, 2);
    for y in 0..h {
        for x in 0..w {
            let off = ((y * w + x) * 4) as usize;
            let expected = if (8..40).contains(&x) && (8..32).contains(&y) {
                &crisp_bgra[off..off + 4]
            } else {
                &base_bgra[off..off + 4]
            };
            assert_eq!(&composited.data[off..off + 4], expected);
        }
    }

    compositor.on_video_frame_decoded(&DecodedFrame { frame_seq: 3, ..video_frame });
    assert!(!compositor.is_lossless_overlay_active() && !compositor.should_skip_cas_sharpen());
}

/// 轻量测试替身解码器：产出带软边缘的 BGRA8 帧，验证 `ViewerMediaRunner` 补丁期自动跳过 CAS。
struct StubSoftEdgeDecoder {
    width: u32,
    height: u32,
    frame_data: Vec<u8>,
}

impl VideoDecoder for StubSoftEdgeDecoder {
    fn kind(&self) -> VideoCodecKind { VideoCodecKind::H264 }
    fn is_hardware(&self) -> bool { false }
    fn decode(&mut self, packet: &EncodedFrame) -> Result<Option<DecodedFrame>, AppError> {
        Ok(Some(DecodedFrame {
            frame_seq: packet.header.frame_seq,
            capture_timestamp_us: packet.header.capture_timestamp_us,
            decode_time_us: 10,
            width: self.width,
            height: self.height,
            stride: self.width * 4,
            pixel_format: PixelFormat::Bgra8,
            data: self.frame_data.clone(),
        }))
    }
    fn flush(&mut self) {}
}

#[test]
fn viewer_runner_bypasses_cas_on_lossless_patch_and_restores_on_video_frame() {
    let (w, h) = (16u32, 16u32);
    let mut soft_edge = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let v = match x { 0..=6 => 60u8, 7 => 140, _ => 200 };
            let off = ((y * w + x) * 4) as usize;
            soft_edge[off..off + 4].copy_from_slice(&[v, v, v, 255]);
        }
    }

    let mut runner = ViewerMediaRunner::spawn(
        Box::new(StubSoftEdgeDecoder { width: w, height: h, frame_data: soft_edge.clone() }),
        8,
        None,
    )
    .expect("spawn viewer");
    runner.set_sharpness_mode(SharpnessMode::Crisp);
    let slot = runner.latest_frame_slot();

    // 1. 常规视频帧：触发 CAS 锐化且未激活无损态。
    let video_pkt = EncodedFrame {
        header: VideoFrameHeader::new(
            1, 1000, 0, WireVideoCodec::H264,
            FrameFlags::empty().with(FrameFlags::KEY_FRAME).with(FrameFlags::END_OF_ACCESS_UNIT),
            4,
        ),
        payload: vec![0, 0, 0, 1],
    };
    assert!(runner.try_submit_encoded(video_pkt.clone()));
    let f1 = slot.wait_latest(Duration::from_secs(2)).expect("frame 1");
    assert_eq!(f1.frame_seq, 1);
    assert!(!runner.is_still_lossless_active());
    assert_ne!(f1.data, soft_edge);

    // 2. 静帧无损补丁帧：叠加原始像素并跳过 CAS，与原始画布逐比特一致。
    let mut crisp_src = soft_edge.clone();
    for y in 2..14u32 {
        for x in 2..14u32 {
            let off = ((y * w + x) * 4) as usize;
            let px = if x % 2 == 0 { [255, 120, 0, 255] } else { [0, 120, 255, 255] };
            crisp_src[off..off + 4].copy_from_slice(&px);
        }
    }
    let patch_bytes = build_still_lossless_patch(
        &crisp_src, w, h, w * 4,
        &[DirtyRect { x: 2, y: 2, width: 12, height: 12 }],
        DEFAULT_STILL_PATCH_BUDGET_BYTES,
    )
    .expect("build")
    .expect("some")
    .to_bytes()
    .expect("wire");
    let patch_pkt = EncodedFrame {
        header: VideoFrameHeader::new(
            2, 2000, 0, WireVideoCodec::H264,
            FrameFlags::empty().with(FrameFlags::STILL_LOSSLESS_PATCH).with(FrameFlags::END_OF_ACCESS_UNIT),
            patch_bytes.len() as u32,
        ),
        payload: patch_bytes,
    };
    assert!(runner.try_submit_encoded(patch_pkt));
    let f2 = slot.wait_latest(Duration::from_secs(2)).expect("frame 2");
    assert_eq!(f2.frame_seq, 2);
    assert!(runner.is_still_lossless_active());
    assert_eq!(f2.data, crisp_src);

    // 3. 下一帧常规视频：自动退出无损态并恢复 CAS。
    assert!(runner.try_submit_encoded(EncodedFrame {
        header: VideoFrameHeader { frame_seq: 3, ..video_pkt.header },
        payload: video_pkt.payload,
    }));
    let f3 = slot.wait_latest(Duration::from_secs(2)).expect("frame 3");
    assert_eq!(f3.frame_seq, 3);
    assert!(!runner.is_still_lossless_active());
    assert_ne!(f3.data, soft_edge);

    runner.shutdown(ShutdownDeadline::from_timeout(Duration::from_secs(2))).expect("shutdown");
}
