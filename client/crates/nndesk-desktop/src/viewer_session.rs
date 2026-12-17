//! 主控端实时会话运行时（`LiveViewerSession`）：驱动 `ViewerSessionOrchestrator` 建链与重连、
//! 托管单连接多屏独立解码线程与四平面任务、维护 WebRTC AEC3 参考流及乐观画质防覆盖快照。
//!
//! @author kongweiguang

#[path = "viewer_session_accessors.rs"]
mod accessors;
#[path = "viewer_session_frames.rs"]
mod frames;
#[path = "viewer_session_lifecycle.rs"]
mod lifecycle;
#[path = "viewer_session_mic.rs"]
mod mic;
#[path = "viewer_session_pipelines.rs"]
mod pipelines;

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use nndesk_application::{
    AppError, AuthMethod, CursorShapeUpdate, DisplayModeDescriptor, FileTransferService,
    InstalledAppDescriptor, StreamNegotiation, ViewerConnectRequest, ViewerSessionOrchestrator,
    ports::{
        media::{DecodedFrame, VirtualDisplaySpec},
        system::ClipboardPort,
        transport::{PeerAddress, PeerTransport, TransportEndpoint},
    },
};
use nndesk_domain::{
    DeviceId, DeviceOs, EndpointIdentity, QuickLaunchApp, SessionGeneration, SessionId,
    SharpnessMode, StreamProfile,
};
use nndesk_infrastructure::{SystemClipboardPort, VirtualFileDragHandle};
use nndesk_media::{AtomicLatestFrameSlot, audio::AudioRenderReferenceTap};
use nndesk_protocol::OfferedRemoteFile;
use nndesk_transport::{DiagProbeRouter, IrohPeerTransport};
use nndesk_ui::{MacKeyMapping, SystemControlAck};
use tokio::{
    sync::{Mutex as AsyncMutex, Notify, oneshot},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
pub(crate) use lifecycle::should_release_expected_display_after_switch_failure;

use crate::{viewer_force_relay::HomeRelayProvider, viewer_pumps::ViewerAudioCommand};

/// 单会话待消费 `SystemControlAck` 队列上限。
pub(crate) const MAX_PENDING_CONTROL_ACKS: usize = 64;
/// 用户乐观更新 `StreamProfile` 后等待远端权威 `NegotiateStream` 回包的保护窗口（防止 240ms 快照轮询闪回旧值）。
const OPTIMISTIC_PROFILE_GUARD_WINDOW: Duration = Duration::from_millis(1500);

/// 会话窗口空闲轮询快照间隔（毫秒）。
pub const SNAPSHOT_POLL_INTERVAL_MS: u64 = 240;

/// 判定本轮是否必须先同步会话快照：
/// 强制刷新、240ms 轮询到期或任何最新解码帧到达都必须同步，
/// 确保新代次 `Streaming` 快照先于首帧应用，避免刚推入的新鲜帧被快照 `clear()` 擦除。
pub const fn should_sync_snapshot_before_frame(
    force_refresh: bool,
    has_latest_frame: bool,
    elapsed_since_last_snapshot_ms: u64,
) -> bool {
    force_refresh || has_latest_frame || elapsed_since_last_snapshot_ms >= SNAPSHOT_POLL_INTERVAL_MS
}

/// 主控端远端静音状态追踪器：在远端拒绝或发送失败时精确回滚至上次权威确认态。
#[derive(Debug, Default)]
pub(crate) struct HostMuteTracker {
    pub(crate) confirmed: bool,
    pub(crate) pending: VecDeque<bool>,
}

/// 读取当前生效跨平台 macOS 修饰键映射的回调类型。
pub type MacKeyMappingReader = Arc<dyn Fn() -> MacKeyMapping + Send + Sync>;

/// 会话传输建链/重连就绪后的通知钩子（用于热替换关联的端口映射隧道底层连接）。
pub type TransportReadyHook =
    Arc<dyn Fn(SessionId, Option<DeviceId>, Arc<dyn PeerTransport>) + Send + Sync>;

/// 收到远端 `HostInfo.host_name` 真实计算机名后的自愈通知钩子。
pub type RemoteHostNameHook = Arc<dyn Fn(EndpointIdentity, Option<DeviceOs>, String) + Send + Sync>;

/// 重连前按最新云端心跳、mDNS 局域网发现与本地系统服务快照动态刷新目标直连地址与中继提示的回调类型。
pub type PeerAddressRefresher = Arc<dyn Fn(&PeerAddress) -> PeerAddress + Send + Sync>;

pub use mic::{
    RUNTIME_MIC_DISCONNECTED_DETAIL, runtime_mic_disconnect_actions, should_keep_local_mic_capture,
};
pub use pipelines::ActiveViewerPipelines;
pub(crate) type SharedIrohTransportSlot = Arc<Mutex<Option<Arc<IrohPeerTransport>>>>;
/// 渲染线程等待远端 UI 语义树响应的单向通道。
pub(crate) type UiTreeWaiterSender = oneshot::Sender<(String, u32, u32, String)>;
/// 最新缩略图帧：`(display_id, width, height, png_bytes, captured_at_ms)`。
pub(crate) type LatestThumbnailFrame = (u16, u16, Vec<u8>, u64);

/// 单个主控端远程桌面连接绑定的实时会话运行时（支持单连接多屏独立拆窗共享同一实例）。
pub struct LiveViewerSession {
    pub(crate) force_relay_error: Mutex<Option<(SessionGeneration, String)>>,
    pub(crate) force_relay_lock: AsyncMutex<()>,
    pub(crate) active_transport_forced_relay: Arc<AtomicBool>,
    pub(crate) device_name: RwLock<String>,
    pub(crate) device_id: Option<DeviceId>,
    pub(crate) runtime: tokio::runtime::Handle,
    pub(crate) orchestrator: Arc<ViewerSessionOrchestrator>,
    pub(crate) request: Mutex<ViewerConnectRequest>,
    pub(crate) file_transfer: Arc<FileTransferService>,
    pub(crate) clipboard: Option<Arc<dyn ClipboardPort>>,
    pub(crate) system_clipboard: Mutex<Option<Arc<SystemClipboardPort>>>,
    pub(crate) active_drag_out: Mutex<Option<VirtualFileDragHandle>>,
    pub(crate) diagnostics_dir: PathBuf,
    pub(crate) prefer_hardware_decoder: AtomicBool,
    pub(crate) sharpness_mode: AtomicU8,
    pub(crate) decoder_sharpness_handles: Mutex<Vec<Arc<AtomicU8>>>,
    pub(crate) enable_audio_playback: bool,
    pub(crate) audio_enabled: AtomicBool,
    pub(crate) audio_volume: Arc<AtomicU32>,
    pub(crate) aec_reference_tap: Arc<AudioRenderReferenceTap>,
    pub(crate) audio_cmd_tx: Mutex<Option<crossbeam_channel::Sender<ViewerAudioCommand>>>,
    pub(crate) selected_local_output_device: Mutex<Option<String>>,
    pub(crate) selected_local_input_device: Mutex<Option<String>>,
    pub(crate) clipboard_sync: AtomicBool,
    pub(crate) host_muted: AtomicBool,
    pub(crate) host_mute_tracker: Mutex<HostMuteTracker>,
    pub(crate) mic_passthrough: AtomicBool,
    pub(crate) mic_requested: AtomicBool,
    pub(crate) voice_intercom: AtomicBool,
    pub(crate) voice_intercom_requested: AtomicBool,
    pub(crate) mic_device_cmd_tx: Mutex<Option<crossbeam_channel::Sender<Option<String>>>>,
    pub(crate) mic_task: Mutex<Option<JoinHandle<()>>>,
    pub(crate) mic_cancel: Mutex<Option<CancellationToken>>,
    pub(crate) voice_op_lock: Arc<AsyncMutex<()>>,
    pub(crate) lock_on_disconnect: Arc<AtomicBool>,
    pub(crate) force_relay: Arc<AtomicBool>,
    pub(crate) diag_router: DiagProbeRouter,
    pub(crate) last_synced_clipboard_seq: AtomicU64,
    /// 出站剪贴板摘要去重代次：远端覆写本机剪贴板后必须作废旧摘要，否则 `A → B → A` 的第二次 `A` 会被误判为已发送。
    pub(crate) clipboard_outbound: nndesk_infrastructure::ClipboardOutboundGuard,
    pub(crate) offered_remote_files: Mutex<Option<(u64, Vec<OfferedRemoteFile>)>>,
    pub(crate) uac_warning: AtomicBool,
    pub(crate) actual_width: AtomicU32,
    pub(crate) actual_height: AtomicU32,
    pub(crate) last_interaction_us: AtomicU64,
    pub(crate) remote_failure: Mutex<Option<(SessionGeneration, String)>>,
    pub(crate) latest_cursor_shape: Mutex<Option<CursorShapeUpdate>>,
    pub(crate) cursor_shape_seq: AtomicU64,
    pub(crate) pending_cursor_shape: Mutex<Option<CursorShapeUpdate>>,
    pub(crate) ack_next_seq: AtomicU64,
    pub(crate) system_control_acks: Mutex<VecDeque<(u64, SystemControlAck)>>,
    pub(crate) pending_stream_notice: Mutex<Option<String>>,
    pub(crate) synced_negotiated_profile: Mutex<Option<StreamNegotiation>>,
    pub(crate) optimistic_profile: Mutex<Option<(Instant, StreamProfile)>>,
    pub(crate) display_modes: Mutex<HashMap<u16, Vec<DisplayModeDescriptor>>>,
    pub(crate) catalog: crate::app_catalog::AppCatalog,
    pub(crate) installed_apps_waiters: Mutex<Vec<oneshot::Sender<Vec<InstalledAppDescriptor>>>>,
    pub(crate) launch_app_on_connect: Mutex<Option<QuickLaunchApp>>,
    pub(crate) preferred_display_id: Mutex<Option<u16>>,
    pub(crate) fallback_auth_method: Mutex<Option<AuthMethod>>,
    pub(crate) local_display_spec: Mutex<Option<VirtualDisplaySpec>>,
    pub(crate) mac_key_mapping_reader: Mutex<Option<MacKeyMappingReader>>,
    pub(crate) iroh_transport_slot: Mutex<Option<SharedIrohTransportSlot>>,
    pub(crate) uu_engine_config: Mutex<nndesk_domain::UuEngineConfig>,
    pub(crate) mcp_human_pause: Mutex<Option<Arc<nndesk_infrastructure::HumanPauseTracker>>>,
    pub(crate) ui_tree_next_id: AtomicU64,
    pub(crate) ui_tree_waiters: Mutex<HashMap<u64, UiTreeWaiterSender>>,
    pub(crate) latest_thumbnail_png: Mutex<Option<LatestThumbnailFrame>>,
    pub(crate) thumbnail_encode_in_flight: AtomicBool,
    pub(crate) last_local_thumb_ms: AtomicU64,
    pub(crate) on_transport_ready: Mutex<Option<TransportReadyHook>>,
    pub(crate) on_remote_host_name: Mutex<Option<RemoteHostNameHook>>,
    pub(crate) peer_address_refresher: Mutex<Option<PeerAddressRefresher>>,
    /// 本机活跃 Home Relay 读取回调：强制中转且目标未携带 `relay_url` 时用于回退寻址。
    pub(crate) home_relay_provider: Mutex<Option<HomeRelayProvider>>,
    pub(crate) latest_slot: Mutex<Arc<AtomicLatestFrameSlot<DecodedFrame>>>,
    pub(crate) ui_wakeup: Arc<Notify>,
    pub(crate) force_ui_refresh: AtomicBool,
    pub(crate) per_display_slots: Mutex<HashMap<u16, Arc<AtomicLatestFrameSlot<DecodedFrame>>>>,
    pub(crate) per_display_wakeups: Mutex<HashMap<u16, Arc<Notify>>>,
    pub(crate) per_display_rendered_images: Mutex<HashMap<u16, Arc<gpui_pre::RenderImage>>>,
    pub(crate) detached_displays: Mutex<BTreeSet<u16>>,
    pub(crate) last_rendered_image: Mutex<Option<Arc<gpui_pre::RenderImage>>>,
    pub(crate) last_rendered_frame: Mutex<Option<DecodedFrame>>,
    pub(crate) connect_cancel: Mutex<CancellationToken>,
    /// 用户是否已显式关闭/销毁该会话：为 `true` 后彻底禁止后台服务切换自动重连再次建链（杜绝关窗后僵尸连接）。
    pub(crate) closed_by_user: AtomicBool,
    /// 后台服务托管自动重连单飞守卫，防止多个断线通知并发启动重复重连循环。
    pub(crate) auto_reconnect_in_flight: AtomicBool,
    /// 被控端正在切换高权限系统服务托管重连态：期间 `snapshot()` 映射为 `Reconnecting` 保留最后一帧而非全屏大红框失败卡。
    pub(crate) service_takeover_reconnecting: AtomicBool,
    pub(crate) lifecycle_lock: AsyncMutex<()>,
    pub(crate) active_pipelines: AsyncMutex<Option<ActiveViewerPipelines>>,
}

/// 创建 `LiveViewerSession` 所需的结构化初始化参数。
pub struct ViewerSessionInit {
    pub device_name: String,
    pub runtime: tokio::runtime::Handle,
    pub endpoint: Arc<dyn TransportEndpoint>,
    pub request: ViewerConnectRequest,
    pub file_transfer: Arc<FileTransferService>,
    pub clipboard: Option<Arc<dyn ClipboardPort>>,
    pub diagnostics_dir: PathBuf,
    pub prefer_hardware_decoder: bool,
    pub enable_audio_playback: bool,
}

impl LiveViewerSession {
    /// 查询当前代次传输，以免重连后向旧连接提交手动请求。
    pub fn trigger_p2p_upgrade(&self) -> bool {
        !self.is_force_relay_enabled()
            && self
                .orchestrator
                .active_transport()
                .is_some_and(|peer| peer.trigger_p2p_upgrade())
    }
    /// 创建处于 `Idle` 态的主控端实时会话实例，后续通过 `connect_and_start` 启动真实 Iroh 建链与解码。
    pub fn create(init: ViewerSessionInit) -> Result<Arc<Self>, AppError> {
        Self::create_with_force_relay(init, Arc::new(AtomicBool::new(false)))
    }

    /// 创建主控端会话实例并与外部 `TransportEndpoint` 包装器共享同一个 `force_relay` 原子标志，
    /// 确保开启强制中转后 QUIC 多路径探测与打洞升级在传输层被同步硬锁。
    pub fn create_with_force_relay(
        init: ViewerSessionInit,
        force_relay: Arc<AtomicBool>,
    ) -> Result<Arc<Self>, AppError> {
        Self::create_with_dial_policy(init, force_relay, Arc::new(AtomicBool::new(false)))
    }

    /// 桌面组合根分别注入拨号意图和成功拨号的约束，避免普通中继被误报为强制中继。
    pub(crate) fn create_with_dial_policy(
        init: ViewerSessionInit,
        force_relay: Arc<AtomicBool>,
        active_transport_forced_relay: Arc<AtomicBool>,
    ) -> Result<Arc<Self>, AppError> {
        let device_id = init.request.device_id;
        let audio_enabled = init.request.profile.audio_enabled && init.enable_audio_playback;
        let clipboard_sync = init.request.profile.clipboard_sync;
        let orchestrator = Arc::new(ViewerSessionOrchestrator::new(
            init.endpoint,
            init.request.target.endpoint_id.clone(),
            init.request.device_id,
            init.request.access_mode,
            init.request.profile.clone(),
        )?);
        Ok(Arc::new(Self {
            force_relay_error: Mutex::new(None),
            force_relay_lock: AsyncMutex::new(()),
            active_transport_forced_relay,
            device_name: RwLock::new(init.device_name),
            device_id,
            runtime: init.runtime,
            orchestrator,
            request: Mutex::new(init.request),
            file_transfer: init.file_transfer,
            clipboard: init.clipboard,
            system_clipboard: Mutex::new(None),
            active_drag_out: Mutex::new(None),
            diagnostics_dir: init.diagnostics_dir,
            prefer_hardware_decoder: AtomicBool::new(init.prefer_hardware_decoder),
            sharpness_mode: AtomicU8::new(SharpnessMode::Off.as_u8()),
            decoder_sharpness_handles: Mutex::new(Vec::new()),
            enable_audio_playback: init.enable_audio_playback,
            audio_enabled: AtomicBool::new(audio_enabled),
            audio_volume: Arc::new(AtomicU32::new(1.0_f32.to_bits())),
            aec_reference_tap: Arc::new(AudioRenderReferenceTap::new()),
            audio_cmd_tx: Mutex::new(None),
            selected_local_output_device: Mutex::new(None),
            selected_local_input_device: Mutex::new(None),
            clipboard_sync: AtomicBool::new(clipboard_sync),
            host_muted: AtomicBool::new(false),
            host_mute_tracker: Mutex::new(HostMuteTracker::default()),
            mic_passthrough: AtomicBool::new(false),
            mic_requested: AtomicBool::new(false),
            voice_intercom: AtomicBool::new(false),
            voice_intercom_requested: AtomicBool::new(false),
            mic_device_cmd_tx: Mutex::new(None),
            mic_task: Mutex::new(None),
            mic_cancel: Mutex::new(None),
            voice_op_lock: Arc::new(AsyncMutex::new(())),
            lock_on_disconnect: Arc::new(AtomicBool::new(false)),
            force_relay,
            diag_router: DiagProbeRouter::new(),
            last_synced_clipboard_seq: AtomicU64::new(0),
            clipboard_outbound: nndesk_infrastructure::ClipboardOutboundGuard::new(),
            offered_remote_files: Mutex::new(None),
            uac_warning: AtomicBool::new(false),
            actual_width: AtomicU32::new(0),
            actual_height: AtomicU32::new(0),
            last_interaction_us: AtomicU64::new(0),
            remote_failure: Mutex::new(None),
            latest_cursor_shape: Mutex::new(None),
            cursor_shape_seq: AtomicU64::new(0),
            pending_cursor_shape: Mutex::new(None),
            ack_next_seq: AtomicU64::new(0),
            system_control_acks: Mutex::new(VecDeque::new()),
            pending_stream_notice: Mutex::new(None),
            synced_negotiated_profile: Mutex::new(None),
            optimistic_profile: Mutex::new(None),
            display_modes: Mutex::new(HashMap::new()),
            catalog: crate::app_catalog::AppCatalog::new(None),
            installed_apps_waiters: Mutex::new(Vec::new()),
            launch_app_on_connect: Mutex::new(None),
            preferred_display_id: Mutex::new(None),
            fallback_auth_method: Mutex::new(None),
            local_display_spec: Mutex::new(None),
            mac_key_mapping_reader: Mutex::new(None),
            iroh_transport_slot: Mutex::new(None),
            uu_engine_config: Mutex::new(nndesk_domain::UuEngineConfig::default()),
            mcp_human_pause: Mutex::new(None),
            ui_tree_next_id: AtomicU64::new(1),
            ui_tree_waiters: Mutex::new(HashMap::new()),
            latest_thumbnail_png: Mutex::new(None),
            thumbnail_encode_in_flight: AtomicBool::new(false),
            last_local_thumb_ms: AtomicU64::new(0),
            on_transport_ready: Mutex::new(None),
            on_remote_host_name: Mutex::new(None),
            peer_address_refresher: Mutex::new(None),
            home_relay_provider: Mutex::new(None),
            latest_slot: Mutex::new(Arc::new(AtomicLatestFrameSlot::new())),
            ui_wakeup: Arc::new(Notify::new()),
            force_ui_refresh: AtomicBool::new(false),
            per_display_slots: Mutex::new(HashMap::new()),
            per_display_wakeups: Mutex::new(HashMap::new()),
            per_display_rendered_images: Mutex::new(HashMap::new()),
            detached_displays: Mutex::new(BTreeSet::new()),
            last_rendered_image: Mutex::new(None),
            last_rendered_frame: Mutex::new(None),
            connect_cancel: Mutex::new(CancellationToken::new()),
            closed_by_user: AtomicBool::new(false),
            auto_reconnect_in_flight: AtomicBool::new(false),
            service_takeover_reconnecting: AtomicBool::new(false),
            lifecycle_lock: AsyncMutex::new(()),
            active_pipelines: AsyncMutex::new(None),
        }))
    }

    /// 注入具象 `IrohPeerTransport` 捕获槽，以便接收泵直接订阅 `StreamReset` 事件。
    pub fn set_iroh_transport_slot(&self, slot: Arc<Mutex<Option<Arc<IrohPeerTransport>>>>) {
        *self
            .iroh_transport_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(slot);
    }

    /// 热更新本会话关联的 UU 算法引擎配置，并同步推送至当前底层 `IrohPeerTransport`。
    pub fn set_uu_engine_config(&self, config: nndesk_domain::UuEngineConfig) {
        *self
            .uu_engine_config
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = config.clone();
        if let Some(iroh) = self.current_iroh_transport() {
            iroh.set_uu_engine_config(config);
        }
    }

    /// 绑定本地 AI MCP 人工输入熔断跟踪器，实现会话内任意键鼠操作自动触发「动鼠即停」。
    pub fn set_mcp_human_pause(&self, tracker: Arc<nndesk_infrastructure::HumanPauseTracker>) {
        *self
            .mcp_human_pause
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(tracker);
    }

    /// 经 Plane 0 请求远端主机前台无障碍 UI 语义树（超时返回错误）。
    pub async fn request_remote_ui_tree(
        &self,
        max_nodes: u16,
        timeout: std::time::Duration,
    ) -> Result<(String, u32, u32, Vec<nndesk_domain::UiNodeSummary>), String> {
        let transport = self
            .active_transport()
            .ok_or_else(|| "远控会话传输通道尚未就绪".to_owned())?;
        let request_id = self
            .ui_tree_next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.ui_tree_waiters
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(request_id, tx);
        let legacy_request = nndesk_application::ControlMessage::UiTreeRequest {
            request_id,
            max_nodes: max_nodes.clamp(1, 256),
        };
        let fork_frame = self.orchestrator.remote_capabilities_ext().and_then(|ext| {
            nndesk_protocol::ForkMessage::frame_for_peer(&legacy_request, ext.feature_bits)
        });
        let send_result = if let Some(frame) = fork_frame.as_ref() {
            transport.send_fork_stream_frame(frame).await
        } else {
            transport.send_control(&legacy_request).await
        };
        if let Err(err) = send_result {
            self.ui_tree_waiters
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&request_id);
            return Err(format!("发送远端 UI 语义树请求失败：{err}"));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok((title, sw, sh, nodes_json))) => {
                let nodes: Vec<nndesk_domain::UiNodeSummary> =
                    serde_json::from_str(&nodes_json).unwrap_or_default();
                Ok((title, sw, sh, nodes))
            }
            Ok(Err(_)) => Err("远端 UI 语义树请求被取消".to_owned()),
            Err(_) => {
                self.ui_tree_waiters
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&request_id);
                Err("等待远端 UI 语义树响应超时（对端可能尚未升级或无前台窗口）".to_owned())
            }
        }
    }

    /// 写入从远端收到的最新屏幕墙缩略图 PNG 帧。
    pub(crate) fn store_thumbnail_frame(
        &self,
        width: u16,
        height: u16,
        png_bytes: Vec<u8>,
        captured_at_ms: u64,
    ) {
        *self
            .latest_thumbnail_png
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some((width, height, png_bytes, captured_at_ms));
    }

    /// 读取最近一帧远端缩略图 PNG 数据（优先返回 `ThumbnailFrame`，无则返回 `None`）。
    pub fn latest_thumbnail_png(&self) -> Option<(u16, u16, Vec<u8>, u64)> {
        self.latest_thumbnail_png
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// 非阻塞尝试抢占本会话的后台缩略图 PNG 编码单飞令牌（带限频冷却），
    /// 确保 UI 线程绝不执行同步整帧拷贝或 PNG 压缩。
    pub(crate) fn try_begin_local_thumbnail_encode(
        &self,
        now_ms: u64,
        min_interval_ms: u64,
    ) -> bool {
        let last = self.last_local_thumb_ms.load(Ordering::Acquire);
        if last > 0 && now_ms.saturating_sub(last) < min_interval_ms {
            return false;
        }
        if self
            .thumbnail_encode_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        self.last_local_thumb_ms.store(now_ms, Ordering::Release);
        true
    }

    /// 释放本会话的后台缩略图 PNG 编码单飞令牌。
    pub(crate) fn finish_local_thumbnail_encode(&self) {
        self.thumbnail_encode_in_flight
            .store(false, Ordering::Release);
    }

    /// 读取当前会话生效的 UU 算法引擎配置快照。
    pub fn uu_engine_config(&self) -> nndesk_domain::UuEngineConfig {
        self.uu_engine_config
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// 读取最近一次建链捕获的具象 `Arc<IrohPeerTransport>`（测试替身端点下返回 `None`）。
    pub(crate) fn current_iroh_transport(&self) -> Option<Arc<IrohPeerTransport>> {
        self.iroh_transport_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .and_then(|slot| slot.lock().unwrap_or_else(|p| p.into_inner()).clone())
    }

    /// 注册本机活跃 Home Relay 读取回调，供「使用安全中转连接」在目标无中继提示时回退寻址。
    pub fn set_home_relay_provider(&self, provider: HomeRelayProvider) {
        *self
            .home_relay_provider
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(provider);
    }

    /// 读取本机当前活跃 Home Relay（未注入提供者的测试替身端点返回 `None`）。
    pub(crate) fn local_home_relay(&self) -> Option<String> {
        let provider = self
            .home_relay_provider
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        provider.and_then(|read| read())
    }

    /// 注册重连前动态刷新目标直连地址与中继提示的回调，避免重连复用对端换绑前的过期 UDP 地址。
    pub fn set_peer_address_refresher(&self, refresher: PeerAddressRefresher) {
        *self
            .peer_address_refresher
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(refresher);
    }

    /// 注册会话传输连接就绪/重连钩子。
    pub fn set_on_transport_ready(&self, hook: TransportReadyHook) {
        *self
            .on_transport_ready
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(hook);
    }

    /// 绑定具象 `SystemClipboardPort`（供 `OleSetClipboard` 虚拟文件挂载无损同步序号及 `Ctrl+V` 无竞态抢同步使用）。
    pub fn set_system_clipboard(&self, clip: Option<Arc<SystemClipboardPort>>) {
        *self
            .system_clipboard
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = clip;
    }

    /// 读取绑定的具象 `SystemClipboardPort`。
    pub(crate) fn system_clipboard(&self) -> Option<Arc<SystemClipboardPort>> {
        self.system_clipboard
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}
