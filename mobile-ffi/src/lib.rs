//! FullDesk 原生移动端（Android / iOS）Rust 核心传输与协议桥接库。
//!
//! 复用 FullDesk 桌面端同一套四平面 QUIC P2P 协议栈（`nndesk-domain` / `nndesk-protocol` /
//! `nndesk-application` / `nndesk-transport`）：
//! - Plane 0：SPAKE2 / PIN / 免密鉴权、按键、点击、滚轮、剪贴板、IDR 关键帧请求；
//! - Plane 1：0ms 超低延迟 QUIC Datagram（绝对/相对鼠标移动、虚拟 Xbox 手柄状态包、RTT 探测）；
//! - Plane 2：零积压 GoP 视频裸流（H.264 / HEVC Annex-B 直接回调给 Android `MediaCodec` 硬解 `SurfaceView`）。

pub mod hid_map;

#[cfg(target_os = "android")]
pub mod android_jni;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use nndesk_application::{
    ShutdownDeadline,
    ports::transport::{PeerAddress, RelayPolicy, TransportEndpoint},
    viewer::{ViewerConnectRequest, ViewerSessionOrchestrator},
};
use nndesk_domain::{
    AccessMode, DeviceOs, SessionPhase, StreamProfile, TransportPathKind, VideoCodecKind,
    current_product_version_info,
};
use nndesk_protocol::{
    AuthMethod, ClipboardPayload, CodecCapabilities, ControlMessage, DatagramPacket, FrameFlags,
    IdrReason, KeyState, ModifierFlags, MouseButton, NormalizedCoord, ReliableInputEvent,
    WireVideoCodec,
};
use nndesk_transport::{EndpointConfig, IrohTransportEndpoint, parse_share_ticket};
use serde::{Deserialize, Serialize};
use tokio::{runtime::Runtime, task::JoinHandle};
use tracing::{debug, info, warn};

/// 从任意粘贴文本（微信/飞书整段分享口令、纯 `nnd1:` 票据或裸 `EndpointId`）提取连接目标与可选验证码。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedMobileTarget {
    pub ticket_or_endpoint: String,
    pub endpoint_id: String,
    pub device_name: Option<String>,
    pub relay_url: Option<String>,
    pub direct_addr_count: usize,
    pub extracted_pin: Option<String>,
}

/// 智能解析整段分享口令、票据或节点 ID；失败时返回可读中文提示。
pub fn parse_mobile_target_text(raw: &str) -> Result<(PeerAddress, ParsedMobileTarget), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请输入对端票据（nnd1:...）或设备 EndpointId".to_owned());
    }

    // 优先在任意中英文混排分享口令中定位 `nnd1:` 票据（兼容 `协助票据：nnd1:...` 无空格粘贴）
    let candidate_token = trimmed
        .find("nnd1:")
        .map(|start| {
            let tail = &trimmed[start..];
            let end = tail
                .find(|c: char| {
                    c.is_whitespace()
                        || matches!(c, ',' | ';' | '，' | '；' | '"' | '\'' | '）' | ')' | '】' | ']')
                })
                .unwrap_or(tail.len());
            &tail[..end]
        })
        .unwrap_or(trimmed);

    let ticket = parse_share_ticket(candidate_token)
        .map_err(|err| format!("无法识别连接票据或节点 ID：{err}"))?;

    // 若整段分享文本同时带有 6 位数字验证码（如「验证码：123456」），自动顺带提取
    let extracted_pin = extract_six_digit_pin(trimmed);
    let summary = ParsedMobileTarget {
        ticket_or_endpoint: candidate_token.to_owned(),
        endpoint_id: ticket.address.endpoint_id.as_str().to_owned(),
        device_name: ticket.device_name,
        relay_url: ticket.address.relay_url.clone(),
        direct_addr_count: ticket.address.direct_addrs.len(),
        extracted_pin,
    };
    Ok((ticket.address, summary))
}

fn extract_six_digit_pin(text: &str) -> Option<String> {
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        let has_hint = line.contains("验证码")
            || line.contains("临时码")
            || lower.contains("pin")
            || lower.contains("code");
        if !has_hint {
            continue;
        }
        let digits: String = line.chars().filter(char::is_ascii_digit).collect();
        if digits.len() == 6 {
            return Some(digits);
        }
    }
    None
}

/// 移动端建链配置（JSON 序列化跨 JNI 边界传递，向后兼容易扩展）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MobileConnectConfig {
    pub target: String,
    #[serde(default)]
    pub credential: String,
    #[serde(default)]
    pub custom_relay_url: Option<String>,
    #[serde(default)]
    pub client_name: Option<String>,
    #[serde(default = "default_max_width")]
    pub max_width: u32,
    #[serde(default = "default_max_height")]
    pub max_height: u32,
    #[serde(default = "default_max_fps")]
    pub max_fps: u16,
    #[serde(default = "default_true")]
    pub prefer_hevc: bool,
    #[serde(default)]
    pub view_only: bool,
    #[serde(default)]
    pub force_relay: bool,
}

const fn default_max_width() -> u32 {
    1920
}

const fn default_max_height() -> u32 {
    1080
}

const fn default_max_fps() -> u16 {
    60
}

const fn default_true() -> bool {
    true
}

/// 传给移动端硬件解码器（`MediaCodec` / `VideoToolbox`）的单帧压缩视频包。
#[derive(Clone, Debug)]
pub struct MobileVideoFrame {
    pub frame_seq: u64,
    pub timestamp_us: u64,
    pub display_id: u16,
    /// `1 = H.264 (video/avc)`, `2 = HEVC (video/hevc)`, `3 = AV1 (video/av01)`
    pub codec_id: u8,
    pub is_keyframe: bool,
    pub payload: Vec<u8>,
}

/// 实时会话遥测快照（JSON 供 Android 顶栏状态胶囊轮询展示）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MobileSessionStats {
    pub phase: String,
    pub connected: bool,
    pub path_kind: String,
    pub rtt_ms: u32,
    pub packet_loss_pct: f32,
    pub rx_bitrate_kbps: u32,
    pub rx_frames: u64,
    pub video_width: u32,
    pub video_height: u32,
    pub codec: String,
    pub remote_host_name: Option<String>,
    pub last_error: Option<String>,
}

/// 移动端宿主回调接口（Android JNI 实现为回调 Kotlin `MediaCodecVideoRenderer` 与 ViewModel）。
pub trait MobileSessionCallbacks: Send + Sync + 'static {
    fn on_video_frame(&self, frame: MobileVideoFrame);
    fn on_clipboard_text(&self, text: String);
    fn on_state_changed(&self, phase: &str, detail: &str);
}

/// 静默空回调（供无视频订阅的自动化测试与脚本调用）。
pub struct NoopMobileCallbacks;

impl MobileSessionCallbacks for NoopMobileCallbacks {
    fn on_video_frame(&self, _frame: MobileVideoFrame) {}
    fn on_clipboard_text(&self, _text: String) {}
    fn on_state_changed(&self, _phase: &str, _detail: &str) {}
}

struct ActiveMobileSession {
    endpoint: Arc<IrohTransportEndpoint>,
    orchestrator: Arc<ViewerSessionOrchestrator>,
    stop_flag: Arc<AtomicBool>,
    video_task: JoinHandle<()>,
    control_task: JoinHandle<()>,
}

/// FullDesk 原生移动端会话控制器：内部管理独立 Tokio 多线程运行时与单活跃四平面会话。
pub struct MobileEngine {
    runtime: Runtime,
    active: Mutex<Option<ActiveMobileSession>>,
    rx_frames: Arc<AtomicU64>,
    gamepad_seq: AtomicU32,
    last_error: Arc<Mutex<Option<String>>>,
}

impl MobileEngine {
    /// 初始化 FullDesk 移动端原生引擎。
    pub fn new() -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("fulldesk-mobile-net")
            .enable_all()
            .build()
            .map_err(|err| format!("创建 Tokio 运行时失败：{err}"))?;

        Ok(Self {
            runtime,
            active: Mutex::new(None),
            rx_frames: Arc::new(AtomicU64::new(0)),
            gamepad_seq: AtomicU32::new(1),
            last_error: Arc::new(Mutex::new(None)),
        })
    }

    /// 返回当前内嵌 FullDesk 引擎版本标识。
    pub fn version_string() -> String {
        let info = current_product_version_info();
        format!(
            "{} Mobile FFI v{} (upstream {})",
            info.product_name, info.internal_version, info.upstream_version
        )
    }

    /// 发起四平面 QUIC P2P 远程连接并启动 Plane 2 裸码流回调与 Plane 0 控制事件循环。
    pub fn connect(
        &self,
        config: MobileConnectConfig,
        callbacks: Arc<dyn MobileSessionCallbacks>,
    ) -> Result<MobileSessionStats, String> {
        self.disconnect();
        self.rx_frames.store(0, Ordering::Relaxed);
        *self
            .last_error
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;

        let (target_addr, parsed) = parse_mobile_target_text(&config.target)?;
        let effective_cred = if !config.credential.trim().is_empty() {
            config.credential.trim().to_owned()
        } else {
            parsed.extracted_pin.unwrap_or_default()
        };

        let auth_method = if effective_cred.is_empty() {
            AuthMethod::TrustedPeerKey
        } else if effective_cred.len() == 6 && effective_cred.chars().all(|c| c.is_ascii_digit()) {
            AuthMethod::TemporaryPin
        } else {
            AuthMethod::UnattendedPassword
        };

        let relay_policy = match config.custom_relay_url.as_deref().map(str::trim) {
            Some(url) if !url.is_empty() => RelayPolicy::Custom(vec![url.to_owned()]),
            _ => RelayPolicy::DefaultN0,
        };

        let endpoint_cfg = EndpointConfig {
            relay_policy,
            accept_incoming: false,
            accept_standalone_app: false,
            // Android 11+ SELinux 限制 multicast/NETLINK，移动端作为纯主控端关闭 mDNS 广播。
            enable_mdns: false,
            force_relay: config.force_relay,
            ..EndpointConfig::default()
        };

        let access_mode = if config.view_only {
            AccessMode::ViewOnly
        } else {
            AccessMode::FullControl
        };
        let profile = StreamProfile::default();
        let mut caps = CodecCapabilities::baseline();
        caps.max_width = config.max_width.clamp(640, 3840);
        caps.max_height = config.max_height.clamp(360, 2160);
        caps.max_fps = config.max_fps.clamp(15, 120);
        caps.supported_codecs = if config.prefer_hevc {
            vec![VideoCodecKind::Hevc, VideoCodecKind::H264]
        } else {
            vec![VideoCodecKind::H264, VideoCodecKind::Hevc]
        };

        let client_name = config
            .client_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "FullDesk Android".to_owned());

        callbacks.on_state_changed("connecting", &format!("正在连接 {}", target_addr.endpoint_id.short_label()));

        let rx_frames = Arc::clone(&self.rx_frames);
        let last_error = Arc::clone(&self.last_error);
        let cb_connect = Arc::clone(&callbacks);

        let result = self.runtime.block_on(async move {
            let endpoint = Arc::new(
                IrohTransportEndpoint::bind(endpoint_cfg)
                    .await
                    .map_err(|err| format!("启动 Iroh 移动传输端点失败：{err}"))?,
            );

            let orchestrator = Arc::new(
                ViewerSessionOrchestrator::new(
                    endpoint.clone(),
                    target_addr.endpoint_id.clone(),
                    None,
                    access_mode,
                    profile.clone(),
                )
                .map_err(|err| format!("初始化会话编排器失败：{err}"))?,
            );

            let request = ViewerConnectRequest {
                target: target_addr,
                device_id: None,
                access_mode,
                profile,
                auth_method,
                credential: effective_cred.into_bytes(),
                capabilities: caps,
                client_name,
                client_os: DeviceOs::Linux,
            };

            let deadline = ShutdownDeadline::from_timeout(Duration::from_secs(18));
            let snapshot = orchestrator
                .connect(request, deadline)
                .await
                .map_err(|err| format!("远程连接失败：{err}"))?;

            let Some(transport) = orchestrator.active_transport() else {
                return Err("会话握手成功但未持有活跃传输连接".to_owned());
            };

            let stop_flag = Arc::new(AtomicBool::new(false));

            // Plane 2 视频帧接收循环 -> 直送 Android MediaCodec SurfaceView
            let video_transport = Arc::clone(&transport);
            let video_cb = Arc::clone(&cb_connect);
            let video_stop = Arc::clone(&stop_flag);
            let video_frames = Arc::clone(&rx_frames);
            let video_task = tokio::spawn(async move {
                loop {
                    if video_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    match video_transport.recv_video_frame().await {
                        Ok(Some(incoming)) => {
                            let flags = FrameFlags::from_bits(incoming.header.flags)
                                .unwrap_or_else(|_| FrameFlags::empty());
                            // 移动端硬解直出跳过静帧无损补丁，仅喂标准 H.264/HEVC/AV1 Annex-B 码流
                            if flags.is_still_lossless_patch() {
                                continue;
                            }
                            video_frames.fetch_add(1, Ordering::Relaxed);
                            video_cb.on_video_frame(MobileVideoFrame {
                                frame_seq: incoming.header.frame_seq,
                                timestamp_us: incoming.header.capture_timestamp_us,
                                display_id: incoming.header.display_id,
                                codec_id: incoming.header.codec,
                                is_keyframe: flags.is_key_frame(),
                                payload: incoming.payload.to_vec(),
                            });
                        }
                        Ok(None) => {
                            video_cb.on_state_changed("closed", "远端视频流已结束");
                            break;
                        }
                        Err(err) => {
                            warn!("移动端视频接收循环退出：{err}");
                            video_cb.on_state_changed("disconnected", &format!("视频流中断：{err}"));
                            break;
                        }
                    }
                }
            });

            // Plane 0 控制消息接收循环（双向剪贴板 + 会话关闭通告）
            let ctrl_transport = Arc::clone(&transport);
            let ctrl_cb = Arc::clone(&cb_connect);
            let ctrl_stop = Arc::clone(&stop_flag);
            let ctrl_err = Arc::clone(&last_error);
            let control_task = tokio::spawn(async move {
                loop {
                    if ctrl_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    match ctrl_transport.recv_control().await {
                        Ok(Some(ControlMessage::ClipboardUpdate(ClipboardPayload::Text(text)))) => {
                            ctrl_cb.on_clipboard_text(text);
                        }
                        Ok(Some(ControlMessage::SessionClosing { reason })) => {
                            info!("远端主动关闭移动端会话：{reason}");
                            ctrl_cb.on_state_changed("closed", &reason);
                            break;
                        }
                        Ok(Some(other)) => {
                            debug!("移动端忽略非核心控制消息：{other:?}");
                        }
                        Ok(None) => {
                            ctrl_cb.on_state_changed("closed", "远端控制通道已关闭");
                            break;
                        }
                        Err(err) => {
                            *ctrl_err.lock().unwrap_or_else(|p| p.into_inner()) =
                                Some(err.to_string());
                            ctrl_cb.on_state_changed("disconnected", &format!("控制通道中断：{err}"));
                            break;
                        }
                    }
                }
            });

            let stats = build_stats(&orchestrator, &rx_frames, &last_error);
            cb_connect.on_state_changed(
                "streaming",
                snapshot
                    .remote_host_name
                    .as_deref()
                    .unwrap_or("已连接远端桌面"),
            );

            Ok((
                ActiveMobileSession {
                    endpoint,
                    orchestrator,
                    stop_flag,
                    video_task,
                    control_task,
                },
                stats,
            ))
        });

        match result {
            Ok((session, stats)) => {
                *self.active.lock().unwrap_or_else(|p| p.into_inner()) = Some(session);
                Ok(stats)
            }
            Err(err) => {
                *self.last_error.lock().unwrap_or_else(|p| p.into_inner()) = Some(err.clone());
                callbacks.on_state_changed("error", &err);
                Err(err)
            }
        }
    }

    /// 断开当前活跃移动端会话并回收底层 QUIC 端点（有界 2 秒截止，绝不挂起 UI 线程）。
    pub fn disconnect(&self) {
        let taken = self
            .active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(session) = taken {
            session.stop_flag.store(true, Ordering::Relaxed);
            session.video_task.abort();
            session.control_task.abort();
            self.runtime.block_on(async move {
                let deadline = ShutdownDeadline::from_timeout(Duration::from_secs(2));
                let _ = session
                    .orchestrator
                    .disconnect("mobile client disconnect", deadline)
                    .await;
                let _ = session
                    .endpoint
                    .shutdown(Instant::now() + Duration::from_secs(1))
                    .await;
            });
        }
    }

    /// 推送绝对归一化鼠标移动（`x, y ∈ [0.0, 1.0]`，走 Plane 1 Datagram 零阻塞）。
    pub fn send_mouse_move(&self, x_unit: f32, y_unit: f32) {
        let Some(orch) = self.active_orchestrator() else {
            return;
        };
        let display_id = orch.snapshot().active_display_id.unwrap_or(0);
        let coord = NormalizedCoord::from_unit_f32(x_unit, y_unit);
        self.runtime.spawn(async move {
            let _ = orch.send_mouse_move(display_id, coord.x, coord.y).await;
        });
    }

    /// 推送相对触控板 / 虚拟光标增量位移（走 Plane 1 Datagram）。
    pub fn send_mouse_relative(&self, dx: i16, dy: i16) {
        let Some(orch) = self.active_orchestrator() else {
            return;
        };
        self.runtime.spawn(async move {
            let _ = orch.send_mouse_relative(dx, dy).await;
        });
    }

    /// 推送鼠标按键按下/抬起（`button`: 0=Left, 1=Right, 2=Middle, 3=Back, 4=Forward）。
    pub fn send_mouse_button(
        &self,
        button_code: u8,
        pressed: bool,
        x_unit: Option<f32>,
        y_unit: Option<f32>,
    ) {
        let Some(orch) = self.active_orchestrator() else {
            return;
        };
        let button = match button_code {
            1 => MouseButton::Right,
            2 => MouseButton::Middle,
            3 => MouseButton::Back,
            4 => MouseButton::Forward,
            _ => MouseButton::Left,
        };
        let display_id = orch.snapshot().active_display_id.unwrap_or(0);
        let pos = match (x_unit, y_unit) {
            (Some(x), Some(y)) => Some(NormalizedCoord::from_unit_f32(x, y)),
            _ => None,
        };
        let event = ReliableInputEvent::MouseButton {
            button,
            state: if pressed {
                KeyState::Pressed
            } else {
                KeyState::Released
            },
            display_id,
            pos,
        };
        self.runtime.spawn(async move {
            let _ = orch.send_reliable_input(event).await;
        });
    }

    /// 推送滚轮事件（支持双指手势精细滚动）。
    pub fn send_mouse_wheel(&self, delta_x: i16, delta_y: i16, high_resolution: bool) {
        let Some(orch) = self.active_orchestrator() else {
            return;
        };
        let event = ReliableInputEvent::MouseWheel {
            delta_x,
            delta_y,
            high_resolution,
        };
        self.runtime.spawn(async move {
            let _ = orch.send_reliable_input(event).await;
        });
    }

    /// 推送 HID 按键事件（走 Plane 0 可靠流，彻底杜绝丢包卡键）。
    pub fn send_hid_key(&self, hid_usage: u16, pressed: bool, modifiers_bits: u8) {
        let Some(orch) = self.active_orchestrator() else {
            return;
        };
        let event = ReliableInputEvent::Key {
            scancode: u32::from(hid_usage),
            hid_usage: Some(hid_usage),
            state: if pressed {
                KeyState::Pressed
            } else {
                KeyState::Released
            },
            modifiers: ModifierFlags(modifiers_bits),
        };
        self.runtime.spawn(async move {
            let _ = orch.send_reliable_input(event).await;
        });
    }

    /// 通过 Android `KeyEvent.KEYCODE_*` 直接发送按键。
    pub fn send_android_keycode(&self, keycode: i32, pressed: bool, modifiers_bits: u8) -> bool {
        let Some(hid) = hid_map::android_keycode_to_hid_usage(keycode) else {
            return false;
        };
        self.send_hid_key(hid, pressed, modifiers_bits);
        true
    }

    /// 通过虚拟按键名（如 `"W"`, `"SHIFT"`, `"SPACE"`）发送按键。
    pub fn send_named_key(&self, name: &str, pressed: bool, modifiers_bits: u8) -> bool {
        let Some(hid) = hid_map::named_key_to_hid_usage(name) else {
            return false;
        };
        self.send_hid_key(hid, pressed, modifiers_bits);
        true
    }

    /// 推送移动端输入法文本（中文/英文/Emoji 均可直接输入远端焦点框）。
    pub fn send_unicode_text(&self, text: String) {
        if text.is_empty() {
            return;
        }
        let Some(orch) = self.active_orchestrator() else {
            return;
        };
        self.runtime.spawn(async move {
            let _ = orch
                .send_reliable_input(ReliableInputEvent::UnicodeText { text })
                .await;
        });
    }

    /// 推送 0ms 虚拟 Xbox 360 手柄状态报文（走 Plane 1 18 字节定长 Datagram）。
    #[allow(clippy::too_many_arguments)]
    pub fn send_gamepad_state(
        &self,
        controller_index: u8,
        buttons: u16,
        left_trigger: u8,
        right_trigger: u8,
        thumb_lx: i16,
        thumb_ly: i16,
        thumb_rx: i16,
        thumb_ry: i16,
    ) {
        let Some(orch) = self.active_orchestrator() else {
            return;
        };
        let Some(transport) = orch.active_transport() else {
            return;
        };
        let seq = self.gamepad_seq.fetch_add(1, Ordering::Relaxed);
        let pkt = DatagramPacket::GamepadState {
            seq,
            controller_index,
            buttons,
            left_trigger,
            right_trigger,
            thumb_lx,
            thumb_ly,
            thumb_rx,
            thumb_ry,
        };
        self.runtime.spawn(async move {
            let _ = transport.send_datagram(&pkt).await;
        });
    }

    /// 同步手机剪贴板文本至远端主机。
    pub fn send_clipboard_text(&self, text: String) {
        let Some(orch) = self.active_orchestrator() else {
            return;
        };
        let Some(transport) = orch.active_transport() else {
            return;
        };
        self.runtime.spawn(async move {
            let _ = transport
                .send_control(&ControlMessage::ClipboardUpdate(ClipboardPayload::Text(
                    text,
                )))
                .await;
        });
    }

    /// 立即向远端请求 IDR 关键帧（例如横竖屏重建 `MediaCodec` Surface 后秒出首帧）。
    pub fn request_idr(&self) {
        let Some(orch) = self.active_orchestrator() else {
            return;
        };
        self.runtime.spawn(async move {
            let _ = orch.request_idr(IdrReason::ManualRefresh).await;
        });
    }

    /// 获取当前实时遥测 JSON 字符串。
    pub fn stats_snapshot(&self) -> MobileSessionStats {
        match self.active_orchestrator() {
            Some(orch) => build_stats(&orch, &self.rx_frames, &self.last_error),
            None => MobileSessionStats {
                phase: "idle".to_owned(),
                connected: false,
                path_kind: "unknown".to_owned(),
                last_error: self
                    .last_error
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone(),
                ..MobileSessionStats::default()
            },
        }
    }

    fn active_orchestrator(&self) -> Option<Arc<ViewerSessionOrchestrator>> {
        self.active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|s| Arc::clone(&s.orchestrator))
    }
}

impl Drop for MobileEngine {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn build_stats(
    orchestrator: &ViewerSessionOrchestrator,
    rx_frames: &AtomicU64,
    last_error: &Mutex<Option<String>>,
) -> MobileSessionStats {
    let snap = orchestrator.snapshot();
    let transport_stats = orchestrator
        .active_transport()
        .map(|t| t.stats())
        .unwrap_or_default();

    let (video_width, video_height, codec) = match snap.negotiated.as_ref() {
        Some(neg) => (
            neg.width,
            neg.height,
            match WireVideoCodec::from_domain(neg.selected_codec) {
                WireVideoCodec::H264 => "H.264".to_owned(),
                WireVideoCodec::Hevc => "HEVC".to_owned(),
                WireVideoCodec::Av1 => "AV1".to_owned(),
            },
        ),
        None => (0, 0, String::new()),
    };

    let path_kind = match transport_stats.path_kind {
        TransportPathKind::DirectLan => "LAN 直连",
        TransportPathKind::DirectWan => "P2P 直连",
        TransportPathKind::Relay => "加密中继",
        TransportPathKind::Connecting => "探测中",
    };

    let phase = match snap.phase {
        SessionPhase::Idle => "idle",
        SessionPhase::ResolvingPeer => "resolving",
        SessionPhase::ConnectingTransport => "connecting",
        SessionPhase::Authenticating => "authenticating",
        SessionPhase::NegotiatingStream => "negotiating",
        SessionPhase::Streaming => "streaming",
        SessionPhase::Reconnecting { .. } => "reconnecting",
        SessionPhase::Disconnecting => "disconnecting",
        SessionPhase::Closed => "closed",
        SessionPhase::Failed => "failed",
    };

    MobileSessionStats {
        phase: phase.to_owned(),
        connected: snap.phase == SessionPhase::Streaming,
        path_kind: path_kind.to_owned(),
        rtt_ms: transport_stats.rtt_ms,
        packet_loss_pct: transport_stats.packet_loss_pct,
        rx_bitrate_kbps: transport_stats.rx_bitrate_kbps,
        rx_frames: rx_frames.load(Ordering::Relaxed),
        video_width,
        video_height,
        codec,
        remote_host_name: snap.remote_host_name,
        last_error: snap
            .last_error
            .or_else(|| last_error.lock().unwrap_or_else(|p| p.into_inner()).clone()),
    }
}
