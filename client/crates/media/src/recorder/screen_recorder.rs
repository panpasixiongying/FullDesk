//! 宣传片级跟鼠平滑放大 MP4 屏幕录像引擎（`AutoZoomScreenRecorder`）。
//!
//! 核心链路：
//! 1. 通过 `CaptureFactory::create` 启动主屏高速采集（DXGI 桌面复制优先，自动降级 GDI）；
//! 2. 每帧采样鼠标全局坐标与点击边沿，经 `AutoZoomCamera` 推进临界阻尼弹簧镜头与严格边界钳制；
//! 3. 调用 `render_clamped_viewport_bgra` + `overlay_click_ripples_bgra` 渲染绝不越界的平滑缩放帧；
//! 4. 经 `EncoderFactory::create(H.264)`（NVENC / Media Foundation 硬编优先，透明回退 OpenH264）压缩，
//!    流式喂入 `Mp4H264Writer` 生成标准 `.mp4`（支持暂停扣时、静态画面低频保活降体积）。
//!
//! @author kongweiguang

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use nndesk_application::ports::media::{
    CaptureOutcome, CapturedFrame, EncoderConfig, PixelFormat,
};
use nndesk_domain::{
    AutoZoomCamera, ChromaSubsampling, ColorDepth, ClampedViewport, SharpnessMode,
    TutorialRecordRegion, TutorialVideoArtifact, TutorialVideoRecordConfig, VideoCodecKind,
};

use crate::{
    capture::CaptureFactory,
    codec::EncoderFactory,
    color::apply_cas_sharpen_bgra8_into,
    frame_pool::FrameBufferPool,
    recorder::{
        aac_audio::{AAC_FRAME_SAMPLES_PER_CH, RecorderAudioPipeline},
        live_hud::{LiveViewfinderOverlay, LiveViewfinderState},
        mp4_muxer::Mp4H264Writer,
        timeline_rerender::RawPanoramicWriter,
        viewport_render::{
            PromoFrameRect, overlay_click_ripples_in_rect_bgra, overlay_vector_cursor_bgra,
            render_clamped_viewport_bgra, render_promo_framed_viewport_bgra,
        },
    },
};

/// 实时录屏状态快照（供 UI 顶部/控制条显示时长、帧数、当前镜头倍率与跟随状态）。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VideoRecorderLiveStats {
    pub active: bool,
    pub paused: bool,
    pub elapsed_ms: u64,
    pub frames_encoded: u64,
    pub current_zoom_x100: u16,
    pub camera_following: bool,
    pub camera_manual_locked: bool,
    pub remaining_hold_ms: u64,
    pub last_error: Option<String>,
}

struct SharedState {
    stop: AtomicBool,
    paused: AtomicBool,
    elapsed_ms: AtomicU64,
    frames_encoded: AtomicU64,
    current_zoom_x100: AtomicU16,
    camera_following: AtomicBool,
    camera_manual_locked: AtomicBool,
    remaining_hold_ms: AtomicU64,
    pending_clicks: Mutex<Vec<(i32, i32)>>,
    pending_manual_toggle: AtomicBool,
    last_error: Mutex<Option<String>>,
}

/// 活跃中的跟鼠平滑放大 MP4 录屏会话句柄（Drop 时安全停止后台线程）。
pub struct AutoZoomScreenRecorder {
    shared: Arc<SharedState>,
    worker: Option<JoinHandle<Result<TutorialVideoArtifact, String>>>,
}

impl AutoZoomScreenRecorder {
    /// 启动后台跟鼠平滑放大录屏线程，将视频流式写入 `output_path`（通常为 `<tutorial_dir>/recording.mp4`）。
    pub fn start(
        output_path: PathBuf,
        config: TutorialVideoRecordConfig,
    ) -> Result<Self, String> {
        let shared = Arc::new(SharedState {
            stop: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            elapsed_ms: AtomicU64::new(0),
            frames_encoded: AtomicU64::new(0),
            current_zoom_x100: AtomicU16::new(100),
            camera_following: AtomicBool::new(false),
            camera_manual_locked: AtomicBool::new(false),
            remaining_hold_ms: AtomicU64::new(0),
            pending_clicks: Mutex::new(Vec::new()),
            pending_manual_toggle: AtomicBool::new(false),
            last_error: Mutex::new(None),
        });
        let worker_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("nndesk-autozoom-recorder".to_owned())
            .spawn(move || run_recording_loop(output_path, config, worker_shared))
            .map_err(|err| format!("启动跟鼠录屏线程失败：{err}"))?;

        Ok(Self {
            shared,
            worker: Some(handle),
        })
    }

    /// 切换暂停/继续录制（暂停期间不推进视频时间戳，恢复后无缝续接）。
    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Release);
    }

    /// 手动注入一次屏幕坐标点击（用于远程画布或其他事件源主动触发镜头推近）。
    pub fn notify_click_screen(&self, screen_x: i32, screen_y: i32) {
        if let Ok(mut guard) = self.shared.pending_clicks.lock() {
            guard.push((screen_x, screen_y));
        }
    }

    /// 手动触发一次镜头放大/退回切换（等价于按下 `Alt+Z`）。
    pub fn toggle_manual_zoom(&self) {
        self.shared
            .pending_manual_toggle
            .store(true, Ordering::Release);
    }

    /// 读取当前实时录屏统计信息（无阻塞）。
    pub fn live_stats(&self) -> VideoRecorderLiveStats {
        let last_error = self
            .shared
            .last_error
            .lock()
            .ok()
            .and_then(|g| g.clone());
        VideoRecorderLiveStats {
            active: !self.shared.stop.load(Ordering::Acquire),
            paused: self.shared.paused.load(Ordering::Acquire),
            elapsed_ms: self.shared.elapsed_ms.load(Ordering::Acquire),
            frames_encoded: self.shared.frames_encoded.load(Ordering::Acquire),
            current_zoom_x100: self.shared.current_zoom_x100.load(Ordering::Acquire),
            camera_following: self.shared.camera_following.load(Ordering::Acquire),
            camera_manual_locked: self.shared.camera_manual_locked.load(Ordering::Acquire),
            remaining_hold_ms: self.shared.remaining_hold_ms.load(Ordering::Acquire),
            last_error,
        }
    }

    /// 停止录制并等待 MP4 封口落盘完成，返回完整视频产物元数据。
    pub fn stop(mut self) -> Result<TutorialVideoArtifact, String> {
        self.shared.stop.store(true, Ordering::Release);
        match self.worker.take() {
            Some(handle) => match handle.join() {
                Ok(res) => res,
                Err(_) => Err("跟鼠录屏后台线程异常中断".to_owned()),
            },
            None => Err("录屏会话已结束".to_owned()),
        }
    }
}

impl Drop for AutoZoomScreenRecorder {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn record_error(shared: &SharedState, msg: String) -> String {
    if let Ok(mut guard) = shared.last_error.lock() {
        *guard = Some(msg.clone());
    }
    msg
}

fn run_recording_loop(
    output_path: PathBuf,
    config: TutorialVideoRecordConfig,
    shared: Arc<SharedState>,
) -> Result<TutorialVideoArtifact, String> {
    let pool = FrameBufferPool::new(4, 3840 * 2160 * 4);
    let (_cap_backend, mut capturer) =
        CaptureFactory::create(None, pool).map_err(|err| record_error(&shared, format!("初始化屏幕采集器失败：{err}")))?;

    let displays = capturer.displays().unwrap_or_default();
    let primary_disp = displays
        .iter()
        .find(|d| d.is_primary)
        .or_else(|| displays.first());
    let disp_origin = primary_disp.map(|d| (d.x, d.y)).unwrap_or((0, 0));

    // 等待首帧确定真实物理像素尺寸（最多等待 2.5s）
    let first_frame = wait_for_first_frame(capturer.as_mut(), &shared)
        .map_err(|err| record_error(&shared, err))?;

    let screen_w = first_frame.width.max(64);
    let screen_h = first_frame.height.max(64);
    let locked_region = config
        .capture_region
        .map(|r| r.clamped_to_screen(screen_w, screen_h))
        .unwrap_or(TutorialRecordRegion {
            x: 0,
            y: 0,
            width: screen_w,
            height: screen_h,
        });
    let region_origin = (locked_region.x.max(0) as u32, locked_region.y.max(0) as u32);
    let region_size = (locked_region.width.max(64), locked_region.height.max(64));

    let (out_w, out_h) = config.compute_output_dimensions(region_size.0, region_size.1);
    let fps = config.quality_preset.target_fps();
    let bitrate_kbps = config.quality_preset.bitrate_kbps_for(out_w, out_h);

    let enc_cfg = EncoderConfig {
        width: out_w,
        height: out_h,
        target_fps: fps,
        bitrate_kbps,
        chroma: ChromaSubsampling::Yuv420,
        color_depth: ColorDepth::Bit8,
        intra_refresh: false,
    };
    let (enc_backend, mut encoder) = EncoderFactory::create(VideoCodecKind::H264, enc_cfg, true)
        .map_err(|err| record_error(&shared, format!("初始化 H.264 视频编码器失败：{err}")))?;
    encoder.request_keyframe();

    let encoder_label = format!(
        "H.264 {} ({enc_backend:?})",
        if encoder.is_hardware() {
            "硬件编码"
        } else {
            "软件编码"
        }
    );

    let mut muxer = Mp4H264Writer::create(&output_path, out_w, out_h, fps)
        .map_err(|err| record_error(&shared, format!("创建 MP4 文件失败：{err}")))?;

    let audio_paused = Arc::new(AtomicBool::new(false));
    let mut audio_pipeline = RecorderAudioPipeline::try_start(
        config.record_mic_audio,
        config.record_system_audio,
        Arc::clone(&audio_paused),
    );
    if let Some(ap) = &audio_pipeline {
        muxer.enable_aac_audio(
            ap.sample_rate(),
            ap.channels(),
            ap.bitrate_bps(),
            ap.audio_specific_config(),
        );
    }

    let mut camera = AutoZoomCamera::new(region_size.0, region_size.1, &config);
    let viewfinder = LiveViewfinderOverlay::spawn(
        config.show_live_viewfinder_hud,
        disp_origin.0 + locked_region.x,
        disp_origin.1 + locked_region.y,
        region_size.0,
        region_size.1,
    );

    // 可选伴随全景原片流（raw_source.nndv）：开启跟鼠放大时静默尝试建立第二路 1:1 全景编码器，
    // 供录后时间轴删改无损重渲染；若显卡硬编并发槽已满则自动跳过，绝不影响主 MP4 录制。
    let mut raw_companion = if config.auto_zoom_follow_cursor && config.zoom_factor() > 1.01 {
        let raw_w = (region_size.0 & !1).max(64);
        let raw_h = (region_size.1 & !1).max(64);
        let raw_path = output_path.with_file_name("raw_source.nndv");
        let raw_enc_cfg = EncoderConfig {
            width: raw_w,
            height: raw_h,
            target_fps: fps,
            bitrate_kbps: bitrate_kbps.clamp(4_000, 14_000),
            chroma: ChromaSubsampling::Yuv420,
            color_depth: ColorDepth::Bit8,
            intra_refresh: false,
        };
        if let (Ok(writer), Ok((_, mut raw_enc))) = (
            RawPanoramicWriter::create(raw_path, raw_w, raw_h, fps),
            EncoderFactory::create(VideoCodecKind::H264, raw_enc_cfg, true),
        ) {
            raw_enc.request_keyframe();
            Some((
                writer,
                raw_enc,
                raw_w,
                raw_h,
                Vec::with_capacity((raw_w as usize) * (raw_h as usize) * 4),
                Vec::with_capacity(256 * 1024),
                0u64,
            ))
        } else {
            None
        }
    } else {
        None
    };

    let mut last_bgra = first_frame;
    let mut scaled_bgra: Vec<u8> = Vec::with_capacity((out_w as usize) * (out_h as usize) * 4);
    let mut cas_scratch: Vec<u8> = Vec::with_capacity((out_w as usize) * (out_h as usize) * 4);
    let mut encoded_buf: Vec<u8> = Vec::with_capacity(256 * 1024);

    let frame_interval = Duration::from_secs_f64(1.0 / f64::from(fps.max(1)));
    let keyframe_interval_us: u64 = 2_000_000; // 每 2 秒插入关键帧，兼顾拖动定位与小体积
    let static_keepalive_us: u64 = 250_000; // 画面完全静止且未缩放时降频至 4fps，大幅压缩文件体积

    let mut prev_tick = Instant::now();
    let mut last_hud_push = Instant::now() - Duration::from_secs(1);
    let mut media_pts_us: u64 = 0;
    let mut last_keyframe_pts_us: u64 = 0;
    let mut last_encoded_pts_us: u64 = 0;
    let mut prev_left_down = false;
    let mut prev_right_down = false;
    let mut prev_alt_z_down = false;
    let mut has_encoded_first = false;

    while !shared.stop.load(Ordering::Acquire) {
        let tick_start = Instant::now();
        let dt = tick_start.duration_since(prev_tick);
        prev_tick = tick_start;

        if shared.paused.load(Ordering::Acquire) {
            audio_paused.store(true, Ordering::Release);
            prev_left_down = false;
            prev_right_down = false;
            thread::sleep(Duration::from_millis(40));
            continue;
        }
        audio_paused.store(false, Ordering::Release);

        // 拉取实时编码好的 AAC-LC 音频帧并交错写入 MP4
        if let Some(ap) = &audio_pipeline {
            for pkt in ap.drain_packets() {
                let _ = muxer.write_aac_audio_frame(&pkt, AAC_FRAME_SAMPLES_PER_CH as u32);
            }
        }

        let dt_us = dt.as_micros().clamp(1_000, 100_000) as u64;
        media_pts_us = media_pts_us.saturating_add(dt_us);
        let now_ms = media_pts_us / 1_000;
        shared.elapsed_ms.store(now_ms, Ordering::Release);

        // 1. 抓取最新桌面画面（DXGI Unchanged 时复用上一帧以保证镜头动画依然 30/60fps 丝滑）
        let mut frame_changed = !has_encoded_first;
        match capturer.capture_next(8) {
            Ok(CaptureOutcome::Frame(frame)) => {
                if frame.pixel_format == PixelFormat::Bgra8
                    && frame.width == screen_w
                    && frame.height == screen_h
                {
                    last_bgra = frame;
                    frame_changed = true;
                }
            }
            Ok(CaptureOutcome::Unchanged) => {}
            Ok(CaptureOutcome::AccessLost) => {
                if let Ok((_, fresh)) =
                    CaptureFactory::create(None, FrameBufferPool::new(4, 3840 * 2160 * 4))
                {
                    capturer = fresh;
                }
            }
            Err(_) => {}
        }

        // 2. 采样鼠标位置、点击边沿、Alt+Z 热键与键盘活跃状态（映射至锁定录制区域局部坐标）
        let (cursor_screen_x, cursor_screen_y, left_down, right_down, alt_z_down, key_active) =
            sample_os_cursor_and_inputs();
        let cursor_local_x = f64::from(cursor_screen_x - disp_origin.0 - locked_region.x);
        let cursor_local_y = f64::from(cursor_screen_y - disp_origin.1 - locked_region.y);

        let left_edge = left_down && !prev_left_down;
        let right_edge = right_down && !prev_right_down;
        let alt_z_edge = alt_z_down && !prev_alt_z_down;
        prev_left_down = left_down;
        prev_right_down = right_down;
        prev_alt_z_down = alt_z_down;

        if alt_z_edge || shared.pending_manual_toggle.swap(false, Ordering::AcqRel) {
            camera.toggle_manual_zoom(now_ms, cursor_local_x, cursor_local_y);
        }
        if key_active {
            camera.notify_keyboard_activity(now_ms);
        }
        if left_edge || right_edge {
            camera.notify_click(now_ms, cursor_local_x, cursor_local_y);
        }
        if let Ok(mut pending) = shared.pending_clicks.lock() {
            for (sx, sy) in pending.drain(..) {
                let lx = f64::from(sx - disp_origin.0 - locked_region.x);
                let ly = f64::from(sy - disp_origin.1 - locked_region.y);
                camera.notify_click(now_ms, lx, ly);
            }
        }

        // 3. 推进弹簧阻尼虚拟镜头（绝对不超出录制区域）并更新防录屏实况 HUD
        let viewport = camera.step(
            dt_us as f64 / 1_000_000.0,
            now_ms,
            cursor_local_x,
            cursor_local_y,
        );
        let cam_status = camera.live_status(now_ms);
        shared.current_zoom_x100.store(
            (cam_status.current_zoom * 100.0).round().clamp(100.0, 250.0) as u16,
            Ordering::Release,
        );
        shared
            .camera_following
            .store(cam_status.is_following, Ordering::Release);
        shared
            .camera_manual_locked
            .store(cam_status.manual_locked, Ordering::Release);
        shared
            .remaining_hold_ms
            .store(cam_status.remaining_hold_ms, Ordering::Release);

        if alt_z_edge
            || left_edge
            || right_edge
            || last_hud_push.elapsed() >= Duration::from_millis(66)
        {
            last_hud_push = Instant::now();
            viewfinder.update(LiveViewfinderState {
                region_w: region_size.0,
                region_h: region_size.1,
                elapsed_ms: now_ms,
                paused: false,
                status: cam_status,
                viewport,
            });
        }
        let ripples = if config.show_click_ripple {
            camera.active_ripples(now_ms)
        } else {
            Vec::new()
        };
        let camera_moving = (viewport.zoom - 1.0).abs() > 0.004 || !ripples.is_empty();

        // 4. 静止桌面节能降频：画面无变化且镜头静止时跳过冗余帧编码，体积大幅缩小
        let need_encode = !has_encoded_first
            || frame_changed
            || camera_moving
            || media_pts_us.saturating_sub(last_encoded_pts_us) >= static_keepalive_us;

        if need_encode {
            let frame_rect = if config.promo_backdrop {
                render_promo_framed_viewport_bgra(
                    &last_bgra.data,
                    last_bgra.width,
                    last_bgra.height,
                    last_bgra.stride,
                    region_origin,
                    region_size,
                    viewport,
                    &mut scaled_bgra,
                    out_w,
                    out_h,
                )
            } else {
                render_clamped_viewport_bgra(
                    &last_bgra.data,
                    last_bgra.width,
                    last_bgra.height,
                    last_bgra.stride,
                    region_origin,
                    region_size,
                    viewport,
                    &mut scaled_bgra,
                    out_w,
                    out_h,
                );
                PromoFrameRect {
                    x: 0,
                    y: 0,
                    width: out_w,
                    height: out_h,
                }
            };
            let is_scaled = viewport.zoom > 1.03
                || frame_rect.width != region_size.0
                || frame_rect.height != region_size.1;
            if config.adaptive_sharpen_on_zoom
                && is_scaled
                && apply_cas_sharpen_bgra8_into(
                    &scaled_bgra,
                    out_w,
                    out_h,
                    out_w * 4,
                    SharpnessMode::Subtle,
                    &mut cas_scratch,
                )
                .is_ok()
            {
                std::mem::swap(&mut scaled_bgra, &mut cas_scratch);
            }
            if !ripples.is_empty() {
                overlay_click_ripples_in_rect_bgra(
                    &mut scaled_bgra,
                    out_w,
                    out_h,
                    frame_rect,
                    viewport,
                    &ripples,
                );
            }
            if config.vector_cursor_overlay {
                overlay_vector_cursor_bgra(
                    &mut scaled_bgra,
                    out_w,
                    out_h,
                    frame_rect,
                    viewport,
                    cursor_local_x,
                    cursor_local_y,
                    left_down || right_down,
                );
            }

            // 同步写出一帧未裁切全景原片至 raw_source.nndv（供录后时间轴删改无损重渲染）
            if let Some((
                raw_writer,
                raw_enc,
                raw_w,
                raw_h,
                raw_bgra,
                raw_encoded,
                raw_last_kf_us,
            )) = raw_companion.as_mut()
            {
                let pano_vp = ClampedViewport {
                    x: 0.0,
                    y: 0.0,
                    width: f64::from(region_size.0),
                    height: f64::from(region_size.1),
                    zoom: 1.0,
                };
                render_clamped_viewport_bgra(
                    &last_bgra.data,
                    last_bgra.width,
                    last_bgra.height,
                    last_bgra.stride,
                    region_origin,
                    region_size,
                    pano_vp,
                    raw_bgra,
                    *raw_w,
                    *raw_h,
                );
                if !has_encoded_first
                    || media_pts_us.saturating_sub(*raw_last_kf_us) >= keyframe_interval_us
                {
                    raw_enc.request_keyframe();
                    *raw_last_kf_us = media_pts_us;
                }
                let raw_frame = CapturedFrame {
                    display_id: 0,
                    width: *raw_w,
                    height: *raw_h,
                    stride: *raw_w * 4,
                    pixel_format: PixelFormat::Bgra8,
                    capture_timestamp_us: media_pts_us,
                    dirty_rects: Vec::new(),
                    data: std::mem::take(raw_bgra),
                    cursor: None,
                };
                raw_encoded.clear();
                let raw_res = raw_enc.encode(&raw_frame, raw_encoded);
                *raw_bgra = raw_frame.data;
                if let Ok(raw_meta) = raw_res
                    && !raw_encoded.is_empty()
                {
                    raw_writer.write_frame(
                        media_pts_us,
                        raw_meta.is_keyframe,
                        cursor_local_x.round() as i32,
                        cursor_local_y.round() as i32,
                        left_down || right_down,
                        raw_encoded,
                    );
                }
            }

            if !has_encoded_first
                || media_pts_us.saturating_sub(last_keyframe_pts_us) >= keyframe_interval_us
            {
                encoder.request_keyframe();
                last_keyframe_pts_us = media_pts_us;
            }

            let enc_frame = CapturedFrame {
                display_id: 0,
                width: out_w,
                height: out_h,
                stride: out_w * 4,
                pixel_format: PixelFormat::Bgra8,
                capture_timestamp_us: media_pts_us,
                dirty_rects: Vec::new(),
                data: std::mem::take(&mut scaled_bgra),
                cursor: None,
            };
            encoded_buf.clear();
            let encode_res = encoder.encode(&enc_frame, &mut encoded_buf);
            scaled_bgra = enc_frame.data;

            if let Ok(meta) = encode_res
                && !encoded_buf.is_empty()
                && muxer
                    .write_annex_b_frame(&encoded_buf, media_pts_us, meta.is_keyframe)
                    .unwrap_or(false)
            {
                has_encoded_first = true;
                last_encoded_pts_us = media_pts_us;
                shared
                    .frames_encoded
                    .store(muxer.frame_count(), Ordering::Release);
            }
        }

        let spent = tick_start.elapsed();
        if spent < frame_interval {
            thread::sleep(frame_interval - spent);
        }
    }

    drop(viewfinder);
    let zoom_segments = camera.finish_timeline(media_pts_us / 1_000);
    let timeline_json_path = {
        let json_path = output_path.with_file_name("camera_events.json");
        if let Ok(text) = serde_json::to_string_pretty(&zoom_segments)
            && std::fs::write(&json_path, text).is_ok()
        {
            Some(json_path.to_string_lossy().into_owned())
        } else {
            None
        }
    };
    let raw_source_path = raw_companion
        .take()
        .and_then(|(writer, ..)| writer.finish())
        .map(|p| p.to_string_lossy().into_owned());

    let audio_summary = if let Some(ap) = audio_pipeline.take() {
        let label = ap.summary().to_owned();
        for pkt in ap.stop_and_drain() {
            let _ = muxer.write_aac_audio_frame(&pkt, AAC_FRAME_SAMPLES_PER_CH as u32);
        }
        label
    } else if config.wants_audio() {
        "纯画面（未检测到可用音频设备）".to_owned()
    } else {
        "纯画面无音轨".to_owned()
    };

    let stats = muxer
        .finish()
        .map_err(|err| record_error(&shared, format!("封口 MP4 视频失败：{err}")))?;
    let file_name = stats
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recording.mp4")
        .to_owned();

    Ok(TutorialVideoArtifact {
        file_name,
        full_path: stats.path.to_string_lossy().into_owned(),
        duration_ms: stats.duration_ms,
        file_size_bytes: stats.file_size_bytes,
        width: out_w,
        height: out_h,
        fps,
        frame_count: stats.frame_count,
        auto_zoom_used: config.auto_zoom_follow_cursor && config.zoom_factor() > 1.01,
        encoder_label,
        has_audio: stats.has_audio,
        audio_summary: if stats.has_audio {
            audio_summary
        } else {
            "纯画面无音轨".to_owned()
        },
        zoom_segments,
        raw_source_path,
        timeline_json_path,
    })
}

fn wait_for_first_frame(
    capturer: &mut dyn nndesk_application::ports::media::ScreenCapturer,
    shared: &SharedState,
) -> Result<CapturedFrame, String> {
    let deadline = Instant::now() + Duration::from_millis(2500);
    while Instant::now() < deadline && !shared.stop.load(Ordering::Acquire) {
        match capturer.capture_next(50) {
            Ok(CaptureOutcome::Frame(frame))
                if frame.pixel_format == PixelFormat::Bgra8
                    && frame.width >= 64
                    && frame.height >= 64 =>
            {
                return Ok(frame);
            }
            Ok(CaptureOutcome::Unchanged | CaptureOutcome::AccessLost) => {
                thread::sleep(Duration::from_millis(16));
            }
            Ok(CaptureOutcome::Frame(_)) => {
                thread::sleep(Duration::from_millis(16));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(25));
            }
        }
    }
    Err("等待屏幕采集首帧超时，无法启动 MP4 录屏".to_owned())
}

#[cfg(windows)]
fn sample_os_cursor_and_inputs() -> (i32, i32, bool, bool, bool, bool) {
    use windows::Win32::{
        Foundation::POINT,
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, VK_BACK, VK_LBUTTON, VK_MENU, VK_RBUTTON, VK_RETURN, VK_SPACE,
            },
            WindowsAndMessaging::GetCursorPos,
        },
    };
    // SAFETY: 只读查询系统鼠标坐标与按键状态，无副作用。
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let left = (GetAsyncKeyState(i32::from(VK_LBUTTON.0)) as u16 & 0x8000) != 0;
        let right = (GetAsyncKeyState(i32::from(VK_RBUTTON.0)) as u16 & 0x8000) != 0;
        let alt = (GetAsyncKeyState(i32::from(VK_MENU.0)) as u16 & 0x8000) != 0;
        let key_z = (GetAsyncKeyState(i32::from(b'Z')) as u16 & 0x8000) != 0;
        let alt_z = alt && key_z;
        let typing = !alt
            && ([VK_SPACE.0, VK_RETURN.0, VK_BACK.0]
                .into_iter()
                .any(|vk| (GetAsyncKeyState(i32::from(vk)) as u16 & 0x8000) != 0)
                || (b'A'..=b'Z')
                    .any(|vk| (GetAsyncKeyState(i32::from(vk)) as u16 & 0x8000) != 0)
                || (b'0'..=b'9')
                    .any(|vk| (GetAsyncKeyState(i32::from(vk)) as u16 & 0x8000) != 0));
        (pt.x, pt.y, left, right, alt_z, typing)
    }
}

#[cfg(not(windows))]
fn sample_os_cursor_and_inputs() -> (i32, i32, bool, bool, bool, bool) {
    (0, 0, false, false, false, false)
}
