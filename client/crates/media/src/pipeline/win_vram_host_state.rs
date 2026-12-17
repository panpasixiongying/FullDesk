//! Windows VRAM 零拷贝被控端循环状态机：负责静帧缓存重编、GPU 编码派发、连续报错自愈与控制指令处理。
//!
//! @author kongweiguang

use std::{
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender};
use nndesk_application::ports::media::{CursorInfo, EncodedFrame, EncoderConfig, ScreenCapturer};
use tracing::{debug, info, warn};
use windows::{
    Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D},
    core::Interface,
};

use crate::{
    capture::win_dxgi::DxgiScreenCapturer,
    codec::win_mf_enc_vram::VramEncoderBackend,
    input::CursorStateTracker,
    pipeline::{
        host_runner::{
            EncoderPipelineShape, HostPipelineCommand, pin_reconfigure_to_captured_dimensions,
            target_frame_interval, track_captured_dimensions,
        },
        still_keepalive::{
            DirtyRatioWindow, MAX_BACKPRESSURE_SUPPRESS_WINDOW, PacketDispatchInput,
            PacketDispatchOutcome, SharedHostCounters, StillPacingTracker, UnchangedEncodeAction,
            dispatch_encoded_packet,
        },
    },
};

const VRAM_ENCODE_REBUILD_ERROR_THRESHOLD: u32 = 3;

pub(crate) struct StillFrameCache {
    pub(crate) texture: ID3D11Texture2D,
    pub(crate) display_id: u16,
}

pub(crate) struct VramLoopState {
    pub(crate) capturer: DxgiScreenCapturer,
    pub(crate) encoder: VramEncoderBackend,
    pub(crate) encoded_tx: Sender<EncodedFrame>,
    pub(crate) counters: Arc<SharedHostCounters>,
    pub(crate) frame_seq: u64,
    pub(crate) encoded_scratch: Vec<u8>,
    pub(crate) cursor_tracker: CursorStateTracker,
    pub(crate) frame_interval: Duration,
    pub(crate) captured_dimensions: Option<(u32, u32)>,
    pub(crate) last_pipeline_shape: Option<EncoderPipelineShape>,
    pub(crate) still_cache: Option<StillFrameCache>,
    pub(crate) still_pacing: StillPacingTracker,
    pub(crate) pending_idr_reencode: bool,
    pub(crate) idr_reencode_non_keyframe_attempts: u8,
    pub(crate) consecutive_encode_errors: u32,
    pub(crate) backpressure_skipped_frames: u32,
    pub(crate) has_unencoded_still_update: bool,
    pub(crate) last_dispatched_at: Instant,
    pub(crate) chroma_arbiter: nndesk_uu_engine::chroma_adaptive::AdaptiveChromaArbiter,
    pub(crate) started_at: Instant,
    pub(crate) last_chroma_eval_sec: u64,
    pub(crate) dirty_window: DirtyRatioWindow,
    pub(crate) last_encode_ms: f32,
    pub(crate) encoder_cfg: Option<EncoderConfig>,
    pub(crate) uu_engine: nndesk_domain::UuEngineConfig,
    pub(crate) allow_444: bool,
}

impl VramLoopState {
    /// 清空静帧缓存纹理与静态保活节拍状态，防止跨设备或切屏后复用失效纹理。
    pub(crate) fn clear_still_cache(&mut self) {
        self.still_cache = None;
        self.still_pacing.on_reset();
        self.counters.in_keepalive.store(false, Ordering::Release);
    }

    /// 过滤冗余光标事件并将有效位置或形状增量零阻塞投递到光标通道。
    pub(crate) fn emit_cursor(
        &mut self,
        cursor: Option<CursorInfo>,
        cursor_tx: &Sender<CursorInfo>,
    ) {
        if let Some(c) = cursor
            && let Some(delta) = self.cursor_tracker.filter_delta(c)
        {
            let _ = cursor_tx.try_send(delta);
        }
    }

    /// 标记编码器下一帧强制输出 IDR 并武装静帧缓存重编回补标志。
    pub(crate) fn arm_idr_reencode(&mut self) {
        self.encoder.request_keyframe();
        self.pending_idr_reencode = true;
        self.idr_reencode_non_keyframe_attempts = 0;
    }

    /// 检测编码器底层 `ID3D11Device` 是否更换，若变更则同步重绑 DXGI 采集共享设备。
    pub(crate) fn sync_device_change(&mut self, prev_dev_raw: usize) -> bool {
        let changed = device_raw_addr(self.encoder.d3d11_device()) != prev_dev_raw;
        if changed
            && let Err(err) = self
                .capturer
                .rebind_shared_device(self.encoder.d3d11_device().cloned())
        {
            warn!("编码器设备变更后重绑 DXGI 共享设备失败：{err}");
        }
        changed
    }

    /// 对给定 GPU 纹理执行硬编并派发压缩包，连续报错达阈值时自动重置编码会话自愈。
    pub(crate) fn encode_and_dispatch(
        &mut self,
        texture: &ID3D11Texture2D,
        display_id: u16,
        capture_timestamp_us: u64,
        is_keepalive: bool,
    ) -> (bool, bool) {
        let prev_dev_raw = device_raw_addr(self.encoder.d3d11_device());
        let enc_started = Instant::now();
        let encode_res = self.encoder.encode_d3d11_texture(
            texture,
            capture_timestamp_us,
            &mut self.encoded_scratch,
        );
        self.last_encode_ms = enc_started.elapsed().as_secs_f32() * 1000.0;
        let device_changed = self.sync_device_change(prev_dev_raw);

        match encode_res {
            Ok(meta) if !self.encoded_scratch.is_empty() => {
                self.consecutive_encode_errors = 0;
                let outcome = dispatch_encoded_packet(
                    &mut self.frame_seq,
                    &mut self.pending_idr_reencode,
                    &mut self.idr_reencode_non_keyframe_attempts,
                    PacketDispatchInput {
                        codec: self.encoder.kind(),
                        display_id,
                        capture_timestamp_us,
                        meta,
                        is_keepalive,
                        payload: self.encoded_scratch.clone(),
                        encoded_tx: &self.encoded_tx,
                        counters: &self.counters,
                    },
                );
                match outcome {
                    PacketDispatchOutcome::Sent => (false, device_changed),
                    PacketDispatchOutcome::ChannelFullNeedsIdr => {
                        self.encoder.request_keyframe();
                        (false, device_changed)
                    }
                    PacketDispatchOutcome::Disconnected => {
                        debug!("VRAM 编码输出通道已关闭，结束媒体线程");
                        (true, device_changed)
                    }
                }
            }
            Ok(_) => (false, device_changed),
            Err(err) => {
                self.consecutive_encode_errors = self.consecutive_encode_errors.saturating_add(1);
                warn!(
                    errors = self.consecutive_encode_errors,
                    "VRAM 单帧编码失败：{err}"
                );
                let mut rebuilt_dev_changed = device_changed;
                if self.consecutive_encode_errors >= VRAM_ENCODE_REBUILD_ERROR_THRESHOLD {
                    let before_dev = device_raw_addr(self.encoder.d3d11_device());
                    self.consecutive_encode_errors = 0;
                    match self.encoder.reset_session() {
                        Ok(()) => {
                            rebuilt_dev_changed |= self.sync_device_change(before_dev);
                            self.clear_still_cache();
                            warn!("连续 VRAM 编码失败达阈值，已重建硬件编码会话");
                        }
                        Err(reset_err) => warn!("重建 VRAM 硬件编码会话失败：{reset_err}"),
                    }
                }
                self.arm_idr_reencode();
                (false, rebuilt_dev_changed)
            }
        }
    }

    /// 处理桌面无变化（`WAIT_TIMEOUT`）轮询：驱动首帧初始快照、IDR 回补、动转静细化与保活脉冲。
    pub(crate) fn handle_unchanged_tick(
        &mut self,
        cursor_tx: &Sender<CursorInfo>,
        backpressured: bool,
    ) -> bool {
        if !backpressured {
            self.backpressure_skipped_frames = 0;
        }
        let action = self.still_pacing.poll_unchanged_action(
            self.pending_idr_reencode,
            self.still_cache.is_some(),
            Instant::now(),
        );
        let flush_suppressed_still = self.has_unencoded_still_update
            && self.last_dispatched_at.elapsed() >= MAX_BACKPRESSURE_SUPPRESS_WINDOW;
        let disconnected = match action {
            UnchangedEncodeAction::IdleNoop => false,
            UnchangedEncodeAction::RefinementPFrame
                if backpressured && !flush_suppressed_still =>
            {
                false
            }
            UnchangedEncodeAction::KeepalivePFrame if backpressured => false,
            UnchangedEncodeAction::BootstrapInitialSnapshotIdr => {
                match self.capturer.capture_initial_gpu_snapshot() {
                    Ok(snap) => {
                        self.emit_cursor(snap.cursor, cursor_tx);
                        let ts = self
                            .still_pacing
                            .next_monotonic_timestamp_us(snap.capture_timestamp_us);
                        let _ = track_captured_dimensions(
                            &mut self.captured_dimensions,
                            &mut self.last_pipeline_shape,
                            snap.width,
                            snap.height,
                        );
                        self.encoder.request_keyframe();
                        let (disc, dev_changed) =
                            self.encode_and_dispatch(&snap.texture, snap.display_id, ts, false);
                        if dev_changed {
                            self.clear_still_cache();
                        } else {
                            self.still_cache = Some(StillFrameCache {
                                texture: snap.texture,
                                display_id: snap.display_id,
                            });
                            self.still_pacing
                                .complete_idr_dispatch(true, Instant::now());
                        }
                        disc
                    }
                    Err(err) => {
                        warn!("合成 DXGI 初始桌面 GPU 快照失败：{err}");
                        false
                    }
                }
            }
            UnchangedEncodeAction::ImmediateIdrFromCache => self.reencode_cached_vram(true, false),
            UnchangedEncodeAction::RefinementPFrame => self.reencode_cached_vram(false, false),
            UnchangedEncodeAction::KeepalivePFrame => self.reencode_cached_vram(false, true),
        };
        self.counters
            .in_keepalive
            .store(self.still_pacing.is_in_keepalive(), Ordering::Release);
        disconnected
    }

    /// 复用最近一帧已采集的显存纹理重新编码（用于静帧 IDR 回补、QP 细化或保活帧）。
    fn reencode_cached_vram(&mut self, force_idr: bool, is_keepalive: bool) -> bool {
        let Some(cached) = self.still_cache.as_ref() else {
            return false;
        };
        let (texture, display_id) = (cached.texture.clone(), cached.display_id);
        let ts = self.still_pacing.fresh_reencode_timestamp_us();
        let is_refinement = !force_idr && !is_keepalive;
        self.encoder.set_still_refinement_hint(is_refinement);
        if force_idr {
            self.encoder.request_keyframe();
        }
        let (disc, dev_changed) = self.encode_and_dispatch(&texture, display_id, ts, is_keepalive);
        self.backpressure_skipped_frames = 0;
        self.has_unencoded_still_update = false;
        self.last_dispatched_at = Instant::now();
        let bytes = self.encoded_scratch.len();
        if dev_changed {
            self.clear_still_cache();
        } else {
            let now = Instant::now();
            if force_idr {
                self.still_pacing.complete_idr_dispatch(false, now);
            } else if is_keepalive {
                self.still_pacing.complete_keepalive(now);
            } else {
                self.still_pacing.complete_refinement(bytes, now);
            }
        }
        disc
    }

    /// 按 1 秒粒度结合 DXGI 真实脏区面积占比与单帧编码耗时驱动 `AdaptiveChromaArbiter`：
    /// 静态代码/文档场景平滑升至真 4:4:4（AYUV），全屏视频/游戏或拥塞时平滑退回 4:2:0 保高帧率。
    pub(crate) fn maybe_evaluate_chroma(&mut self, current_fps: f32, congested: bool) {
        if !self.uu_engine.effective_media_enterprise_guard() || !self.allow_444 {
            return;
        }
        let elapsed_sec = self.started_at.elapsed().as_secs();
        if elapsed_sec <= self.last_chroma_eval_sec {
            return;
        }
        self.last_chroma_eval_sec = elapsed_sec;
        let dirty_area_ratio = self.dirty_window.take_window_ratio();
        let can_upgrade_444 = self.encoder_cfg.as_ref().is_some_and(|cfg| {
            cfg.color_depth == nndesk_domain::ColorDepth::Bit8 && cfg.target_fps <= 60
        });
        let Some(new_chroma) = self.chroma_arbiter.observe(
            elapsed_sec,
            nndesk_uu_engine::chroma_adaptive::FrameMotionSample {
                dirty_area_ratio,
                current_fps,
                encode_ms: self.last_encode_ms,
                congested,
                peer_supports_444: can_upgrade_444,
            },
        ) else {
            return;
        };
        let Some(prev_cfg) = self.encoder_cfg.as_ref() else {
            return;
        };
        let prev_chroma = prev_cfg.chroma;
        if prev_chroma == new_chroma {
            return;
        }
        let mut updated = prev_cfg.clone();
        updated.chroma = new_chroma;
        pin_reconfigure_to_captured_dimensions(&mut updated, self.captured_dimensions);
        let next_shape = EncoderPipelineShape::from_config(&updated);
        let shape_changed = self
            .last_pipeline_shape
            .is_some_and(|prev| prev != next_shape);
        let prev_dev_raw = device_raw_addr(self.encoder.d3d11_device());
        match self.encoder.reconfigure(&updated) {
            Ok(()) => {
                self.encoder_cfg = Some(updated);
                self.last_pipeline_shape = Some(next_shape);
                info!(
                    chroma = ?new_chroma,
                    dirty_area_ratio,
                    encode_ms = self.last_encode_ms,
                    "VRAM 管线色度自适应已热切换"
                );
                let device_changed = self.sync_device_change(prev_dev_raw);
                if device_changed {
                    self.clear_still_cache();
                }
                if shape_changed || device_changed {
                    self.arm_idr_reencode();
                }
            }
            Err(err) => {
                self.chroma_arbiter.rollback_to(prev_chroma);
                warn!(
                    prev_chroma = ?prev_chroma,
                    attempted_chroma = ?new_chroma,
                    "VRAM 管线色度自适应热重配失败，已回滚色度与仲裁器状态：{err}"
                );
            }
        }
    }

    /// 排空控制面下发的全部热更新指令（强制 IDR、码率/帧率重配、切屏或停机）。
    pub(crate) fn drain_commands(&mut self, cmd_rx: &Receiver<HostPipelineCommand>) -> bool {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                HostPipelineCommand::RequestIdr => self.arm_idr_reencode(),
                HostPipelineCommand::Reconfigure(mut cfg) => {
                    pin_reconfigure_to_captured_dimensions(&mut cfg, self.captured_dimensions);
                    self.counters.set_target_fps(cfg.target_fps);
                    self.frame_interval = target_frame_interval(cfg.target_fps);
                    self.encoder_cfg = Some(cfg.clone());
                    let next_shape = EncoderPipelineShape::from_config(&cfg);
                    let shape_changed = self
                        .last_pipeline_shape
                        .is_some_and(|prev| prev != next_shape);
                    self.last_pipeline_shape = Some(next_shape);
                    let prev_dev_raw = device_raw_addr(self.encoder.d3d11_device());
                    let device_changed = match self.encoder.reconfigure(&cfg) {
                        Ok(()) => self.sync_device_change(prev_dev_raw),
                        Err(err) => {
                            warn!("VRAM 编码器热重配失败：{err}");
                            false
                        }
                    };
                    if device_changed {
                        self.clear_still_cache();
                    }
                    if shape_changed || device_changed {
                        self.arm_idr_reencode();
                    }
                }
                HostPipelineCommand::SwitchDisplay(display_id) => {
                    if let Err(err) = self.capturer.select_display(display_id) {
                        warn!("VRAM 采集切换显示器 #{display_id} 失败：{err}");
                    } else {
                        self.captured_dimensions = None;
                        self.counters.clear_captured_dimensions();
                        self.clear_still_cache();
                        self.cursor_tracker.reset();
                        self.arm_idr_reencode();
                    }
                }
                HostPipelineCommand::Stop => return true,
            }
        }
        false
    }
}

/// 返回可选 `ID3D11Device` COM 指针地址数值，用于轻量判定设备实例是否发生重建。
fn device_raw_addr(device: Option<&ID3D11Device>) -> usize {
    device.map_or(0, |dev| dev.as_raw() as usize)
}
