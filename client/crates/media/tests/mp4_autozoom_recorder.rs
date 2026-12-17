//! 零依赖 ISO-BMFF H.264 MP4 封装器与防越界视口渲染器集成测试。

use nndesk_application::ports::media::{CapturedFrame, EncoderConfig, PixelFormat};
use nndesk_domain::{
    ActiveClickRipple, AutoZoomCamera, ChromaSubsampling, ColorDepth, TutorialVideoQualityPreset,
    TutorialVideoRecordConfig, VideoCodecKind, clamp_viewport_inside_region,
};
use nndesk_media::{
    AAC_LC_48K_STEREO_ASC, EncoderFactory, Mp4H264Writer, overlay_click_ripples_bgra,
    render_clamped_viewport_bgra,
};

#[test]
fn clamped_viewport_renderer_never_leaks_pixels_outside_locked_region() {
    // 构造 200×120 源画布：录制锁定区 [40..140, 20..100] 全部填绿色 (B=0,G=255,R=0)，区外全部填红色 (B=0,G=0,R=255)
    let (sw, sh) = (200u32, 120u32);
    let mut src = vec![0u8; (sw * sh * 4) as usize];
    for y in 0..sh {
        for x in 0..sw {
            let idx = ((y * sw + x) * 4) as usize;
            let inside = (40..140).contains(&x) && (20..100).contains(&y);
            if inside {
                src[idx + 1] = 255; // G
            } else {
                src[idx + 2] = 255; // R
            }
            src[idx + 3] = 255;
        }
    }

    // 即使焦点在极右下角且放大 2.0x，输出帧所有像素仍必须严格为绿色，绝不泄露区外红色像素
    let vp = clamp_viewport_inside_region(100, 80, 999.0, 999.0, 2.0);
    let mut dst = Vec::new();
    render_clamped_viewport_bgra(&src, sw, sh, sw * 4, (40, 20), (100, 80), vp, &mut dst, 160, 128);
    assert_eq!(dst.len(), 160 * 128 * 4);
    for px in dst.as_chunks::<4>().0 {
        assert_eq!(px[2], 0, "绝不能采样到录制锁定框之外的红色像素");
        assert!(px[1] >= 250, "锁定区域内部像素必须保持绿色");
    }

    // 叠加点击涟漪不会越界 panic
    overlay_click_ripples_bgra(
        &mut dst,
        160,
        128,
        vp,
        &[ActiveClickRipple {
            local_x: 95.0,
            local_y: 75.0,
            progress: 0.35,
        }],
    );
}

#[test]
fn mp4_h264_writer_muxes_real_encoded_autozoom_frames_into_valid_isobmff() {
    let mp4_path = std::env::temp_dir().join(format!(
        "nndesk_autozoom_test_{}_{}.mp4",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));

    let (w, h) = (320u32, 180u32);
    let enc_cfg = EncoderConfig {
        width: w,
        height: h,
        target_fps: 30,
        bitrate_kbps: 800,
        chroma: ChromaSubsampling::Yuv420,
        color_depth: ColorDepth::Bit8,
        intra_refresh: false,
    };
    let (_backend, mut encoder) =
        EncoderFactory::create(VideoCodecKind::H264, enc_cfg, false).expect("create openh264");
    encoder.request_keyframe();

    let mut muxer = Mp4H264Writer::create(&mp4_path, w, h, 30).expect("create mp4 writer");
    let rec_cfg = TutorialVideoRecordConfig {
        quality_preset: TutorialVideoQualityPreset::Compact,
        ..TutorialVideoRecordConfig::default()
    };
    let mut cam = AutoZoomCamera::new(w, h, &rec_cfg);
    cam.notify_click(0, 280.0, 150.0);

    let mut src = vec![0u8; (w * h * 4) as usize];
    for (idx, px) in src.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px[0] = (idx % 255) as u8;
        px[1] = ((idx / 3) % 255) as u8;
        px[2] = 60;
        px[3] = 255;
    }

    let mut scaled = Vec::new();
    let mut encoded = Vec::new();
    for i in 0..12u64 {
        let ts_us = i * 33_333;
        let vp = cam.step(1.0 / 30.0, ts_us / 1000, 290.0, 160.0);
        render_clamped_viewport_bgra(&src, w, h, w * 4, (0, 0), (w, h), vp, &mut scaled, w, h);
        let frame = CapturedFrame {
            display_id: 0,
            width: w,
            height: h,
            stride: w * 4,
            pixel_format: PixelFormat::Bgra8,
            capture_timestamp_us: ts_us,
            dirty_rects: Vec::new(),
            data: std::mem::take(&mut scaled),
            cursor: None,
        };
        encoded.clear();
        let meta = encoder.encode(&frame, &mut encoded).expect("encode frame");
        scaled = frame.data;
        if !encoded.is_empty() {
            muxer
                .write_annex_b_frame(&encoded, ts_us, meta.is_keyframe)
                .expect("write frame");
        }
    }

    let stats = muxer.finish().expect("finalize mp4");
    assert!(stats.frame_count >= 10, "应至少写入 10 帧，实际 {}", stats.frame_count);
    assert!(stats.duration_ms >= 300, "时长应 >= 300ms，实际 {}ms", stats.duration_ms);
    assert!(stats.file_size_bytes > 512);

    let bytes = std::fs::read(&mp4_path).expect("read mp4");
    assert_eq!(&bytes[4..8], b"ftyp");
    for required_atom in [b"mdat", b"moov", b"trak", b"avc1", b"avcC", b"stts", b"stsz"] {
        assert!(
            bytes.windows(4).any(|win| win == required_atom),
            "MP4 文件缺少必需 ISO-BMFF 盒 {:?}",
            std::str::from_utf8(required_atom)
        );
    }
    let _ = std::fs::remove_file(&mp4_path);
}

#[test]
fn promo_backdrop_and_vector_cursor_stay_strictly_inside_locked_region() {
    use nndesk_media::{overlay_vector_cursor_bgra, render_promo_framed_viewport_bgra};

    // 320x200 源图：锁区 [60..220, 40..160] 填纯白 (255,255,255)，锁区外填鲜红 (0,0,255)
    let src_w = 320u32;
    let src_h = 200u32;
    let mut src = vec![0u8; (src_w * src_h * 4) as usize];
    for y in 0..src_h {
        for x in 0..src_w {
            let idx = ((y * src_w + x) * 4) as usize;
            let inside = (60..220).contains(&x) && (40..160).contains(&y);
            if inside {
                src[idx..idx + 4].copy_from_slice(&[255, 255, 255, 255]);
            } else {
                src[idx..idx + 4].copy_from_slice(&[0, 0, 255, 255]);
            }
        }
    }

    let vp = clamp_viewport_inside_region(160, 120, 159.0, 119.0, 2.0);
    let mut dst = Vec::new();
    let frame_rect = render_promo_framed_viewport_bgra(
        &src,
        src_w,
        src_h,
        src_w * 4,
        (60, 40),
        (160, 120),
        vp,
        &mut dst,
        320,
        200,
    );
    assert!(frame_rect.x >= 8 && frame_rect.y >= 8);
    assert!(frame_rect.width < 320 && frame_rect.height < 200);

    // 整张画布绝不能泄漏锁区外的鲜红像素 (r > 200 && g < 30 && b < 30)
    for px in dst.as_chunks::<4>().0 {
        assert!(
            !(px[2] > 200 && px[1] < 30 && px[0] < 30),
            "宣传片画框渲染泄漏了锁区外鲜红像素: {px:?}"
        );
    }

    // 中心内框像素应保持纯白，随后叠加锐利矢量光标后光标落点附近应出现深色箭芯
    let cx = frame_rect.x + frame_rect.width / 2;
    let cy = frame_rect.y + frame_rect.height / 2;
    let center_idx = ((cy * 320 + cx) * 4) as usize;
    assert_eq!(dst[center_idx], 255);
    assert_eq!(dst[center_idx + 2], 255);

    overlay_vector_cursor_bgra(
        &mut dst,
        320,
        200,
        frame_rect,
        vp,
        vp.x + vp.width * 0.5,
        vp.y + vp.height * 0.5,
        false,
    );
    let mut dark_cursor_pixels = 0usize;
    for dy in 0..24u32 {
        for dx in 0..18u32 {
            let idx = (((cy + dy) * 320 + (cx + dx)) * 4) as usize;
            if idx + 3 < dst.len() && dst[idx] < 60 && dst[idx + 1] < 60 && dst[idx + 2] < 60 {
                dark_cursor_pixels += 1;
            }
        }
    }
    assert!(
        dark_cursor_pixels >= 10,
        "锐利矢量光标应在中心落点绘制清晰箭芯，实际仅 {dark_cursor_pixels} 像素"
    );
}

#[test]
fn mp4_h264_writer_muxes_dual_track_h264_and_aac_audio_atoms() {
    let mp4_path = std::env::temp_dir().join(format!(
        "nndesk_dual_track_aac_test_{}_{}.mp4",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));

    let (w, h) = (320u32, 180u32);
    let enc_cfg = EncoderConfig {
        width: w,
        height: h,
        target_fps: 30,
        bitrate_kbps: 600,
        chroma: ChromaSubsampling::Yuv420,
        color_depth: ColorDepth::Bit8,
        intra_refresh: false,
    };
    let (_backend, mut encoder) =
        EncoderFactory::create(VideoCodecKind::H264, enc_cfg, false).expect("create openh264");
    encoder.request_keyframe();

    let mut muxer = Mp4H264Writer::create(&mp4_path, w, h, 30).expect("create mp4 writer");
    muxer.enable_aac_audio(48_000, 2, 128_000, AAC_LC_48K_STEREO_ASC.to_vec());

    // Windows 下同时实测系统内置 Media Foundation AAC 编码器真实编码 48kHz 立体声 PCM
    #[cfg(windows)]
    let aac_packets: Vec<Vec<u8>> = {
        let mut aac_enc =
            nndesk_media::recorder::aac_audio::MfAacEncoder::new_48k_stereo_128k()
                .expect("Windows built-in AAC MFT encoder should initialize");
        let mut pcm = Vec::with_capacity(1024 * 2 * 4);
        for i in 0..(1024 * 4) {
            let s = ((i as f64 * 440.0 * std::f64::consts::TAU / 48_000.0).sin() * 8000.0) as i16;
            pcm.push(s);
            pcm.push(s);
        }
        let mut pkts = aac_enc.encode_pcm_i16(&pcm).expect("encode pcm to aac");
        pkts.extend(aac_enc.drain_remaining().expect("drain aac"));
        assert!(!pkts.is_empty(), "AAC MFT 应产出至少 1 帧真实 AAC-LC 数据");
        pkts
    };
    #[cfg(not(windows))]
    let aac_packets: Vec<Vec<u8>> = vec![vec![0x21, 0x10, 0x04, 0x60, 0x8C, 0x1C]; 4];

    let src = vec![96u8; (w * h * 4) as usize];
    let mut encoded = Vec::new();
    for i in 0..6u64 {
        let frame = CapturedFrame {
            display_id: 0,
            width: w,
            height: h,
            stride: w * 4,
            pixel_format: PixelFormat::Bgra8,
            capture_timestamp_us: i * 33_333,
            dirty_rects: Vec::new(),
            data: src.clone(),
            cursor: None,
        };
        encoded.clear();
        let meta = encoder.encode(&frame, &mut encoded).expect("encode video");
        if !encoded.is_empty() {
            muxer
                .write_annex_b_frame(&encoded, i * 33_333, meta.is_keyframe)
                .expect("write video");
        }
    }
    for pkt in &aac_packets {
        muxer
            .write_aac_audio_frame(pkt, 1024)
            .expect("write aac frame");
    }

    let stats = muxer.finish().expect("finalize dual-track mp4");
    assert!(stats.has_audio, "封口摘要应标记包含 AAC 音轨");
    assert_eq!(stats.audio_frame_count, aac_packets.len() as u64);

    let bytes = std::fs::read(&mp4_path).expect("read dual-track mp4");
    for required_atom in [b"avc1", b"avcC", b"soun", b"smhd", b"mp4a", b"esds"] {
        assert!(
            bytes.windows(4).any(|win| win == required_atom),
            "双轨 MP4 缺少必需原子 {:?}",
            std::str::from_utf8(required_atom)
        );
    }
    let _ = std::fs::remove_file(&mp4_path);
}

#[test]
fn timeline_rerender_rebuilds_crisp_mp4_from_panoramic_raw_source() {
    use std::io::Write as _;
    use nndesk_domain::ZoomTimelineSegment;

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let raw_path = std::env::temp_dir().join(format!(
        "nndesk_raw_source_{}_{}.nndv",
        std::process::id(),
        stamp
    ));
    let mp4_path = std::env::temp_dir().join(format!(
        "nndesk_rerendered_{}_{}.mp4",
        std::process::id(),
        stamp
    ));

    let (w, h, fps) = (320u32, 180u32, 30u16);
    let enc_cfg = EncoderConfig {
        width: w,
        height: h,
        target_fps: fps,
        bitrate_kbps: 1_200,
        chroma: ChromaSubsampling::Yuv420,
        color_depth: ColorDepth::Bit8,
        intra_refresh: false,
    };
    let (_backend, mut encoder) =
        EncoderFactory::create(VideoCodecKind::H264, enc_cfg, false).expect("create openh264");
    encoder.request_keyframe();

    // 写入符合 NNDV0001 格式的全景伴随流
    let mut raw_file = std::fs::File::create(&raw_path).expect("create raw_source.nndv");
    raw_file.write_all(b"NNDV0001").unwrap();
    raw_file.write_all(&w.to_le_bytes()).unwrap();
    raw_file.write_all(&h.to_le_bytes()).unwrap();
    raw_file.write_all(&fps.to_le_bytes()).unwrap();
    raw_file.write_all(&0u16.to_le_bytes()).unwrap();

    let mut src = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let checker = ((x / 16) + (y / 16)) % 2 == 0;
            src[idx] = if checker { 230 } else { 30 };
            src[idx + 1] = if checker { 230 } else { 40 };
            src[idx + 2] = if checker { 230 } else { 50 };
            src[idx + 3] = 255;
        }
    }

    let mut encoded = Vec::new();
    for i in 0..14u64 {
        let pts_us = i * 33_333;
        let frame = CapturedFrame {
            display_id: 0,
            width: w,
            height: h,
            stride: w * 4,
            pixel_format: PixelFormat::Bgra8,
            capture_timestamp_us: pts_us,
            dirty_rects: Vec::new(),
            data: src.clone(),
            cursor: None,
        };
        encoded.clear();
        let meta = encoder.encode(&frame, &mut encoded).expect("encode panoramic frame");
        if !encoded.is_empty() {
            let flags = if meta.is_keyframe { 1u8 } else { 0u8 };
            raw_file.write_all(&pts_us.to_le_bytes()).unwrap();
            raw_file.write_all(&(160i32).to_le_bytes()).unwrap();
            raw_file.write_all(&(90i32).to_le_bytes()).unwrap();
            raw_file.write_all(&[flags, 0u8]).unwrap();
            raw_file.write_all(&(encoded.len() as u32).to_le_bytes()).unwrap();
            raw_file.write_all(&encoded).unwrap();
        }
    }
    raw_file.flush().unwrap();
    drop(raw_file);

    let cfg = TutorialVideoRecordConfig {
        quality_preset: TutorialVideoQualityPreset::Balanced,
        promo_backdrop: false,
        adaptive_sharpen_on_zoom: true,
        ..TutorialVideoRecordConfig::default()
    };
    let active_segments = vec![ZoomTimelineSegment {
        id: 1,
        start_ms: 50,
        end_ms: 350,
        focus_x_norm: 5_625,
        focus_y_norm: 5_278,
        zoom_x100: 150,
        trigger_source: "Alt+Z 手动锁定".to_owned(),
        enabled: true,
    }];

    let art1 = nndesk_media::rerender_mp4_with_timeline(&raw_path, &mp4_path, &cfg, &active_segments, None)
        .expect("rerender with zoom segment");
    assert!(art1.auto_zoom_used);
    assert!(art1.frame_count >= 10);
    assert!(art1.file_size_bytes > 512);
    let mp4_bytes = std::fs::read(&mp4_path).expect("read rerendered mp4");
    assert_eq!(&mp4_bytes[4..8], b"ftyp");

    // 取消放大后再次重渲染应退回 1:1 全景且 auto_zoom_used == false
    let mut disabled_segments = active_segments;
    disabled_segments[0].enabled = false;
    let art2 = nndesk_media::rerender_mp4_with_timeline(&raw_path, &mp4_path, &cfg, &disabled_segments, None)
        .expect("rerender with zoom disabled");
    assert!(!art2.auto_zoom_used);
    assert!(art2.frame_count >= 10);

    let _ = std::fs::remove_file(&raw_path);
    let _ = std::fs::remove_file(&mp4_path);
}
