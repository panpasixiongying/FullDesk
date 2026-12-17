//! 被控端专用高优先级媒体管线线程（`HostMediaRunner`）：
//! 驱动 `ScreenCapturer` → `VideoEncoder` → 有界 `crossbeam-channel` 零阻塞桥接异步发送层，
//! 支持动转静 30fps 画质收敛、1~2fps 超低体积静态保活 P 帧、首帧静止快照保底 IDR、即时强制 IDR 与优雅退出。
//!
//! @author kongweiguang

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use nndesk_application::{
    AppError, ShutdownDeadline,
    ports::media::{
        CaptureOutcome, CapturedFrame, CursorInfo, EncodedFrame, EncoderConfig, PixelFormat,
        ScreenCapturer, VideoEncoder,
    },
};
use nndesk_domain::{ClarityEnhancementPolicy, ColorDepth, QualityPreset, StillLosslessGateInput};
use tokio::sync::watch;
use tracing::{debug, error, warn};

pub(crate) use crate::pipeline::still_keepalive::{
    EncoderPipelineShape, pin_reconfigure_to_captured_dimensions, sleep_for_frame_pacing,
    target_frame_interval, track_captured_dimensions,
};

/// `HostMediaRunner` 构造部件包：避免多参数构造函数触发 clippy 参数上限，
/// 同时把通道、原子状态与线程句柄的归属一次性封口为可审计结构体。
pub(crate) struct HostRunnerParts {
    pub(crate) cmd_tx: Sender<HostPipelineCommand>,
    pub(crate) encoded_rx: Receiver<EncodedFrame>,
    pub(crate) cursor_rx: Receiver<CursorInfo>,
    pub(crate) stop_flag: Arc<AtomicBool>,
    pub(crate) pending_idr: Arc<AtomicBool>,
    pub(crate) counters: Arc<SharedHostCounters>,
    pub(crate) capture_backend_label: Arc<Mutex<Option<&'static str>>>,
    pub(crate) fatal_exit_rx: HostFatalExitReceiver,
    pub(crate) join_handle: JoinHandle<()>,
}

/// 被控端媒体线程不可恢复退出时发送的可读原因接收端；正常关闭与热重建时线程直接退出而不写入原因。
pub type HostFatalExitReceiver = watch::Receiver<Option<String>>;
pub use crate::pipeline::{HostMediaConfig, HostPipelineCommand, still_keepalive::HostMediaStats};
use crate::{
    frame_pool::FrameBufferPool,
    input::CursorStateTracker,
    pipeline::{
        HighResTimerGuard, elevate_current_thread_priority, join_with_deadline,
        still_keepalive::{
            DirtyRatioWindow, PacketDispatchInput, PacketDispatchOutcome, SharedHostCounters,
            StillPacingTracker, UnchangedEncodeAction, compute_dirty_area_ratio,
            dispatch_encoded_packet, synthesize_initial_bgra_snapshot,
        },
        still_lossless::StillLosslessPatchScheduler,
    },
};

/// 被控端独立 OS 线程媒体管线运行器。
pub struct HostMediaRunner {
    cmd_tx: Sender<HostPipelineCommand>,
    encoded_rx: Receiver<EncodedFrame>,
    cursor_rx: Receiver<CursorInfo>,
    stop_flag: Arc<AtomicBool>,
    /// 无锁合并的待发 IDR 标志：命令通道满或被阻塞时仍保证 100% 送达下一轮采集/编码迭代。
    pending_idr: Arc<AtomicBool>,
    counters: Arc<SharedHostCounters>,
    /// 采集线程与 `HostMediaRunner` 共享的后端标签槽，运行期 DXGI 降级 GDI 后必须同步更新。
    capture_backend_label: Arc<Mutex<Option<&'static str>>>,
    /// 不可恢复采集错误原因接收端，供宿主会话层立即向主控端发送 `SessionClosing`。
    fatal_exit_rx: HostFatalExitReceiver,
    join_handle: Option<JoinHandle<()>>,
}

impl HostMediaRunner {
    /// 启动专用高优先级采集+编码 OS 线程，可选传入共享 `FrameBufferPool` 回收采集帧缓冲。
    pub fn spawn(
        capturer: Box<dyn ScreenCapturer>,
        encoder: Box<dyn VideoEncoder>,
        config: HostMediaConfig,
        recycle_pool: Option<FrameBufferPool>,
    ) -> Result<Self, AppError> {
        Self::spawn_with_capturer_builder(move || Ok(capturer), encoder, config, recycle_pool)
    }

    /// 启动专用高优先级采集+编码 OS 线程，并在该专用线程内亲自执行 `capturer_builder` 创建采集器：
    /// 确保 Windows 非 VRAM 回退路径的 DXGI 初始化与抓取同样落于同一零窗口干净 OS 线程，
    /// 使 `SetThreadDesktop` 桌面自跟随全路径一致生效。
    pub fn spawn_with_capturer_builder<F>(
        capturer_builder: F,
        encoder: Box<dyn VideoEncoder>,
        config: HostMediaConfig,
        recycle_pool: Option<FrameBufferPool>,
    ) -> Result<Self, AppError>
    where
        F: FnOnce() -> Result<Box<dyn ScreenCapturer>, AppError> + Send + 'static,
    {
        let (cmd_tx, cmd_rx) = bounded::<HostPipelineCommand>(32);
        let (encoded_tx, encoded_rx) = bounded::<EncodedFrame>(config.encoded_queue_depth.max(1));
        let (cursor_tx, cursor_rx) = bounded::<CursorInfo>(config.cursor_queue_depth.max(1));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let pending_idr = Arc::new(AtomicBool::new(false));
        let counters = Arc::new(SharedHostCounters::new(config.initial_frame_seq));
        counters.set_target_fps(config.target_fps);
        let capture_backend_label = Arc::new(Mutex::new(None));
        let capture_backend_label_for_thread = Arc::clone(&capture_backend_label);
        let (fatal_exit_tx, fatal_exit_rx) = watch::channel(None::<String>);
        let fatal_exit_for_thread = fatal_exit_tx.clone();
        let (ready_tx, ready_rx) =
            std::sync::mpsc::sync_channel::<Result<Option<&'static str>, AppError>>(1);
        let stop_for_thread = Arc::clone(&stop_flag);
        let pending_idr_for_thread = Arc::clone(&pending_idr);
        let counters_for_thread = Arc::clone(&counters);

        let join_handle = thread::Builder::new()
            .name("nndesk-host-media".to_owned())
            .spawn(move || {
                #[cfg(windows)]
                let _com_scope = crate::codec::win_mf_common::MediaThreadComScope;
                let encoder = encoder;
                let _timer_guard = HighResTimerGuard::acquire();
                elevate_current_thread_priority();
                let capturer = match capturer_builder() {
                    Ok(cap) => {
                        let backend_label = cap.backend_label();
                        *capture_backend_label_for_thread
                            .lock()
                            .unwrap_or_else(|p| p.into_inner()) = backend_label;
                        let _ = ready_tx.send(Ok(backend_label));
                        cap
                    }
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };
                let ctx = HostLoopContext {
                    capturer,
                    encoder,
                    config,
                    recycle_pool,
                    cmd_rx,
                    encoded_tx,
                    cursor_tx,
                    stop_flag: stop_for_thread,
                    pending_idr: pending_idr_for_thread,
                    counters: counters_for_thread,
                    // 仅 Windows 运行期 DXGI→GDI 降级需要回写共享标签；非 Windows 初始标签仍由启动分支写入。
                    #[cfg(windows)]
                    capture_backend_label: capture_backend_label_for_thread,
                    fatal_exit: fatal_exit_for_thread,
                };
                run_host_loop(ctx);
            })
            .map_err(|err| AppError::Media(format!("启动被控端媒体线程失败：{err}")))?;

        match ready_rx.recv() {
            Ok(Ok(_)) => Ok(Self::from_parts(HostRunnerParts {
                cmd_tx,
                encoded_rx,
                cursor_rx,
                stop_flag,
                pending_idr,
                counters,
                capture_backend_label,
                fatal_exit_rx,
                join_handle,
            })),
            Ok(Err(err)) => {
                let _ = join_handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = join_handle.join();
                Err(AppError::Media(
                    "被控端媒体采集线程在初始化完成前意外退出".to_owned(),
                ))
            }
        }
    }

    pub(crate) fn from_parts(parts: HostRunnerParts) -> Self {
        Self {
            cmd_tx: parts.cmd_tx,
            encoded_rx: parts.encoded_rx,
            cursor_rx: parts.cursor_rx,
            stop_flag: parts.stop_flag,
            pending_idr: parts.pending_idr,
            counters: parts.counters,
            capture_backend_label: parts.capture_backend_label,
            fatal_exit_rx: parts.fatal_exit_rx,
            join_handle: Some(parts.join_handle),
        }
    }

    /// 返回采集线程当前实际生效的屏幕采集后端短标签（如 `"DXGI"` / `"GDI"`），
    /// 运行期透明降级重建 GDI 后仍能诚实反映新后端。
    pub fn capture_backend_label(&self) -> Option<&'static str> {
        *self
            .capture_backend_label
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// 返回媒体线程因不可恢复采集错误退出时写入可读原因的通知接收端；
    /// 宿主会话层据此向主控端发送 `SessionClosing` 并回收传输，避免静默等待。
    pub fn fatal_exit_receiver(&self) -> HostFatalExitReceiver {
        self.fatal_exit_rx.clone()
    }

    /// 返回零阻塞读取编码帧的 `crossbeam-channel` 接收端。
    pub fn encoded_receiver(&self) -> &Receiver<EncodedFrame> {
        &self.encoded_rx
    }

    /// 返回去重后的光标增量事件接收端。
    pub fn cursor_receiver(&self) -> &Receiver<CursorInfo> {
        &self.cursor_rx
    }

    /// 非阻塞请求下一帧立即输出带内联参数集的 IDR 关键帧。
    ///
    /// 根因约束：不依赖可能已满的 `cmd_tx` 送达指令，先以 `AtomicBool` 合并置位待发 IDR，
    /// 再由采集/编码循环每轮 `swap(false, AcqRel)` 消费并强制关键帧；命令通道仅作唤醒提示。
    pub fn request_idr(&self) {
        self.pending_idr.store(true, Ordering::Release);
        let _ = self.cmd_tx.try_send(HostPipelineCommand::RequestIdr);
    }

    /// 非阻塞热重配编码器码率、帧率或分辨率。
    pub fn reconfigure(&self, cfg: EncoderConfig) -> Result<(), AppError> {
        self.cmd_tx
            .try_send(HostPipelineCommand::Reconfigure(cfg))
            .map_err(|err| AppError::Media(format!("下发编码器重配指令失败：{err}")))
    }

    /// 非阻塞切换目标采集显示器，并自动触发下一帧 IDR 同步。
    pub fn switch_display(&self, display_id: u16) -> Result<(), AppError> {
        self.cmd_tx
            .try_send(HostPipelineCommand::SwitchDisplay(display_id))
            .map_err(|err| AppError::Media(format!("下发切屏指令失败：{err}")))
    }

    /// 返回当前管线最近真实采集帧的 `(display_id, width, height)`，供宿主机检测显示分辨率静默漂移。
    pub fn captured_display_dimensions(&self) -> Option<(u16, u32, u32)> {
        self.counters.captured_dimensions()
    }

    /// 返回当前管线统计快照。
    pub fn stats(&self) -> HostMediaStats {
        self.counters.snapshot()
    }

    /// 返回当前管线是否处于画面静止收敛后的 1~2fps 保活脉冲阶段。
    pub fn is_in_keepalive(&self) -> bool {
        self.counters.in_keepalive.load(Ordering::Acquire)
    }

    /// 返回当前采集是否连续处于 `AccessLost` 延迟恢复等待（如锁屏/安全桌面/显示器休眠），
    /// 供被控端 ABR 循环在过渡态暂停码率采样。
    pub fn is_in_deferred_recovery(&self) -> bool {
        self.counters
            .consecutive_access_lost_polls
            .load(Ordering::Acquire)
            > 0
    }

    /// 返回下一次待分配的单调递增帧序号，供运行器热重建时无断层续接帧序号。
    pub fn next_frame_seq(&self) -> u64 {
        self.counters.next_frame_seq.load(Ordering::Acquire).max(1)
    }

    /// 返回当前媒体管线实时生效的目标帧率（供 `FrameAck` 背压评估匹配真实高刷/办公阈值）。
    pub fn target_fps(&self) -> u32 {
        self.counters.target_fps()
    }

    /// 在给定 `ShutdownDeadline` 内优雅停止采集与编码线程并回收全部硬件资源。
    pub fn shutdown(&mut self, deadline: ShutdownDeadline) -> Result<(), AppError> {
        self.stop_runner(deadline)
    }

    fn stop_runner(&mut self, deadline: ShutdownDeadline) -> Result<(), AppError> {
        self.stop_flag.store(true, Ordering::Release);
        let _ = self.cmd_tx.try_send(HostPipelineCommand::Stop);
        join_with_deadline(&mut self.join_handle, deadline, "nndesk-host-media")
    }
}

impl Drop for HostMediaRunner {
    fn drop(&mut self) {
        let _ = self.stop_runner(ShutdownDeadline::from_timeout(Duration::from_secs(2)));
    }
}

pub(crate) struct HostLoopContext {
    pub(crate) capturer: Box<dyn ScreenCapturer>,
    pub(crate) encoder: Box<dyn VideoEncoder>,
    pub(crate) config: HostMediaConfig,
    pub(crate) recycle_pool: Option<FrameBufferPool>,
    pub(crate) cmd_rx: Receiver<HostPipelineCommand>,
    pub(crate) encoded_tx: Sender<EncodedFrame>,
    pub(crate) cursor_tx: Sender<CursorInfo>,
    pub(crate) stop_flag: Arc<AtomicBool>,
    pub(crate) pending_idr: Arc<AtomicBool>,
    pub(crate) counters: Arc<SharedHostCounters>,
    /// 运行期 DXGI→GDI 降级时需同步更新共享后端标签，因此只在 Windows 主循环中持有。
    #[cfg(windows)]
    pub(crate) capture_backend_label: Arc<Mutex<Option<&'static str>>>,
    pub(crate) fatal_exit: watch::Sender<Option<String>>,
}

/// 判定 Windows 采集错误是否属于可透明降级为 GDI 的确定性 DXGI/D3D11 失败；
/// 瞬态锁屏/安全桌面访问错误与不存在显示器绝不放行降级，避免掩盖权限与配置根因。
#[cfg(windows)]
pub(crate) fn is_degradable_dxgi_capture_failure(err: &AppError) -> bool {
    let lower = err.to_string().to_ascii_lowercase();
    let is_dxgi_failure = crate::capture::is_dxgi_capture_unsupported_error(err)
        || lower.contains("dxgi")
        || lower.contains("d3d11")
        || lower.contains("duplicateoutput");
    is_dxgi_failure && crate::capture::should_fallback_windows_dxgi_to_gdi(err)
}

struct HostLoopState {
    capturer: Box<dyn ScreenCapturer>,
    encoder: Box<dyn VideoEncoder>,
    recycle_pool: Option<FrameBufferPool>,
    encoded_tx: Sender<EncodedFrame>,
    counters: Arc<SharedHostCounters>,
    /// 仅 Windows 运行期 GDI 降级需要写入共享后端标签，避免非 Windows 死字段。
    #[cfg(windows)]
    capture_backend_label: Arc<Mutex<Option<&'static str>>>,
    active_display_id: u16,
    frame_seq: u64,
    encoded_scratch: Vec<u8>,
    cursor_tracker: CursorStateTracker,
    frame_interval: Duration,
    captured_dimensions: Option<(u32, u32)>,
    last_pipeline_shape: Option<EncoderPipelineShape>,
    still_frame: Option<CapturedFrame>,
    still_pacing: StillPacingTracker,
    still_lossless: StillLosslessPatchScheduler,
    clarity_policy: ClarityEnhancementPolicy,
    peer_supports_still_lossless: bool,
    quality_preset: QualityPreset,
    is_relay_path: bool,
    still_lossless_budget_bytes: usize,
    target_fps: u16,
    pending_idr_reencode: bool,
    idr_reencode_non_keyframe_attempts: u8,
    inflight_gate: nndesk_uu_engine::media_guard::InflightFrameGate,
    chroma_arbiter: nndesk_uu_engine::chroma_adaptive::AdaptiveChromaArbiter,
    started_at: Instant,
    last_chroma_eval_sec: u64,
    dirty_window: DirtyRatioWindow,
    last_encode_ms: f32,
    encoder_cfg: Option<EncoderConfig>,
    uu_engine: nndesk_domain::UuEngineConfig,
    allow_444: bool,
    last_rate_guard_tick_at: Option<Instant>,
    last_encoded_bytes: usize,
    rate_guard: nndesk_uu_engine::media_guard::BitrateRunawayGuard,
}

impl HostLoopState {
    /// 统一武装下一帧关键帧编码：请求编码器输出 IDR 并置位静帧缓存回补标志，
    /// 供启动首帧、控制指令、尺寸变化与采集恢复复用，避免各分支遗漏重置重试计数。
    fn arm_idr_reencode(&mut self) {
        self.encoder.request_keyframe();
        self.pending_idr_reencode = true;
        self.idr_reencode_non_keyframe_attempts = 0;
    }

    fn clear_still_frame(&mut self) {
        if let Some(prev) = self.still_frame.take()
            && let Some(pool) = &self.recycle_pool
        {
            pool.recycle(prev.data);
        }
        self.still_pacing.on_reset();
        self.counters.in_keepalive.store(false, Ordering::Release);
    }

    fn encode_and_dispatch(&mut self, frame: &CapturedFrame, is_keepalive: bool) -> bool {
        let now = Instant::now();
        let elapsed_ms = self
            .last_rate_guard_tick_at
            .map(|prev| now.saturating_duration_since(prev).as_millis() as u64)
            .unwrap_or(0);
        self.last_rate_guard_tick_at = Some(now);
        // 每帧已编码字节只从令牌桶扣除一次，避免被限流跳过时下一拍重复扣同一帧字节导致永久饥饿。
        let pending_charge_bytes = std::mem::take(&mut self.last_encoded_bytes);
        if !self
            .rate_guard
            .admit_frame_before_encode(elapsed_ms, pending_charge_bytes)
        {
            return false;
        }
        if !self.inflight_gate.try_acquire_slot() {
            return false;
        }
        let enc_started = Instant::now();
        let res = self.encoder.encode(frame, &mut self.encoded_scratch);
        self.last_encoded_bytes = self.encoded_scratch.len();
        self.last_encode_ms = enc_started.elapsed().as_secs_f32() * 1000.0;
        self.inflight_gate.release_slot();
        match res {
            Ok(meta) if !self.encoded_scratch.is_empty() => {
                let outcome = dispatch_encoded_packet(
                    &mut self.frame_seq,
                    &mut self.pending_idr_reencode,
                    &mut self.idr_reencode_non_keyframe_attempts,
                    PacketDispatchInput {
                        codec: self.encoder.kind(),
                        display_id: frame.display_id,
                        capture_timestamp_us: frame.capture_timestamp_us,
                        meta,
                        is_keepalive,
                        payload: self.encoded_scratch.clone(),
                        encoded_tx: &self.encoded_tx,
                        counters: &self.counters,
                    },
                );
                match outcome {
                    PacketDispatchOutcome::Sent => false,
                    PacketDispatchOutcome::ChannelFullNeedsIdr => {
                        self.encoder.request_keyframe();
                        false
                    }
                    PacketDispatchOutcome::Disconnected => {
                        debug!("被控端编码输出通道已关闭，主动结束媒体线程");
                        true
                    }
                }
            }
            Ok(_) => false,
            Err(err) => {
                warn!("被控端单帧编码失败：{err}");
                self.encoder.request_keyframe();
                self.pending_idr_reencode = true;
                self.idr_reencode_non_keyframe_attempts = 0;
                false
            }
        }
    }

    fn handle_unchanged_tick(&mut self) -> bool {
        let action = self.still_pacing.poll_unchanged_action(
            self.pending_idr_reencode,
            self.still_frame.is_some(),
            Instant::now(),
        );
        let disconnected = match action {
            UnchangedEncodeAction::IdleNoop => false,
            UnchangedEncodeAction::BootstrapInitialSnapshotIdr => {
                let (fw, fh) = self
                    .last_pipeline_shape
                    .map_or((1280, 720), |s| (s.width, s.height));
                let mut snapshot = synthesize_initial_bgra_snapshot(
                    self.capturer.as_ref(),
                    self.active_display_id,
                    fw,
                    fh,
                    self.recycle_pool.as_ref(),
                );
                snapshot.capture_timestamp_us = self
                    .still_pacing
                    .next_monotonic_timestamp_us(snapshot.capture_timestamp_us);
                let _ = track_captured_dimensions(
                    &mut self.captured_dimensions,
                    &mut self.last_pipeline_shape,
                    snapshot.width,
                    snapshot.height,
                );
                self.encoder.request_keyframe();
                let disc = self.encode_and_dispatch(&snapshot, false);
                self.still_pacing
                    .complete_idr_dispatch(true, Instant::now());
                if !disc {
                    self.still_frame = Some(snapshot);
                } else if let Some(pool) = &self.recycle_pool {
                    pool.recycle(snapshot.data);
                }
                disc
            }
            UnchangedEncodeAction::ImmediateIdrFromCache => self.reencode_cached_frame(true, false),
            UnchangedEncodeAction::RefinementPFrame => self.reencode_cached_frame(false, false),
            UnchangedEncodeAction::KeepalivePFrame => self.reencode_cached_frame(false, true),
        };
        self.counters
            .in_keepalive
            .store(self.still_pacing.is_in_keepalive(), Ordering::Release);
        disconnected
    }

    /// 在静止驻留达标且满足四重清晰度护栏时，基于缓存 CPU BGRA8 静帧派发一次 QOI 静帧无损补丁。
    fn maybe_emit_still_lossless_patch(&mut self, congested: bool) -> bool {
        if self.pending_idr_reencode {
            return false;
        }
        let Some(cached) = self.still_frame.as_ref() else {
            return false;
        };
        if cached.pixel_format != PixelFormat::Bgra8 {
            return false;
        }
        let target_fps = self
            .encoder_cfg
            .as_ref()
            .map_or(self.target_fps, |cfg| cfg.target_fps);
        let is_hdr10 = self
            .encoder_cfg
            .as_ref()
            .is_some_and(|cfg| cfg.color_depth != ColorDepth::Bit8);
        let gate_input = StillLosslessGateInput {
            target_fps,
            preset: self.quality_preset,
            is_hdr10,
            is_relay: self.is_relay_path,
            is_congested: congested,
            peer_supports_still_lossless: self.peer_supports_still_lossless,
        };
        let Some(mut patch_pkt) =
            self.still_lossless
                .maybe_build_patch_frame(super::still_lossless::StillLosslessPatchRequest {
                    now: Instant::now(),
                    policy: self.clarity_policy,
                    gate_input,
                    cached_bgra: &cached.data,
                    full_w: cached.width,
                    full_h: cached.height,
                    stride: cached.stride,
                    frame_seq: self.frame_seq,
                    capture_ts_us: cached.capture_timestamp_us,
                    display_id: cached.display_id,
                    codec: self.encoder.kind(),
                    budget_bytes: self.still_lossless_budget_bytes,
                })
        else {
            return false;
        };
        patch_pkt.header.capture_timestamp_us = self.still_pacing.fresh_reencode_timestamp_us();
        self.frame_seq = self.frame_seq.saturating_add(1);
        self.counters
            .next_frame_seq
            .store(self.frame_seq, Ordering::Release);
        match self.encoded_tx.try_send(patch_pkt) {
            Ok(()) => false,
            Err(TrySendError::Full(_)) => {
                self.counters
                    .dropped_encoded_packets
                    .fetch_add(1, Ordering::Relaxed);
                false
            }
            Err(TrySendError::Disconnected(_)) => {
                debug!("被控端编码输出通道已关闭，主动结束媒体线程");
                true
            }
        }
    }

    fn reencode_cached_frame(&mut self, force_idr: bool, is_keepalive: bool) -> bool {
        let Some(mut cached) = self.still_frame.take() else {
            return false;
        };
        cached.capture_timestamp_us = self.still_pacing.fresh_reencode_timestamp_us();
        let is_refinement = !force_idr && !is_keepalive;
        self.encoder.set_still_refinement_hint(is_refinement);
        if force_idr {
            self.encoder.request_keyframe();
        }
        let disc = self.encode_and_dispatch(&cached, is_keepalive);
        let bytes = self.encoded_scratch.len();
        let now = Instant::now();
        if force_idr {
            self.still_pacing.complete_idr_dispatch(false, now);
        } else if is_keepalive {
            self.still_pacing.complete_keepalive(now);
        } else {
            self.still_pacing.complete_refinement(bytes, now);
        }
        if !disc {
            self.still_frame = Some(cached);
        } else if let Some(pool) = &self.recycle_pool {
            pool.recycle(cached.data);
        }
        disc
    }

    /// 按一秒粒度评估 U11 色度自适应，并在真实编码器配置上执行 4:4:4/4:2:0 热切换。
    /// 当当前配置处于 10-bit HDR（与 AYUV 4:4:4 硬件互斥）或高刷游戏模式（>60fps）时自动暂停升 4:4:4。
    fn maybe_evaluate_chroma(&mut self, current_fps: f32, congested: bool) {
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
        let mut next_cfg = prev_cfg.clone();
        next_cfg.chroma = new_chroma;
        let next_shape = EncoderPipelineShape::from_config(&next_cfg);
        let shape_changed = self
            .last_pipeline_shape
            .is_some_and(|prev| prev != next_shape);
        match self.encoder.reconfigure(&next_cfg) {
            Ok(()) => {
                self.encoder_cfg = Some(next_cfg);
                self.last_pipeline_shape = Some(next_shape);
                if shape_changed {
                    self.arm_idr_reencode();
                }
            }
            Err(err) => {
                self.chroma_arbiter.rollback_to(prev_chroma);
                warn!(
                    prev_chroma = ?prev_chroma,
                    attempted_chroma = ?new_chroma,
                    "UU 色度自适应热重配编码器失败，已回滚色度与仲裁器状态：{err}"
                );
            }
        }
    }

    /// 采集运行期遇到不可恢复的 DXGI/D3D11 失败时，在 Windows 上透明重建 GDI 采集器并保留当前编码线程；
    /// 非 DXGI 致命错误、已降级 GDI 后再次失败或 GDI 重建失败返回 `false` 交由循环终止并报清晰错误。
    #[cfg(windows)]
    fn recover_capture_failure_to_gdi(&mut self, err: &AppError) -> bool {
        if self.capturer.backend_label() == Some("GDI") {
            return false;
        }
        if !is_degradable_dxgi_capture_failure(err) {
            return false;
        }
        let pool = self.recycle_pool.clone().unwrap_or_else(|| {
            FrameBufferPool::new(4, crate::frame_pool::DEFAULT_FRAME_POOL_MAX_BYTES)
        });
        match crate::capture::win_gdi::WinGdiScreenCapturer::new(Some(self.active_display_id), pool)
        {
            Ok(capturer) => {
                self.capturer = Box::new(capturer);
                *self
                    .capture_backend_label
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = Some("GDI");
                self.captured_dimensions = None;
                self.counters.clear_captured_dimensions();
                self.clear_still_frame();
                self.still_lossless.reset();
                self.cursor_tracker.reset();
                self.arm_idr_reencode();
                warn!(
                    display_id = self.active_display_id,
                    error = %err,
                    "被控端 DXGI 采集发生不可恢复错误，运行期已透明重建为 Windows GDI 采集器"
                );
                true
            }
            Err(gdi_err) => {
                warn!(error = %gdi_err, "运行期重建 Windows GDI 采集器失败");
                false
            }
        }
    }

    #[cfg(not(windows))]
    fn recover_capture_failure_to_gdi(&mut self, _err: &AppError) -> bool {
        false
    }
    fn drain_commands(&mut self, cmd_rx: &Receiver<HostPipelineCommand>) -> bool {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                HostPipelineCommand::RequestIdr => {
                    self.arm_idr_reencode();
                }
                HostPipelineCommand::Reconfigure(mut cfg) => {
                    pin_reconfigure_to_captured_dimensions(&mut cfg, self.captured_dimensions);
                    self.target_fps = cfg.target_fps;
                    self.counters.set_target_fps(cfg.target_fps);
                    self.frame_interval = target_frame_interval(cfg.target_fps);
                    self.rate_guard.set_target_kbps(cfg.bitrate_kbps);
                    self.encoder_cfg = Some(cfg.clone());
                    let next_shape = EncoderPipelineShape::from_config(&cfg);
                    let shape_changed = self
                        .last_pipeline_shape
                        .is_some_and(|prev| prev != next_shape);
                    self.last_pipeline_shape = Some(next_shape);
                    if let Err(err) = self.encoder.reconfigure(&cfg) {
                        warn!("热重配编码器失败：{err}");
                    }
                    if shape_changed {
                        self.arm_idr_reencode();
                    }
                }
                HostPipelineCommand::SwitchDisplay(display_id) => {
                    if let Err(err) = self.capturer.select_display(display_id) {
                        warn!("切换采集显示器 #{display_id} 失败：{err}");
                    } else {
                        self.active_display_id = display_id;
                        self.captured_dimensions = None;
                        self.counters.clear_captured_dimensions();
                        self.clear_still_frame();
                        self.still_lossless.reset();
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

pub(crate) fn run_host_loop(ctx: HostLoopContext) {
    let uu_media_guard = ctx.config.uu_engine.effective_media_enterprise_guard();
    let initial_encoder_cfg = ctx.config.initial_encoder_config.clone();
    let allow_444 = ctx.encoder.supports_yuv444()
        && (ctx.config.peer_supports_444
            || initial_encoder_cfg
                .as_ref()
                .is_some_and(|cfg| cfg.chroma == nndesk_domain::ChromaSubsampling::Yuv444));
    let initial_chroma = initial_encoder_cfg
        .as_ref()
        .map(|cfg| cfg.chroma)
        .unwrap_or(nndesk_domain::ChromaSubsampling::Yuv420);
    let initial_bitrate_kbps = initial_encoder_cfg
        .as_ref()
        .map(|cfg| cfg.bitrate_kbps)
        .unwrap_or(8_000);
    let uu_engine = ctx.config.uu_engine.clone();
    let mut encoder = ctx.encoder;
    if ctx.config.full_range_color {
        encoder.set_full_range_color(true);
    }
    if ctx.config.office_quality_priority {
        encoder.set_office_quality_priority(true);
    }
    let mut state = HostLoopState {
        capturer: ctx.capturer,
        encoder,
        recycle_pool: ctx.recycle_pool,
        encoded_tx: ctx.encoded_tx,
        counters: ctx.counters,
        #[cfg(windows)]
        capture_backend_label: ctx.capture_backend_label,
        active_display_id: ctx.config.initial_display_id,
        frame_seq: ctx.config.initial_frame_seq.max(1),
        encoded_scratch: Vec::with_capacity(256 * 1024),
        cursor_tracker: CursorStateTracker::new(),
        frame_interval: target_frame_interval(ctx.config.target_fps),
        captured_dimensions: None,
        last_pipeline_shape: None,
        still_frame: None,
        still_pacing: StillPacingTracker::new(ctx.config.keepalive_interval, Instant::now()),
        still_lossless: StillLosslessPatchScheduler::new(ctx.config.still_lossless_settle_duration),
        clarity_policy: ctx.config.clarity_policy,
        peer_supports_still_lossless: ctx.config.peer_supports_still_lossless,
        quality_preset: ctx.config.quality_preset,
        is_relay_path: ctx.config.is_relay_path,
        still_lossless_budget_bytes: ctx.config.still_lossless_budget_bytes,
        target_fps: ctx.config.target_fps,
        pending_idr_reencode: false,
        idr_reencode_non_keyframe_attempts: 0,
        inflight_gate: nndesk_uu_engine::media_guard::InflightFrameGate::new(uu_media_guard),
        chroma_arbiter: nndesk_uu_engine::chroma_adaptive::AdaptiveChromaArbiter::new(
            uu_media_guard,
            initial_chroma,
            6,
        ),
        started_at: Instant::now(),
        last_chroma_eval_sec: 0,
        dirty_window: DirtyRatioWindow::default(),
        last_encode_ms: 0.0,
        encoder_cfg: initial_encoder_cfg,
        uu_engine,
        allow_444,
        last_rate_guard_tick_at: None,
        last_encoded_bytes: 0,
        rate_guard: nndesk_uu_engine::media_guard::BitrateRunawayGuard::new(
            uu_media_guard,
            initial_bitrate_kbps,
        ),
    };
    // 新会话首帧必须为 IDR，即使外部启动补发请求在调度前丢失或首帧恰逢静止。
    state.arm_idr_reencode();

    while !ctx.stop_flag.load(Ordering::Acquire) {
        if state.drain_commands(&ctx.cmd_rx) {
            break;
        }
        if ctx.pending_idr.swap(false, Ordering::AcqRel) {
            state.arm_idr_reencode();
        }
        let tick_start = Instant::now();
        match state.capturer.capture_next(ctx.config.capture_timeout_ms) {
            Ok(CaptureOutcome::Unchanged) => {
                state
                    .counters
                    .unchanged_polls
                    .fetch_add(1, Ordering::Relaxed);
                state.counters.record_capture_healthy();
                if let Some(cursor) = state.capturer.take_pending_cursor()
                    && let Some(delta) = state.cursor_tracker.filter_delta(cursor)
                {
                    let _ = ctx.cursor_tx.try_send(delta);
                }
                if state.handle_unchanged_tick() {
                    break;
                }
                let congested = ctx
                    .config
                    .backpressure_hook
                    .as_ref()
                    .is_some_and(|h| h.is_backpressured());
                if state.maybe_emit_still_lossless_patch(congested) {
                    break;
                }
                state.maybe_evaluate_chroma(ctx.config.target_fps as f32, congested);
            }
            Ok(CaptureOutcome::AccessLost) => {
                state.counters.record_capture_access_lost();
                state.captured_dimensions = None;
                state.counters.clear_captured_dimensions();
                state.clear_still_frame();
                state.still_lossless.reset();
                state.arm_idr_reencode();
                thread::sleep(Duration::from_millis(20));
            }
            Ok(CaptureOutcome::Frame(mut frame)) => {
                state.counters.record_capture_healthy();
                state
                    .counters
                    .set_captured_dimensions(frame.display_id, frame.width, frame.height);
                if track_captured_dimensions(
                    &mut state.captured_dimensions,
                    &mut state.last_pipeline_shape,
                    frame.width,
                    frame.height,
                ) {
                    state.clear_still_frame();
                    state.still_lossless.reset();
                    state.arm_idr_reencode();
                }
                frame.capture_timestamp_us = state
                    .still_pacing
                    .next_monotonic_timestamp_us(frame.capture_timestamp_us);
                if let Some(cursor) = frame.cursor.clone()
                    && let Some(delta) = state.cursor_tracker.filter_delta(cursor)
                {
                    let _ = ctx.cursor_tx.try_send(delta);
                }
                // 先清除静态保活标志与静帧低 QP 细化提示，再派发运动帧，确保动态帧恢复常规码控。
                state.encoder.set_still_refinement_hint(false);
                state.counters.in_keepalive.store(false, Ordering::Release);
                let dirty_ratio = compute_dirty_area_ratio(
                    &frame.dirty_rects,
                    frame.width,
                    frame.height,
                    0.35,
                );
                state.dirty_window.record_motion(dirty_ratio);
                let disconnected = state.encode_and_dispatch(&frame, false);
                let congested = ctx
                    .config
                    .backpressure_hook
                    .as_ref()
                    .is_some_and(|h| h.is_backpressured());
                state.maybe_evaluate_chroma(ctx.config.target_fps as f32, congested);
                state.clear_still_frame();
                if disconnected {
                    if let Some(pool) = &state.recycle_pool {
                        pool.recycle(frame.data);
                    }
                    break;
                }
                let motion_now = Instant::now();
                state.still_pacing.on_motion_frame(motion_now);
                state.still_lossless.record_motion_dirty_rects(
                    &frame.dirty_rects,
                    frame.width,
                    frame.height,
                    motion_now,
                );
                state.counters.in_keepalive.store(false, Ordering::Release);
                state.still_frame = Some(frame);
                sleep_for_frame_pacing(
                    tick_start,
                    state.frame_interval,
                    &ctx.stop_flag,
                    &ctx.cmd_rx,
                );
            }
            Err(err) => {
                if state.recover_capture_failure_to_gdi(&err) {
                    continue;
                }
                error!(error = %err, "被控端屏幕采集发生不可恢复错误，终止媒体线程");
                let _ = ctx.fatal_exit.send(Some(
                    "被控端屏幕采集发生不可恢复错误，无法继续共享画面，请重新连接；若问题持续，请检查显卡驱动或系统显示状态"
                        .to_owned(),
                ));
                break;
            }
        }
    }
    state.clear_still_frame();
}
