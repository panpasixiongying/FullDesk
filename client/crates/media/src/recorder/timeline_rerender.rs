//! 录屏全景原片伴随流（`raw_source.nndv`）与录后时间轴无损重渲染引擎（`rerender_mp4_with_timeline`）。
//!
//! 设计要点：
//! - 录制期间可选并行保存一份未经放大裁切的 1:1 全景 H.264 Annex-B 帧流（每帧仅记录 `pts_us`、`is_key`、
//!   鼠标坐标与按键态），上限 256 MiB 防占满磁盘，若第二路硬件编码槽位不可用则静默降级不干扰主录屏；
//! - 录制完成后，用户可在「图文教程」可视化缩放时间轴上删改/开关任意放大片段或调整倍率与留白画框，
//!   一键调用 `rerender_mp4_with_timeline` 从全景原片重新渲染出全新的锐利 `recording.mp4`（含 Catmull-Rom + 轻度 CAS）。
//!
//! @author kongweiguang

use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

use nndesk_application::ports::media::{CapturedFrame, EncodedFrame, EncoderConfig, PixelFormat};
use nndesk_domain::{
    AutoZoomCamera, ChromaSubsampling, ColorDepth, SharpnessMode, TutorialVideoArtifact,
    TutorialVideoRecordConfig, VideoCodecKind, ZoomTimelineSegment,
};
use nndesk_protocol::{FrameFlags, VideoFrameHeader, WireVideoCodec};

use crate::{
    codec::{DecoderFactory, EncoderFactory},
    color::apply_cas_sharpen_bgra8_into,
    recorder::{
        mp4_muxer::Mp4H264Writer,
        viewport_render::{
            PromoFrameRect, overlay_vector_cursor_bgra, render_clamped_viewport_bgra,
            render_promo_framed_viewport_bgra,
        },
    },
};

const RAW_MAGIC: &[u8; 8] = b"NNDV0001";
const MAX_RAW_SOURCE_BYTES: u64 = 256 * 1024 * 1024;

/// 伴随落盘的全景原片帧流写入器。
pub(crate) struct RawPanoramicWriter {
    path: PathBuf,
    writer: BufWriter<File>,
    bytes_written: u64,
    frame_count: u64,
    exhausted: bool,
}

impl RawPanoramicWriter {
    pub(crate) fn create(
        path: PathBuf,
        width: u32,
        height: u32,
        fps: u16,
    ) -> Result<Self, String> {
        let file = File::create(&path).map_err(|err| format!("创建全景原片缓存失败：{err}"))?;
        let mut writer = BufWriter::with_capacity(256 * 1024, file);
        let mut header = Vec::with_capacity(20);
        header.extend_from_slice(RAW_MAGIC);
        header.extend_from_slice(&width.to_le_bytes());
        header.extend_from_slice(&height.to_le_bytes());
        header.extend_from_slice(&fps.to_le_bytes());
        header.extend_from_slice(&0u16.to_le_bytes());
        writer
            .write_all(&header)
            .map_err(|err| format!("写入全景原片文件头失败：{err}"))?;
        Ok(Self {
            path,
            writer,
            bytes_written: header.len() as u64,
            frame_count: 0,
            exhausted: false,
        })
    }

    pub(crate) fn write_frame(
        &mut self,
        pts_us: u64,
        is_keyframe: bool,
        cursor_x: i32,
        cursor_y: i32,
        pressed: bool,
        annex_b: &[u8],
    ) {
        if self.exhausted || annex_b.is_empty() {
            return;
        }
        let rec_len = 22u64 + annex_b.len() as u64;
        if self.bytes_written.saturating_add(rec_len) > MAX_RAW_SOURCE_BYTES {
            self.exhausted = true;
            return;
        }
        let mut hdr = [0u8; 22];
        hdr[0..8].copy_from_slice(&pts_us.to_le_bytes());
        hdr[8] = u8::from(is_keyframe);
        hdr[9..13].copy_from_slice(&cursor_x.to_le_bytes());
        hdr[13..17].copy_from_slice(&cursor_y.to_le_bytes());
        hdr[17] = u8::from(pressed);
        hdr[18..22].copy_from_slice(&(annex_b.len() as u32).to_le_bytes());
        if self.writer.write_all(&hdr).is_ok() && self.writer.write_all(annex_b).is_ok() {
            self.bytes_written = self.bytes_written.saturating_add(rec_len);
            self.frame_count = self.frame_count.saturating_add(1);
        } else {
            self.exhausted = true;
        }
    }

    pub(crate) fn finish(mut self) -> Option<PathBuf> {
        let _ = self.writer.flush();
        if self.frame_count >= 2 && !self.exhausted {
            Some(self.path)
        } else {
            let _ = std::fs::remove_file(&self.path);
            None
        }
    }
}

/// 按用户编辑后的时间轴和全景原片内的录制区局部光标重建镜头，取景与光标叠加共用同一坐标系。
pub fn rerender_mp4_with_timeline(
    raw_source_path: &Path,
    output_mp4_path: &Path,
    config: &TutorialVideoRecordConfig,
    segments: &[ZoomTimelineSegment],
    timeline_json_path: Option<String>,
) -> Result<TutorialVideoArtifact, String> {
    let file =
        File::open(raw_source_path).map_err(|err| format!("打开全景原片缓存失败：{err}"))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut hdr = [0u8; 20];
    reader
        .read_exact(&mut hdr)
        .map_err(|err| format!("读取全景原片头失败：{err}"))?;
    if &hdr[0..8] != RAW_MAGIC {
        return Err("全景原片文件头魔数不匹配，无法重渲染".to_owned());
    }
    let src_w = u32::from_le_bytes(hdr[8..12].try_into().unwrap_or([0; 4])).max(64);
    let src_h = u32::from_le_bytes(hdr[12..16].try_into().unwrap_or([0; 4])).max(64);
    let fps = u16::from_le_bytes(hdr[16..18].try_into().unwrap_or([30, 0])).clamp(15, 60);

    let (_dec_backend, mut decoder) = DecoderFactory::create(VideoCodecKind::H264, true)
        .or_else(|_| DecoderFactory::create(VideoCodecKind::H264, false))
        .map_err(|err| format!("初始化全景原片 H.264 解码器失败：{err}"))?;

    let (out_w, out_h) = config.compute_output_dimensions(src_w, src_h);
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
    let (enc_backend, mut encoder) =
        EncoderFactory::create(VideoCodecKind::H264, enc_cfg.clone(), true)
            .or_else(|_| EncoderFactory::create(VideoCodecKind::H264, enc_cfg, false))
            .map_err(|err| format!("初始化重渲染 H.264 编码器失败：{err}"))?;
    encoder.request_keyframe();
    let encoder_label = format!(
        "H.264 {} ({enc_backend:?} · 时间轴重渲染)",
        if encoder.is_hardware() {
            "硬件编码"
        } else {
            "软件编码"
        }
    );

    let tmp_mp4 = output_mp4_path.with_extension("rerender.tmp.mp4");
    let mut muxer = Mp4H264Writer::create(&tmp_mp4, out_w, out_h, fps)
        .map_err(|err| format!("创建重渲染临时 MP4 失败：{err}"))?;

    let mut camera = AutoZoomCamera::new(src_w, src_h, config);
    let mut scaled_bgra = Vec::with_capacity((out_w as usize) * (out_h as usize) * 4);
    let mut cas_scratch = Vec::with_capacity((out_w as usize) * (out_h as usize) * 4);
    let mut encoded_buf = Vec::with_capacity(256 * 1024);

    let mut frame_seq = 1u64;
    let mut prev_pts_us: Option<u64> = None;
    let mut last_keyframe_pts_us = 0u64;
    let keyframe_interval_us = 2_000_000u64;

    loop {
        let mut rec = [0u8; 22];
        match reader.read_exact(&mut rec) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(err) => return Err(format!("读取全景原片帧头失败：{err}")),
        }
        let pts_us = u64::from_le_bytes(rec[0..8].try_into().unwrap_or([0; 8]));
        let is_key = rec[8] != 0;
        let cursor_x = i32::from_le_bytes(rec[9..13].try_into().unwrap_or([0; 4]));
        let cursor_y = i32::from_le_bytes(rec[13..17].try_into().unwrap_or([0; 4]));
        let pressed = rec[17] != 0;
        let payload_len = u32::from_le_bytes(rec[18..22].try_into().unwrap_or([0; 4])) as usize;
        if payload_len == 0 || payload_len > 32 * 1024 * 1024 {
            break;
        }
        let mut payload = vec![0u8; payload_len];
        if reader.read_exact(&mut payload).is_err() {
            break;
        }

        let flags = if is_key {
            FrameFlags::empty()
                .with(FrameFlags::KEY_FRAME)
                .with(FrameFlags::END_OF_ACCESS_UNIT)
        } else {
            FrameFlags::empty().with(FrameFlags::END_OF_ACCESS_UNIT)
        };
        let pkt = EncodedFrame {
            header: VideoFrameHeader::new(
                frame_seq,
                pts_us,
                0,
                WireVideoCodec::H264,
                flags,
                payload.len() as u32,
            ),
            payload,
        };
        frame_seq = frame_seq.saturating_add(1);

        let Ok(Some(decoded)) = decoder.decode(&pkt) else {
            continue;
        };
        if decoded.pixel_format != PixelFormat::Bgra8 || decoded.width < 2 || decoded.height < 2 {
            continue;
        }

        let dt_secs = prev_pts_us
            .map(|p| pts_us.saturating_sub(p) as f64 / 1_000_000.0)
            .unwrap_or(1.0 / f64::from(fps.max(1)));
        prev_pts_us = Some(pts_us);

        let viewport = camera.step_with_script_and_cursor(
            dt_secs,
            pts_us / 1000,
            segments,
            f64::from(cursor_x),
            f64::from(cursor_y),
        );
        let frame_rect = if config.promo_backdrop {
            render_promo_framed_viewport_bgra(
                &decoded.data,
                decoded.width,
                decoded.height,
                decoded.stride,
                (0, 0),
                (decoded.width, decoded.height),
                viewport,
                &mut scaled_bgra,
                out_w,
                out_h,
            )
        } else {
            render_clamped_viewport_bgra(
                &decoded.data,
                decoded.width,
                decoded.height,
                decoded.stride,
                (0, 0),
                (decoded.width, decoded.height),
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
            || frame_rect.width != decoded.width
            || frame_rect.height != decoded.height;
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

        if config.vector_cursor_overlay {
            overlay_vector_cursor_bgra(
                &mut scaled_bgra,
                out_w,
                out_h,
                frame_rect,
                viewport,
                f64::from(cursor_x),
                f64::from(cursor_y),
                pressed,
            );
        }

        if pts_us == 0 || pts_us.saturating_sub(last_keyframe_pts_us) >= keyframe_interval_us {
            encoder.request_keyframe();
            last_keyframe_pts_us = pts_us;
        }
        let enc_frame = CapturedFrame {
            display_id: 0,
            width: out_w,
            height: out_h,
            stride: out_w * 4,
            pixel_format: PixelFormat::Bgra8,
            capture_timestamp_us: pts_us,
            dirty_rects: Vec::new(),
            data: std::mem::take(&mut scaled_bgra),
            cursor: None,
        };
        encoded_buf.clear();
        let encode_res = encoder.encode(&enc_frame, &mut encoded_buf);
        scaled_bgra = enc_frame.data;
        if let Ok(meta) = encode_res
            && !encoded_buf.is_empty()
        {
            let _ = muxer.write_annex_b_frame(&encoded_buf, pts_us, meta.is_keyframe);
        }
    }

    let stats = muxer
        .finish()
        .map_err(|err| format!("封口重渲染 MP4 失败：{err}"))?;
    std::fs::rename(&tmp_mp4, output_mp4_path).or_else(|_| {
        std::fs::copy(&tmp_mp4, output_mp4_path)
            .map(|_| ())
            .inspect(|_| {
                let _ = std::fs::remove_file(&tmp_mp4);
            })
    })
    .map_err(|err| format!("替换输出 MP4 文件失败：{err}"))?;

    let file_size_bytes = std::fs::metadata(output_mp4_path)
        .map(|m| m.len())
        .unwrap_or(stats.file_size_bytes);
    let file_name = output_mp4_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recording.mp4")
        .to_owned();

    Ok(TutorialVideoArtifact {
        file_name,
        full_path: output_mp4_path.to_string_lossy().into_owned(),
        duration_ms: stats.duration_ms,
        file_size_bytes,
        width: out_w,
        height: out_h,
        fps,
        frame_count: stats.frame_count,
        auto_zoom_used: segments.iter().any(|s| s.enabled && s.zoom_x100 > 101),
        encoder_label,
        has_audio: false,
        audio_summary: "纯画面无音轨（时间轴重渲染）".to_owned(),
        zoom_segments: segments.to_vec(),
        raw_source_path: Some(raw_source_path.to_string_lossy().into_owned()),
        timeline_json_path,
    })
}
