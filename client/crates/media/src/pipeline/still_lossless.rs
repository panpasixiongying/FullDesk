//! 静帧无损补丁（Still Lossless Patch）发送端调度器与接收端画布合成器。
//!
//! 职责边界：
//! - `StillLosslessPatchScheduler`：在动转静驻留 `180ms` 后，结合四重清晰度护栏与体积软预算，
//!   对本轮运动累积的脏区矩形至多生成一次 `FrameFlags::STILL_LOSSLESS_PATCH` QOI 无损补丁帧；
//! - `ViewerStillLosslessCompositor`：缓存最近一帧已解码原始 BGRA8 画布，接收补丁帧后原位叠加
//!   100% 原始像素，并在补丁生效期间自动通知渲染管线跳过 CAS 锐化（下一帧常规视频到达后自动恢复）。
//!
//! @author kongweiguang

use std::time::{Duration, Instant};

use nndesk_application::{
    AppError,
    ports::media::{DecodedFrame, DirtyRect, EncodedFrame, PixelFormat},
};
use nndesk_domain::{ClarityEnhancementPolicy, StillLosslessGateInput, VideoCodecKind};
use nndesk_protocol::{
    FrameFlags, MAX_STILL_PATCH_TILES, StillLosslessPatch, VideoFrameHeader, WireVideoCodec,
};

use crate::codec::qoi_lossless::{
    apply_still_lossless_patch_to_bgra8, build_still_lossless_patch, coalesce_dirty_rects,
};

/// 画面由动态转入静止后触发无损补丁的默认静置驻留阈值（180ms）。
pub const DEFAULT_STILL_LOSSLESS_SETTLE_MS: u64 = 180;

/// 被控端静帧无损补丁调度器：在每次“动态 → 静止”切换且满足全部护栏后至多派发一次无损补丁。
#[derive(Clone, Debug)]
pub struct StillLosslessPatchScheduler {
    settle_duration: Duration,
    pending_dirty_rects: Vec<DirtyRect>,
    last_motion_at: Option<Instant>,
    patch_emitted_for_current_still: bool,
}

impl Default for StillLosslessPatchScheduler {
    /// 创建采用默认 `180ms` 驻留阈值的静帧无损补丁调度器。
    fn default() -> Self {
        Self::new(Duration::from_millis(DEFAULT_STILL_LOSSLESS_SETTLE_MS))
    }
}

impl StillLosslessPatchScheduler {
    /// 使用自定义静止驻留时长创建静帧无损补丁调度器。
    pub fn new(settle_duration: Duration) -> Self {
        Self {
            settle_duration,
            pending_dirty_rects: Vec::new(),
            last_motion_at: None,
            patch_emitted_for_current_still: false,
        }
    }

    /// 记录一帧真实动态画面的脏区集合，重置静止计时并允许下一次动转静触发无损补丁。
    /// 当采集层未上报脏区（切片为空）时自动以整帧矩形兜底。
    pub fn record_motion_dirty_rects(
        &mut self,
        rects: &[DirtyRect],
        full_w: u32,
        full_h: u32,
        now: Instant,
    ) {
        if full_w == 0 || full_h == 0 {
            return;
        }
        if rects.is_empty() {
            self.pending_dirty_rects.clear();
            self.pending_dirty_rects.push(DirtyRect {
                x: 0,
                y: 0,
                width: full_w,
                height: full_h,
            });
        } else {
            self.pending_dirty_rects.extend_from_slice(rects);
            if self.pending_dirty_rects.len() > MAX_STILL_PATCH_TILES * 2 {
                self.pending_dirty_rects = coalesce_dirty_rects(
                    &self.pending_dirty_rects,
                    full_w,
                    full_h,
                    MAX_STILL_PATCH_TILES,
                );
            }
        }
        self.last_motion_at = Some(now);
        self.patch_emitted_for_current_still = false;
    }

    /// 在切屏、分辨率跳变或 `AccessLost` 时清空历史脏区与计时状态。
    pub fn reset(&mut self) {
        self.pending_dirty_rects.clear();
        self.last_motion_at = None;
        self.patch_emitted_for_current_still = false;
    }
}

/// 构造静帧无损补丁帧所需的只读输入上下文（避免多参函数膨胀）。
#[derive(Clone, Copy, Debug)]
pub struct StillLosslessPatchRequest<'a> {
    pub now: Instant,
    pub policy: ClarityEnhancementPolicy,
    pub gate_input: StillLosslessGateInput,
    pub cached_bgra: &'a [u8],
    pub full_w: u32,
    pub full_h: u32,
    pub stride: u32,
    pub frame_seq: u64,
    pub capture_ts_us: u64,
    pub display_id: u16,
    pub codec: VideoCodecKind,
    pub budget_bytes: usize,
}

impl StillLosslessPatchScheduler {
    /// 查询当前静止周期是否已经尝试发送过静帧无损补丁。
    pub const fn has_emitted_for_current_still(&self) -> bool {
        self.patch_emitted_for_current_still
    }

    /// 查询当前是否仍存在待无损刷新的运动脏区。
    pub fn has_pending_dirty_rects(&self) -> bool {
        !self.pending_dirty_rects.is_empty()
    }

    /// 在静止轮询拍检查驻留时长、四重护栏与单次体积预算；满足条件时封装 `STILL_LOSSLESS_PATCH` 编码帧。
    pub fn maybe_build_patch_frame(&mut self, req: StillLosslessPatchRequest<'_>) -> Option<EncodedFrame> {
        if self.patch_emitted_for_current_still || self.pending_dirty_rects.is_empty() {
            return None;
        }
        if !req.policy.should_emit_still_lossless(req.gate_input) {
            return None;
        }
        let last_motion = self.last_motion_at?;
        if req.now.saturating_duration_since(last_motion) < self.settle_duration {
            return None;
        }

        let enc_started = Instant::now();
        let built = build_still_lossless_patch(
            req.cached_bgra,
            req.full_w,
            req.full_h,
            req.stride,
            &self.pending_dirty_rects,
            req.budget_bytes,
        );
        let patch = match built {
            Ok(Some(p)) => {
                self.patch_emitted_for_current_still = true;
                self.pending_dirty_rects.clear();
                p
            }
            Ok(None) => {
                self.patch_emitted_for_current_still = true;
                self.pending_dirty_rects.clear();
                return None;
            }
            Err(_) => return None,
        };
        let payload = patch.to_bytes().ok()?;
        if payload.len() > req.budget_bytes {
            return None;
        }
        let encode_time_us = enc_started
            .elapsed()
            .as_micros()
            .min(u128::from(u32::MAX)) as u32;
        let flags = FrameFlags::empty()
            .with(FrameFlags::STILL_LOSSLESS_PATCH)
            .with(FrameFlags::END_OF_ACCESS_UNIT);
        let header = VideoFrameHeader::new(
            req.frame_seq,
            req.capture_ts_us,
            req.display_id,
            WireVideoCodec::from_domain(req.codec),
            flags,
            payload.len() as u32,
        )
        .with_encode_time_us(encode_time_us);

        Some(EncodedFrame { header, payload })
    }
}

/// 主控端静帧无损补丁画布合成器：保存最近解码的原始 BGRA8 基帧并在补丁生效期自动抑制 CAS 锐化。
#[derive(Clone, Debug, Default)]
pub struct ViewerStillLosslessCompositor {
    width: u32,
    height: u32,
    stride: u32,
    bgra: Vec<u8>,
    lossless_overlay_active: bool,
}

impl ViewerStillLosslessCompositor {
    /// 创建初始画布为空的静帧无损补丁合成器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 在解码器冲刷、切屏或重置时清空缓存画布并恢复 CAS 锐化可用态。
    pub fn reset(&mut self) {
        self.width = 0;
        self.height = 0;
        self.stride = 0;
        self.bgra.clear();
        self.lossless_overlay_active = false;
    }

    /// 返回当前已缓存原始 BGRA8 基帧尺寸（若尚未收到常规视频帧则返回 `None`）。
    pub const fn canvas_dimensions(&self) -> Option<(u32, u32)> {
        if self.width > 0 && self.height > 0 {
            Some((self.width, self.height))
        } else {
            None
        }
    }

    /// 记录最新常规视频解码输出：同步更新原始 BGRA8 基帧缓存，并立即解除无损覆盖标志。
    pub fn on_video_frame_decoded(&mut self, frame: &DecodedFrame) {
        self.lossless_overlay_active = false;
        if frame.pixel_format != PixelFormat::Bgra8 || frame.width == 0 || frame.height == 0 {
            self.width = 0;
            self.height = 0;
            self.stride = 0;
            self.bgra.clear();
            return;
        }
        let Some(packed_stride) = frame.width.checked_mul(4) else {
            return;
        };
        if frame.stride < packed_stride {
            return;
        }
        let src_stride = frame.stride as usize;
        let row_bytes = packed_stride as usize;
        let height = frame.height as usize;
        let Some(min_src_len) = src_stride
            .checked_mul(height - 1)
            .and_then(|v| v.checked_add(row_bytes))
        else {
            return;
        };
        if frame.data.len() < min_src_len {
            return;
        }
        let Some(packed_len) = row_bytes.checked_mul(height) else {
            return;
        };

        self.width = frame.width;
        self.height = frame.height;
        self.stride = packed_stride;
        self.bgra.resize(packed_len, 0);
        if src_stride == row_bytes {
            self.bgra.copy_from_slice(&frame.data[..packed_len]);
        } else {
            for y in 0..height {
                let src_off = y * src_stride;
                let dst_off = y * row_bytes;
                self.bgra[dst_off..dst_off + row_bytes]
                    .copy_from_slice(&frame.data[src_off..src_off + row_bytes]);
            }
        }
    }

    /// 解码 `STILL_LOSSLESS_PATCH` 编码帧并叠加至缓存 BGRA8 基帧，返回全新合成 `DecodedFrame`。
    pub fn apply_lossless_patch_packet(
        &mut self,
        packet: &EncodedFrame,
    ) -> Result<Option<DecodedFrame>, AppError> {
        let mut out = Vec::new();
        self.apply_lossless_patch_packet_into(packet, &mut out)
    }

    /// 解码 `STILL_LOSSLESS_PATCH` 编码帧并叠加至缓存 BGRA8 基帧，优先复用 `dst_bgra` 缓冲区输出。
    pub fn apply_lossless_patch_packet_into(
        &mut self,
        packet: &EncodedFrame,
        dst_bgra: &mut Vec<u8>,
    ) -> Result<Option<DecodedFrame>, AppError> {
        let flags = packet
            .header
            .frame_flags()
            .map_err(|err| AppError::Media(format!("静帧无损补丁帧头标志非法：{err}")))?;
        if !flags.is_still_lossless_patch() {
            return Err(AppError::Media(
                "收到非 STILL_LOSSLESS_PATCH 标志的数据包".to_owned(),
            ));
        }
        if self.width == 0 || self.height == 0 || self.bgra.is_empty() {
            return Ok(None);
        }

        let dec_started = Instant::now();
        let patch = StillLosslessPatch::decode(&packet.payload)
            .map_err(|err| AppError::Media(format!("静帧无损补丁容器解码失败：{err}")))?;
        if patch.full_width != self.width || patch.full_height != self.height {
            return Ok(None);
        }

        let _applied_tiles = apply_still_lossless_patch_to_bgra8(
            &patch,
            &mut self.bgra,
            self.width,
            self.height,
            self.stride,
        )?;
        self.lossless_overlay_active = true;

        dst_bgra.clear();
        dst_bgra.extend_from_slice(&self.bgra);
        let decode_time_us = dec_started
            .elapsed()
            .as_micros()
            .min(u128::from(u32::MAX)) as u32;
        Ok(Some(DecodedFrame {
            frame_seq: packet.header.frame_seq,
            capture_timestamp_us: packet.header.capture_timestamp_us,
            decode_time_us,
            width: self.width,
            height: self.height,
            stride: self.stride,
            pixel_format: PixelFormat::Bgra8,
            data: std::mem::take(dst_bgra),
        }))
    }

    /// 返回当前展示画面是否处于静帧无损补丁叠加态。
    pub const fn is_lossless_overlay_active(&self) -> bool {
        self.lossless_overlay_active
    }

    /// 委托领域策略判定当前是否应自动跳过 CAS 锐化（无损补丁生效期恒为 `true`）。
    pub const fn should_skip_cas_sharpen(&self) -> bool {
        ClarityEnhancementPolicy::should_skip_cas_sharpen(self.lossless_overlay_active)
    }
}
