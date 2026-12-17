//! `nndesk-desktop` 侧本地回环认证 MCP IPC 业务处理器。
//!
//! 将 `nndesk-mcp.exe` 的安全工具调用真正桥接到运行中的 `DesktopRuntime`：
//! - `ListDevices`：读取实时设备簿与活跃会话数（零凭据暴露）；
//! - `GetUuEngineStatus` / `SetUuEngineMode`：读取或热切换真实 `settings.uu_engine` 及活跃会话遥测；
//! - `CaptureSnapshot`：从活跃 `LiveViewerSession` 的 `last_frame_snapshot()` 计算真实 `dhash64` 与分辨率；
//! - `InputClick`：通过 `PeerTransport` 向远端发送真实坐标移动 + 按下/抬起事件（受 `HumanPauseTracker` 熔断门禁）；
//! - `TerminalExec`：在受控隔离模式下执行受限诊断/终端指令。

use std::{
    sync::{Arc, Weak},
    time::Duration,
};

use nndesk_application::ports::{media::PixelFormat, storage::SettingsStore};
use nndesk_domain::{
    DeviceStatus, McpBridgeDeviceSummary, McpBridgeOp, McpBridgeResponse, McpBridgeRole,
    UuEngineTelemetry,
};
use nndesk_infrastructure::{
    HumanPauseTracker, McpBridgeHandler, capture_local_screen_snapshot, compute_dhash64_pixels,
    encode_bytes_base64, encode_pixels_to_thumbnail_png, inspect_foreground_ui_tree,
};
use nndesk_protocol::{
    BulkChannelKind, BulkFrame, ControlMessage, DatagramPacket, KeyState, ModifierFlags,
    MouseButton, NormalizedCoord, ReliableInputEvent, RemoteTerminalFrame,
};

use crate::{runtime::DesktopRuntime, viewer_session::LiveViewerSession};

/// 绑定到 `DesktopRuntime` 弱引用的 MCP IPC 处理器（避免 `Arc` 循环引用阻碍优雅关闭）。
pub struct DesktopMcpBridgeHandler {
    runtime: Weak<DesktopRuntime>,
    human_pause: Arc<HumanPauseTracker>,
}

impl DesktopMcpBridgeHandler {
    pub fn new(runtime: Weak<DesktopRuntime>, human_pause: Arc<HumanPauseTracker>) -> Self {
        Self {
            runtime,
            human_pause,
        }
    }

    fn find_session(&self, rt: &DesktopRuntime, device_id: &str) -> Option<Arc<LiveViewerSession>> {
        let sessions = rt.viewer_sessions.lock().unwrap_or_else(|p| p.into_inner());
        sessions
            .iter()
            .rev()
            .find(|s| {
                let snap = s.snapshot();
                !snap.phase.is_terminal()
                    && (s
                        .device_id()
                        .map(|id| id.0.to_string() == device_id)
                        .unwrap_or(false)
                        || s.effective_device_id().0.to_string() == device_id
                        || s.session_id().0.to_string() == device_id
                        || snap.target_endpoint.as_str() == device_id
                        || s.device_name().eq_ignore_ascii_case(device_id))
            })
            .cloned()
            .or_else(|| {
                if device_id == "active" || device_id == "default" {
                    sessions
                        .iter()
                        .rev()
                        .find(|s| !s.snapshot().phase.is_terminal())
                        .cloned()
                } else {
                    None
                }
            })
    }
}

impl McpBridgeHandler for DesktopMcpBridgeHandler {
    fn role(&self) -> McpBridgeRole {
        McpBridgeRole::Desktop
    }

    fn handle(&self, op: McpBridgeOp) -> McpBridgeResponse {
        let Some(rt) = self.runtime.upgrade() else {
            return McpBridgeResponse::Error {
                code: "RUNTIME_STOPPED".to_owned(),
                message: "nndesk-desktop 运行时已关闭".to_owned(),
            };
        };

        match op {
            McpBridgeOp::Ping => McpBridgeResponse::Pong {
                role: McpBridgeRole::Desktop,
                pid: std::process::id(),
            },
            McpBridgeOp::GetHumanInputState => McpBridgeResponse::HumanInputState {
                paused_by_human: self.human_pause.is_paused(),
                last_human_input_ms: self.human_pause.last_human_input_ms(),
                authorized_mode: self.human_pause.authorized_mode(),
            },
            McpBridgeOp::ListDevices => {
                let devices = rt
                    .cached_devices
                    .read()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                let sessions = rt.viewer_sessions.lock().unwrap_or_else(|p| p.into_inner());
                let mut seen_endpoints: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                let mut summaries: Vec<McpBridgeDeviceSummary> = devices
                    .into_iter()
                    .map(|d| {
                        seen_endpoints.insert(d.endpoint_id.as_str().to_owned());
                        let active_sessions = sessions
                            .iter()
                            .filter(|s| {
                                !s.snapshot().phase.is_terminal()
                                    && (s.device_id() == Some(d.id)
                                        || s.snapshot().target_endpoint == d.endpoint_id)
                            })
                            .count();
                        McpBridgeDeviceSummary {
                            device_id: d.id.0.to_string(),
                            name: d.name,
                            os: format!("{:?}", d.os),
                            online: d.status == DeviceStatus::Online || active_sessions > 0,
                            active_sessions,
                        }
                    })
                    .collect();
                // 同步附加局域网发现的在线邻居，便于巡检 Agent 直接发现并调用 remote_connect_device
                if let Some(ref mdns) = rt.lan_discovery {
                    for peer in mdns.discovered_peers_at(std::time::Instant::now()) {
                        let ep = peer.endpoint_id.as_str().to_owned();
                        if seen_endpoints.insert(ep.clone()) {
                            let active_sessions = sessions
                                .iter()
                                .filter(|s| {
                                    !s.snapshot().phase.is_terminal()
                                        && s.snapshot().target_endpoint.as_str() == ep
                                })
                                .count();
                            summaries.push(McpBridgeDeviceSummary {
                                device_id: ep,
                                name: peer.device_name,
                                os: format!("{:?}", peer.os),
                                online: true,
                                active_sessions,
                            });
                        }
                    }
                }
                McpBridgeResponse::Devices { devices: summaries }
            }
            McpBridgeOp::GetUuEngineStatus => {
                let cfg = rt
                    .cached_settings
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .uu_engine
                    .clone();
                let live_tele = rt
                    .viewer_sessions
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .first()
                    .map(|s| s.snapshot().telemetry.uu_engine)
                    .unwrap_or_else(|| UuEngineTelemetry {
                        enabled: cfg.is_uu_link_active(),
                        link_mode: cfg.effective_link_mode(),
                        active_count: cfg.active_algorithm_count(),
                        ..UuEngineTelemetry::default()
                    });
                McpBridgeResponse::UuStatus {
                    config: cfg,
                    telemetry: live_tele,
                }
            }
            McpBridgeOp::SetUuEngineMode { link_mode, preset } => {
                let updated = {
                    let mut guard = rt.cached_settings();
                    if let Some(p) = preset {
                        guard.uu_engine.apply_preset(p);
                    }
                    guard.uu_engine.link_mode = link_mode;
                    if matches!(
                        link_mode,
                        nndesk_domain::LinkAlgorithmMode::UuEnhanced
                            | nndesk_domain::LinkAlgorithmMode::FakeTcpStealth
                    ) {
                        guard.uu_engine.enabled = true;
                        if link_mode == nndesk_domain::LinkAlgorithmMode::FakeTcpStealth {
                            guard.uu_engine.ensure_faketcp_defaults();
                        }
                    }
                    guard
                };
                rt.update_cached_settings(updated.clone());
                let store = Arc::clone(&rt.settings_store);
                let to_save = updated.clone();
                rt.runtime_handle.spawn(async move {
                    let _ = store
                        .save_if_revision_matches(&to_save, to_save.revision)
                        .await;
                });
                let tele = UuEngineTelemetry {
                    enabled: updated.uu_engine.is_uu_link_active(),
                    link_mode: updated.uu_engine.effective_link_mode(),
                    active_count: updated.uu_engine.active_algorithm_count(),
                    ..UuEngineTelemetry::default()
                };
                McpBridgeResponse::UuStatus {
                    config: updated.fork.uu_engine,
                    telemetry: tele,
                }
            }
            McpBridgeOp::CaptureSnapshot {
                device_id,
                include_image_base64,
            } => {
                if let Some(session) = self.find_session(&rt, &device_id)
                    && let Some(frame) = session.last_frame_snapshot()
                {
                    let is_bgra = matches!(frame.pixel_format, PixelFormat::Bgra8);
                    let dhash64 =
                        compute_dhash64_pixels(&frame.data, frame.width, frame.height, is_bgra);
                    let png_base64 = if include_image_base64 {
                        encode_pixels_to_thumbnail_png(
                            &frame.data,
                            frame.width,
                            frame.height,
                            is_bgra,
                            960,
                        )
                        .ok()
                        .map(|(_, _, png)| encode_bytes_base64(&png))
                    } else {
                        None
                    };
                    return McpBridgeResponse::Snapshot {
                        device_id,
                        width: frame.width,
                        height: frame.height,
                        dhash64,
                        frame_age_ms: 0,
                        paused_by_human: self.human_pause.is_paused(),
                        display_label: format!(
                            "display-{}",
                            session.snapshot().active_display_id.unwrap_or(0)
                        ),
                        png_base64,
                    };
                }
                if device_id == "local" || device_id == "self" {
                    match capture_local_screen_snapshot(960) {
                        Ok((width, height, dhash64, png_opt)) => {
                            let png_base64 = if include_image_base64 {
                                png_opt.map(|p| encode_bytes_base64(&p))
                            } else {
                                None
                            };
                            return McpBridgeResponse::Snapshot {
                                device_id,
                                width,
                                height,
                                dhash64,
                                frame_age_ms: 0,
                                paused_by_human: self.human_pause.is_paused(),
                                display_label: "local-primary".to_owned(),
                                png_base64,
                            };
                        }
                        Err(err) => {
                            return McpBridgeResponse::Error {
                                code: "CAPTURE_FAILED".to_owned(),
                                message: err,
                            };
                        }
                    }
                }
                McpBridgeResponse::Error {
                    code: "SESSION_NOT_FOUND".to_owned(),
                    message: format!(
                        "未找到设备 `{device_id}` 的活跃远控会话（可传 `local` 测试本机）"
                    ),
                }
            }
            McpBridgeOp::InspectUiTree {
                device_id,
                max_nodes,
            } => {
                if device_id == "local" || device_id == "self" {
                    let (window_title, screen_width, screen_height, nodes) =
                        inspect_foreground_ui_tree(max_nodes);
                    return McpBridgeResponse::UiTree {
                        window_title,
                        screen_width,
                        screen_height,
                        nodes,
                    };
                }
                let Some(session) = self.find_session(&rt, &device_id) else {
                    return McpBridgeResponse::Error {
                        code: "SESSION_NOT_FOUND".to_owned(),
                        message: format!(
                            "未找到设备 `{device_id}` 的活跃远控会话（可传 `local` 检查本机）"
                        ),
                    };
                };
                match rt
                    .runtime_handle
                    .block_on(session.request_remote_ui_tree(max_nodes, Duration::from_secs(4)))
                {
                    Ok((window_title, screen_width, screen_height, nodes)) => {
                        McpBridgeResponse::UiTree {
                            window_title,
                            screen_width,
                            screen_height,
                            nodes,
                        }
                    }
                    Err(message) => McpBridgeResponse::Error {
                        code: "REMOTE_UI_TREE_FAILED".to_owned(),
                        message,
                    },
                }
            }
            McpBridgeOp::InputClick {
                device_id,
                x_norm,
                y_norm,
                button,
            } => {
                if self.human_pause.is_paused() {
                    return McpBridgeResponse::Error {
                        code: "HUMAN_PAUSED".to_owned(),
                        message: "检测到本地人工接管，已阻断 AI 鼠标点击".to_owned(),
                    };
                }
                if self.human_pause.authorized_mode() != nndesk_domain::McpControlLevel::Operate {
                    return McpBridgeResponse::Error {
                        code: "CONTROL_MODE_DENIED".to_owned(),
                        message: "当前 MCP 授权等级低于「全控协助」，已拒绝鼠标点击".to_owned(),
                    };
                }
                let Some(session) = self.find_session(&rt, &device_id) else {
                    return McpBridgeResponse::Error {
                        code: "SESSION_NOT_FOUND".to_owned(),
                        message: format!("未找到设备 `{device_id}` 的活跃远控会话"),
                    };
                };
                let Some(transport) = session.active_transport() else {
                    return McpBridgeResponse::Error {
                        code: "TRANSPORT_DISCONNECTED".to_owned(),
                        message: "远控会话传输通道尚未就绪".to_owned(),
                    };
                };
                let display_id = session.snapshot().active_display_id.unwrap_or(0);
                let mouse_btn = match button {
                    1 => MouseButton::Right,
                    2 => MouseButton::Middle,
                    _ => MouseButton::Left,
                };
                let pos = Some(NormalizedCoord {
                    x: x_norm,
                    y: y_norm,
                });
                let res = rt.runtime_handle.block_on(async move {
                    let _ = transport
                        .send_datagram(&DatagramPacket::MouseMove {
                            seq: 0,
                            display_id,
                            x_norm,
                            y_norm,
                        })
                        .await;
                    transport
                        .send_control(&ControlMessage::InputReliable(
                            ReliableInputEvent::MouseButton {
                                button: mouse_btn,
                                state: KeyState::Pressed,
                                display_id,
                                pos,
                            },
                        ))
                        .await?;
                    transport
                        .send_control(&ControlMessage::InputReliable(
                            ReliableInputEvent::MouseButton {
                                button: mouse_btn,
                                state: KeyState::Released,
                                display_id,
                                pos,
                            },
                        ))
                        .await
                });
                match res {
                    Ok(()) => McpBridgeResponse::Ack {
                        message: format!(
                            "已通过活跃会话向 display={display_id} 注入点击 ({x_norm}, {y_norm})"
                        ),
                    },
                    Err(err) => McpBridgeResponse::Error {
                        code: "INJECT_FAILED".to_owned(),
                        message: err.to_string(),
                    },
                }
            }
            McpBridgeOp::InputType { device_id, text } => {
                if self.human_pause.is_paused() {
                    return McpBridgeResponse::Error {
                        code: "HUMAN_PAUSED".to_owned(),
                        message: "检测到本地人工接管，已阻断 AI 文本输入".to_owned(),
                    };
                }
                if self.human_pause.authorized_mode() != nndesk_domain::McpControlLevel::Operate {
                    return McpBridgeResponse::Error {
                        code: "CONTROL_MODE_DENIED".to_owned(),
                        message: "当前 MCP 授权等级低于「全控协助」，已拒绝文本注入".to_owned(),
                    };
                }
                let Some(session) = self.find_session(&rt, &device_id) else {
                    return McpBridgeResponse::Error {
                        code: "SESSION_NOT_FOUND".to_owned(),
                        message: format!("未找到设备 `{device_id}` 的活跃远控会话"),
                    };
                };
                let Some(transport) = session.active_transport() else {
                    return McpBridgeResponse::Error {
                        code: "TRANSPORT_DISCONNECTED".to_owned(),
                        message: "远控会话传输通道尚未就绪".to_owned(),
                    };
                };
                let res = rt.runtime_handle.block_on(async move {
                    transport
                        .send_control(&ControlMessage::InputReliable(
                            ReliableInputEvent::UnicodeText { text },
                        ))
                        .await
                });
                match res {
                    Ok(()) => McpBridgeResponse::Ack {
                        message: "已注入远端 Unicode 文本输入".to_owned(),
                    },
                    Err(err) => McpBridgeResponse::Error {
                        code: "INJECT_FAILED".to_owned(),
                        message: err.to_string(),
                    },
                }
            }
            McpBridgeOp::InputKey {
                device_id,
                key,
                modifiers,
            } => {
                if self.human_pause.is_paused() {
                    return McpBridgeResponse::Error {
                        code: "HUMAN_PAUSED".to_owned(),
                        message: "检测到本地人工接管，已阻断 AI 键盘注入".to_owned(),
                    };
                }
                if self.human_pause.authorized_mode() != nndesk_domain::McpControlLevel::Operate {
                    return McpBridgeResponse::Error {
                        code: "CONTROL_MODE_DENIED".to_owned(),
                        message: "当前 MCP 授权等级低于「全控协助」，已拒绝键盘注入".to_owned(),
                    };
                }
                let Some(session) = self.find_session(&rt, &device_id) else {
                    return McpBridgeResponse::Error {
                        code: "SESSION_NOT_FOUND".to_owned(),
                        message: format!("未找到设备 `{device_id}` 的活跃远控会话"),
                    };
                };
                let Some(transport) = session.active_transport() else {
                    return McpBridgeResponse::Error {
                        code: "TRANSPORT_DISCONNECTED".to_owned(),
                        message: "远控会话传输通道尚未就绪".to_owned(),
                    };
                };
                let Some((scancode, hid_usage)) = map_mcp_key_to_scancode(&key) else {
                    return McpBridgeResponse::Error {
                        code: "UNKNOWN_KEY".to_owned(),
                        message: format!("不支持的键名 `{key}`"),
                    };
                };
                let mod_flags = parse_mcp_modifiers(&modifiers);
                let res = rt.runtime_handle.block_on(async move {
                    transport
                        .send_control(&ControlMessage::InputReliable(ReliableInputEvent::Key {
                            scancode,
                            hid_usage: Some(hid_usage),
                            state: KeyState::Pressed,
                            modifiers: mod_flags,
                        }))
                        .await?;
                    transport
                        .send_control(&ControlMessage::InputReliable(ReliableInputEvent::Key {
                            scancode,
                            hid_usage: Some(hid_usage),
                            state: KeyState::Released,
                            modifiers: mod_flags,
                        }))
                        .await
                });
                match res {
                    Ok(()) => McpBridgeResponse::Ack {
                        message: format!("已注入按键 `{key}`"),
                    },
                    Err(err) => McpBridgeResponse::Error {
                        code: "INJECT_FAILED".to_owned(),
                        message: err.to_string(),
                    },
                }
            }
            McpBridgeOp::InputScroll {
                device_id,
                x_norm,
                y_norm,
                delta_x,
                delta_y,
            } => {
                if self.human_pause.is_paused() {
                    return McpBridgeResponse::Error {
                        code: "HUMAN_PAUSED".to_owned(),
                        message: "检测到本地人工接管，已阻断 AI 滚轮操作".to_owned(),
                    };
                }
                if self.human_pause.authorized_mode() != nndesk_domain::McpControlLevel::Operate {
                    return McpBridgeResponse::Error {
                        code: "CONTROL_MODE_DENIED".to_owned(),
                        message: "当前 MCP 授权等级低于「全控协助」，已拒绝滚轮注入".to_owned(),
                    };
                }
                let Some(session) = self.find_session(&rt, &device_id) else {
                    return McpBridgeResponse::Error {
                        code: "SESSION_NOT_FOUND".to_owned(),
                        message: format!("未找到设备 `{device_id}` 的活跃远控会话"),
                    };
                };
                let Some(transport) = session.active_transport() else {
                    return McpBridgeResponse::Error {
                        code: "TRANSPORT_DISCONNECTED".to_owned(),
                        message: "远控会话传输通道尚未就绪".to_owned(),
                    };
                };
                let display_id = session.snapshot().active_display_id.unwrap_or(0);
                let res = rt.runtime_handle.block_on(async move {
                    let _ = transport
                        .send_datagram(&DatagramPacket::MouseMove {
                            seq: 0,
                            display_id,
                            x_norm,
                            y_norm,
                        })
                        .await;
                    transport
                        .send_control(&ControlMessage::InputReliable(
                            ReliableInputEvent::MouseWheel {
                                delta_x,
                                delta_y,
                                high_resolution: false,
                            },
                        ))
                        .await
                });
                match res {
                    Ok(()) => McpBridgeResponse::Ack {
                        message: format!("已注入滚轮 ({delta_x}, {delta_y})"),
                    },
                    Err(err) => McpBridgeResponse::Error {
                        code: "INJECT_FAILED".to_owned(),
                        message: err.to_string(),
                    },
                }
            }
            McpBridgeOp::InputDrag {
                device_id,
                start_x_norm,
                start_y_norm,
                end_x_norm,
                end_y_norm,
                button,
            } => {
                if self.human_pause.is_paused() {
                    return McpBridgeResponse::Error {
                        code: "HUMAN_PAUSED".to_owned(),
                        message: "检测到本地人工接管，已阻断 AI 拖拽操作".to_owned(),
                    };
                }
                if self.human_pause.authorized_mode() != nndesk_domain::McpControlLevel::Operate {
                    return McpBridgeResponse::Error {
                        code: "CONTROL_MODE_DENIED".to_owned(),
                        message: "当前 MCP 授权等级低于「全控协助」，已拒绝拖拽注入".to_owned(),
                    };
                }
                let Some(session) = self.find_session(&rt, &device_id) else {
                    return McpBridgeResponse::Error {
                        code: "SESSION_NOT_FOUND".to_owned(),
                        message: format!("未找到设备 `{device_id}` 的活跃远控会话"),
                    };
                };
                let Some(transport) = session.active_transport() else {
                    return McpBridgeResponse::Error {
                        code: "TRANSPORT_DISCONNECTED".to_owned(),
                        message: "远控会话传输通道尚未就绪".to_owned(),
                    };
                };
                let display_id = session.snapshot().active_display_id.unwrap_or(0);
                let mouse_btn = match button {
                    1 => MouseButton::Right,
                    2 => MouseButton::Middle,
                    _ => MouseButton::Left,
                };
                let start_pos = Some(NormalizedCoord {
                    x: start_x_norm,
                    y: start_y_norm,
                });
                let end_pos = Some(NormalizedCoord {
                    x: end_x_norm,
                    y: end_y_norm,
                });
                let res = rt.runtime_handle.block_on(async move {
                    let _ = transport
                        .send_datagram(&DatagramPacket::MouseMove {
                            seq: 0,
                            display_id,
                            x_norm: start_x_norm,
                            y_norm: start_y_norm,
                        })
                        .await;
                    transport
                        .send_control(&ControlMessage::InputReliable(
                            ReliableInputEvent::MouseButton {
                                button: mouse_btn,
                                state: KeyState::Pressed,
                                display_id,
                                pos: start_pos,
                            },
                        ))
                        .await?;
                    for step in 1..=6u32 {
                        let t = step as f64 / 6.0;
                        let ix = (f64::from(start_x_norm)
                            + (f64::from(end_x_norm) - f64::from(start_x_norm)) * t)
                            .round() as u16;
                        let iy = (f64::from(start_y_norm)
                            + (f64::from(end_y_norm) - f64::from(start_y_norm)) * t)
                            .round() as u16;
                        let _ = transport
                            .send_datagram(&DatagramPacket::MouseMove {
                                seq: step,
                                display_id,
                                x_norm: ix,
                                y_norm: iy,
                            })
                            .await;
                        tokio::time::sleep(Duration::from_millis(12)).await;
                    }
                    transport
                        .send_control(&ControlMessage::InputReliable(
                            ReliableInputEvent::MouseButton {
                                button: mouse_btn,
                                state: KeyState::Released,
                                display_id,
                                pos: end_pos,
                            },
                        ))
                        .await
                });
                match res {
                    Ok(()) => McpBridgeResponse::Ack {
                        message: format!(
                            "已注入拖拽 ({start_x_norm},{start_y_norm}) -> ({end_x_norm},{end_y_norm})"
                        ),
                    },
                    Err(err) => McpBridgeResponse::Error {
                        code: "INJECT_FAILED".to_owned(),
                        message: err.to_string(),
                    },
                }
            }
            McpBridgeOp::TerminalExec { device_id, command } => {
                if self.human_pause.is_paused() {
                    return McpBridgeResponse::Error {
                        code: "HUMAN_PAUSED".to_owned(),
                        message: "检测到本地人工接管，已阻断 AI 终端命令".to_owned(),
                    };
                }
                if self.human_pause.authorized_mode() == nndesk_domain::McpControlLevel::View {
                    return McpBridgeResponse::Error {
                        code: "CONTROL_MODE_DENIED".to_owned(),
                        message: "当前处于「只读观察」模式，请在桌面端底部 AI 安全条切换至「后台终端」或「全控协助」".to_owned(),
                    };
                }
                let trimmed = command.trim();
                if trimmed.is_empty() || trimmed.len() > 2048 {
                    return McpBridgeResponse::Error {
                        code: "INVALID_COMMAND".to_owned(),
                        message: "终端命令为空或超过 2048 字符上限".to_owned(),
                    };
                }
                if device_id == "local" || device_id == "self" {
                    return run_bounded_local_shell(trimmed);
                }
                let Some(session) = self.find_session(&rt, &device_id) else {
                    return McpBridgeResponse::Error {
                        code: "SESSION_NOT_FOUND".to_owned(),
                        message: format!("未找到设备 `{device_id}` 的活跃远控会话"),
                    };
                };
                let Some(transport) = session.active_transport() else {
                    return McpBridgeResponse::Error {
                        code: "TRANSPORT_DISCONNECTED".to_owned(),
                        message: "远控会话传输通道尚未就绪".to_owned(),
                    };
                };
                let cmd_owned = trimmed.to_owned();
                rt.runtime_handle
                    .block_on(run_remote_pty_command(transport, cmd_owned))
            }
            McpBridgeOp::ConnectDevice {
                device_id,
                wait_ready_ms,
                headless,
            } => {
                if self.human_pause.is_paused() {
                    return McpBridgeResponse::Error {
                        code: "HUMAN_PAUSED".to_owned(),
                        message: "检测到本地人工接管，已阻断 AI 自动连接设备".to_owned(),
                    };
                }
                if self.human_pause.authorized_mode() == nndesk_domain::McpControlLevel::View {
                    return McpBridgeResponse::Error {
                        code: "CONTROL_MODE_DENIED".to_owned(),
                        message: "当前处于「只读观察」模式，请切至「后台终端」或「全控协助」后再让 AI 连接设备".to_owned(),
                    };
                }
                let needle = device_id.trim();
                if let Some(existing) = self.find_session(&rt, needle)
                    && !existing.snapshot().phase.is_terminal()
                    && existing.active_transport().is_some()
                {
                    let (has_frame, w, h) = existing
                        .last_frame_snapshot()
                        .map(|f| (true, f.width, f.height))
                        .unwrap_or((false, 0, 0));
                    return McpBridgeResponse::SessionConnected {
                        device_id: existing.effective_device_id().0.to_string(),
                        session_id: existing.session_id().0.to_string(),
                        already_connected: true,
                        has_frame,
                        width: w,
                        height: h,
                    };
                }

                // 严格限定仅允许连接「我的设备」已保存设备或局域网发现邻居，零凭据传递
                let saved_match = rt.cached_devices().into_iter().find(|d| {
                    d.id.0.to_string() == needle
                        || d.endpoint_id.as_str() == needle
                        || d.name.eq_ignore_ascii_case(needle)
                });
                let (req_device_id, target_input) = if let Some(dev) = saved_match {
                    (Some(dev.id), dev.endpoint_id.as_str().to_owned())
                } else if let Some(peer) = rt.lan_discovery.as_ref().and_then(|mdns| {
                    mdns.discovered_peers_at(std::time::Instant::now())
                        .into_iter()
                        .find(|p| {
                            p.endpoint_id.as_str() == needle
                                || p.device_name.eq_ignore_ascii_case(needle)
                        })
                }) {
                    (None, peer.endpoint_id.as_str().to_owned())
                } else {
                    return McpBridgeResponse::Error {
                        code: "DEVICE_NOT_FOUND".to_owned(),
                        message: format!(
                            "未在已保存设备或局域网在线邻居中找到 `{needle}`（MCP 仅允许免凭据连接受信任/局域网设备）"
                        ),
                    };
                };

                let access_mode = if self.human_pause.authorized_mode()
                    == nndesk_domain::McpControlLevel::Operate
                {
                    nndesk_domain::AccessMode::FullControl
                } else {
                    nndesk_domain::AccessMode::ViewOnly
                };
                let launch_req = nndesk_ui::SessionLaunchRequest {
                    device_id: req_device_id,
                    target_input,
                    credential: None,
                    access_mode,
                    profile: rt.cached_settings().default_profile,
                    preferred_display_id: None,
                };
                let session_res = if headless {
                    rt.launch_viewer_session_headless(launch_req)
                } else {
                    rt.launch_viewer_session(launch_req)
                };
                let session = match session_res {
                    Ok(s) => s,
                    Err(err) => {
                        return McpBridgeResponse::Error {
                            code: "CONNECT_FAILED".to_owned(),
                            message: format!("发起远控会话失败：{err}"),
                        };
                    }
                };
                let wait_ms = wait_ready_ms.clamp(1_000, 15_000);
                let deadline = std::time::Instant::now() + Duration::from_millis(u64::from(wait_ms));
                while std::time::Instant::now() < deadline {
                    let snap = session.snapshot();
                    if snap.phase.is_terminal() {
                        let reason = snap
                            .last_error
                            .unwrap_or_else(|| "会话建链失败或被远端拒绝".to_owned());
                        return McpBridgeResponse::Error {
                            code: "CONNECT_FAILED".to_owned(),
                            message: reason,
                        };
                    }
                    if session.active_transport().is_some()
                        && let Some(frame) = session.last_frame_snapshot()
                    {
                        return McpBridgeResponse::SessionConnected {
                            device_id: session.effective_device_id().0.to_string(),
                            session_id: session.session_id().0.to_string(),
                            already_connected: false,
                            has_frame: true,
                            width: frame.width,
                            height: frame.height,
                        };
                    }
                    std::thread::sleep(Duration::from_millis(120));
                }
                let (has_frame, w, h) = session
                    .last_frame_snapshot()
                    .map(|f| (true, f.width, f.height))
                    .unwrap_or((false, 0, 0));
                if session.active_transport().is_some() {
                    McpBridgeResponse::SessionConnected {
                        device_id: session.effective_device_id().0.to_string(),
                        session_id: session.session_id().0.to_string(),
                        already_connected: false,
                        has_frame,
                        width: w,
                        height: h,
                    }
                } else {
                    McpBridgeResponse::Error {
                        code: "CONNECT_TIMEOUT".to_owned(),
                        message: format!("等待设备 `{needle}` 建链就绪超时（{wait_ms}ms）"),
                    }
                }
            }
            McpBridgeOp::DisconnectDevice { device_id } => {
                if self.human_pause.is_paused() {
                    return McpBridgeResponse::Error {
                        code: "HUMAN_PAUSED".to_owned(),
                        message: "检测到本地人工接管，已阻断 AI 断开会话".to_owned(),
                    };
                }
                if self.human_pause.authorized_mode() == nndesk_domain::McpControlLevel::View {
                    return McpBridgeResponse::Error {
                        code: "CONTROL_MODE_DENIED".to_owned(),
                        message: "当前处于「只读观察」模式，无权断开会话".to_owned(),
                    };
                }
                let Some(session) = self.find_session(&rt, device_id.trim()) else {
                    return McpBridgeResponse::Error {
                        code: "SESSION_NOT_FOUND".to_owned(),
                        message: format!("未找到设备 `{device_id}` 的活跃远控会话"),
                    };
                };
                let sid = session.session_id();
                let deadline = nndesk_application::ShutdownDeadline::from_timeout(
                    Duration::from_secs(3),
                );
                let _ = rt
                    .runtime_handle
                    .block_on(session.disconnect_and_stop("mcp inspect disconnect", deadline));
                rt.remove_viewer_session(sid);
                McpBridgeResponse::Ack {
                    message: format!("已断开设备 `{device_id}` 的巡检会话"),
                }
            }
            McpBridgeOp::SaveScreenshot {
                device_id,
                file_name,
                subdir,
            } => {
                if self.human_pause.is_paused() {
                    return McpBridgeResponse::Error {
                        code: "HUMAN_PAUSED".to_owned(),
                        message: "检测到本地人工接管，已阻断 AI 截图落盘".to_owned(),
                    };
                }
                save_mcp_fullres_screenshot(
                    &rt,
                    self.find_session(&rt, device_id.trim()),
                    device_id.trim(),
                    file_name.as_deref(),
                    subdir.as_deref(),
                )
            }
            McpBridgeOp::GenerateInspectionReport {
                title,
                summary,
                format,
                subdir,
                items,
            } => {
                if self.human_pause.is_paused() {
                    return McpBridgeResponse::Error {
                        code: "HUMAN_PAUSED".to_owned(),
                        message: "检测到本地人工接管，已阻断 AI 生成巡检报告".to_owned(),
                    };
                }
                generate_mcp_inspection_report(
                    &rt,
                    &title,
                    summary.as_deref(),
                    &format,
                    subdir.as_deref(),
                    &items,
                )
            }
        }
    }
}

pub(crate) fn parse_mcp_modifiers(mods: &[String]) -> ModifierFlags {
    let mut flags = ModifierFlags::default();
    for m in mods {
        match m.trim().to_ascii_lowercase().as_str() {
            "shift" => flags = flags.with(ModifierFlags::SHIFT),
            "ctrl" | "control" => flags = flags.with(ModifierFlags::CTRL),
            "alt" | "option" => flags = flags.with(ModifierFlags::ALT),
            "meta" | "win" | "cmd" | "super" => flags = flags.with(ModifierFlags::META),
            _ => {}
        }
    }
    flags
}

pub(crate) fn map_mcp_key_to_scancode(key: &str) -> Option<(u32, u16)> {
    match key.trim().to_ascii_lowercase().as_str() {
        "enter" | "return" => Some((0x1C, 0x28)),
        "esc" | "escape" => Some((0x01, 0x29)),
        "backspace" => Some((0x0E, 0x2A)),
        "tab" => Some((0x0F, 0x2B)),
        "space" | " " => Some((0x39, 0x2C)),
        "delete" | "del" => Some((0xE053, 0x4C)),
        "up" | "arrowup" => Some((0xE048, 0x52)),
        "down" | "arrowdown" => Some((0xE050, 0x51)),
        "left" | "arrowleft" => Some((0xE04B, 0x50)),
        "right" | "arrowright" => Some((0xE04D, 0x4F)),
        "home" => Some((0xE047, 0x4A)),
        "end" => Some((0xE04F, 0x4D)),
        "pageup" => Some((0xE049, 0x4B)),
        "pagedown" => Some((0xE051, 0x4E)),
        "f1" => Some((0x3B, 0x3A)),
        "f2" => Some((0x3C, 0x3B)),
        "f3" => Some((0x3D, 0x3C)),
        "f4" => Some((0x3E, 0x3D)),
        "f5" => Some((0x3F, 0x3E)),
        "f6" => Some((0x40, 0x3F)),
        "f7" => Some((0x41, 0x40)),
        "f8" => Some((0x42, 0x41)),
        "f9" => Some((0x43, 0x42)),
        "f10" => Some((0x44, 0x43)),
        "f11" => Some((0x57, 0x44)),
        "f12" => Some((0x58, 0x45)),
        "a" => Some((0x1E, 0x04)),
        "b" => Some((0x30, 0x05)),
        "c" => Some((0x2E, 0x06)),
        "d" => Some((0x20, 0x07)),
        "e" => Some((0x12, 0x08)),
        "f" => Some((0x21, 0x09)),
        "g" => Some((0x22, 0x0A)),
        "h" => Some((0x23, 0x0B)),
        "i" => Some((0x17, 0x0C)),
        "j" => Some((0x24, 0x0D)),
        "k" => Some((0x25, 0x0E)),
        "l" => Some((0x26, 0x0F)),
        "m" => Some((0x32, 0x10)),
        "n" => Some((0x31, 0x11)),
        "o" => Some((0x18, 0x12)),
        "p" => Some((0x19, 0x13)),
        "q" => Some((0x10, 0x14)),
        "r" => Some((0x13, 0x15)),
        "s" => Some((0x1F, 0x16)),
        "t" => Some((0x14, 0x17)),
        "u" => Some((0x16, 0x18)),
        "v" => Some((0x2F, 0x19)),
        "w" => Some((0x11, 0x1A)),
        "x" => Some((0x2D, 0x1B)),
        "y" => Some((0x15, 0x1C)),
        "z" => Some((0x2C, 0x1D)),
        "0" => Some((0x0B, 0x27)),
        "1" => Some((0x02, 0x1E)),
        "2" => Some((0x03, 0x1F)),
        "3" => Some((0x04, 0x20)),
        "4" => Some((0x05, 0x21)),
        "5" => Some((0x06, 0x22)),
        "6" => Some((0x07, 0x23)),
        "7" => Some((0x08, 0x24)),
        "8" => Some((0x09, 0x25)),
        "9" => Some((0x0A, 0x26)),
        _ => None,
    }
}

/// 经由活跃会话 Plane 3 `BulkChannelKind::RemoteTerminal` 免 SSH 远端 PTY 执行有界命令。
async fn run_remote_pty_command(
    transport: Arc<dyn nndesk_application::ports::transport::PeerTransport>,
    command: String,
) -> McpBridgeResponse {
    const MAX_OUT_BYTES: usize = 64 * 1024;
    let stream = match tokio::time::timeout(
        Duration::from_secs(4),
        transport.open_bulk_stream(BulkChannelKind::RemoteTerminal),
    )
    .await
    {
        Ok(Ok(s)) => s,
        Ok(Err(err)) => {
            return McpBridgeResponse::Error {
                code: "REMOTE_PTY_OPEN_FAILED".to_owned(),
                message: format!("打开远端免 SSH PTY 通道失败：{err}"),
            };
        }
        Err(_) => {
            return McpBridgeResponse::Error {
                code: "REMOTE_PTY_TIMEOUT".to_owned(),
                message: "打开远端免 SSH PTY 通道超时".to_owned(),
            };
        }
    };

    let sid = format!("mcp-{}", uuid::Uuid::new_v4().simple());
    if let Err(err) = stream
        .send_frame(&BulkFrame::RemoteTerminal(RemoteTerminalFrame::Open {
            session_id: sid.clone(),
            name: "MCP-Exec".to_owned(),
            shell: None,
            rows: 32,
            cols: 120,
        }))
        .await
    {
        let _ = stream.close().await;
        return McpBridgeResponse::Error {
            code: "REMOTE_PTY_SEND_FAILED".to_owned(),
            message: format!("创建远端 PTY 失败：{err}"),
        };
    }

    let script = format!("{command}\r\nexit\r\n");
    if let Err(err) = stream
        .send_frame(&BulkFrame::RemoteTerminal(RemoteTerminalFrame::Stdin {
            session_id: sid.clone(),
            data: script.into_bytes(),
        }))
        .await
    {
        let _ = stream.close().await;
        return McpBridgeResponse::Error {
            code: "REMOTE_PTY_SEND_FAILED".to_owned(),
            message: format!("写入远端 PTY 命令失败：{err}"),
        };
    }

    let mut out_bytes: Vec<u8> = Vec::new();
    let mut exit_code: i32 = 0;
    let mut stderr = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, stream.recv_frame()).await {
            Ok(Ok(Some(BulkFrame::RemoteTerminal(RemoteTerminalFrame::Stdout {
                session_id,
                data,
                ..
            }))))
                if session_id == sid =>
            {
                let take = (MAX_OUT_BYTES.saturating_sub(out_bytes.len())).min(data.len());
                out_bytes.extend_from_slice(&data[..take]);
                if out_bytes.len() >= MAX_OUT_BYTES {
                    break;
                }
            }
            Ok(Ok(Some(BulkFrame::RemoteTerminal(RemoteTerminalFrame::Exit {
                session_id,
                exit_code: code,
                reason,
            }))))
                if session_id == sid =>
            {
                exit_code = code;
                if let Some(r) = reason {
                    stderr = r;
                }
                break;
            }
            Ok(Ok(Some(_))) => {}
            Ok(Ok(None)) | Ok(Err(_)) | Err(_) => break,
        }
    }
    let _ = stream
        .send_frame(&BulkFrame::RemoteTerminal(RemoteTerminalFrame::Kill {
            session_id: sid,
        }))
        .await;
    let _ = stream.close().await;

    let stdout = String::from_utf8_lossy(&out_bytes).into_owned();
    McpBridgeResponse::TerminalOutput {
        exit_code,
        stdout,
        stderr,
    }
}

fn run_bounded_local_shell(command: &str) -> McpBridgeResponse {
    const MAX_OUT_BYTES: usize = 64 * 1024;
    #[cfg(windows)]
    let output = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("powershell.exe")
            .creation_flags(0x0800_0000)
            .args(["-NoProfile", "-NonInteractive", "-Command", command])
            .output()
    };
    #[cfg(not(windows))]
    let output = std::process::Command::new("/bin/sh")
        .args(["-c", command])
        .output();

    match output {
        Ok(out) => {
            let mut stdout = String::from_utf8_lossy(&out.stdout).into_owned();
            let mut stderr = String::from_utf8_lossy(&out.stderr).into_owned();
            if stdout.len() > MAX_OUT_BYTES {
                stdout.truncate(MAX_OUT_BYTES);
                stdout.push_str("\n...[truncated at 64 KiB]");
            }
            if stderr.len() > MAX_OUT_BYTES {
                stderr.truncate(MAX_OUT_BYTES);
                stderr.push_str("\n...[truncated at 64 KiB]");
            }
            McpBridgeResponse::TerminalOutput {
                exit_code: out.status.code().unwrap_or(-1),
                stdout,
                stderr,
            }
        }
        Err(err) => McpBridgeResponse::Error {
            code: "EXEC_FAILED".to_owned(),
            message: format!("执行终端命令失败：{err}"),
        },
    }
}

/// 严格清洗单级文件名/子目录名，阻断路径穿越（`..`、`/`、`\`、`:`）与非法 Windows 文件名字符。
fn sanitize_mcp_path_segment(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches(".png").trim_end_matches(".PNG");
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
    {
        return Err(format!("非法的截图路径段：`{raw}`（禁止路径分隔符与 `..`）"));
    }
    let clean: String = trimmed
        .chars()
        .map(|ch| {
            if matches!(ch, '<' | '>' | '"' | '|' | '?' | '*') || ch.is_control() {
                '_'
            } else {
                ch
            }
        })
        .take(96)
        .collect();
    if clean.is_empty() {
        return Err("截图文件名为空".to_owned());
    }
    Ok(clean)
}

/// 将远端活跃会话（或本机 `local`）的原分辨率高清无损 PNG 截图安全落盘至 `<data_dir>/mcp_screenshots/`。
fn save_mcp_fullres_screenshot(
    rt: &DesktopRuntime,
    session_opt: Option<Arc<LiveViewerSession>>,
    device_id: &str,
    file_name: Option<&str>,
    subdir: Option<&str>,
) -> McpBridgeResponse {
    let (width, height, dhash64, png_bytes) = if let Some(session) = session_opt
        && let Some(frame) = session.last_frame_snapshot()
    {
        let is_bgra = matches!(frame.pixel_format, PixelFormat::Bgra8);
        let dhash = compute_dhash64_pixels(&frame.data, frame.width, frame.height, is_bgra);
        let mut rgba = vec![0u8; (frame.width as usize) * (frame.height as usize) * 4];
        if is_bgra {
            for (src, dst) in frame
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
            {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = 255;
            }
        } else {
            let copy_len = rgba.len().min(frame.data.len());
            rgba[..copy_len].copy_from_slice(&frame.data[..copy_len]);
        }
        let mut encoded = Vec::with_capacity(256 * 1024);
        let enc = image::codecs::png::PngEncoder::new(&mut encoded);
        if let Err(err) = image::ImageEncoder::write_image(
            enc,
            &rgba,
            frame.width,
            frame.height,
            image::ExtendedColorType::Rgba8,
        ) {
            return McpBridgeResponse::Error {
                code: "ENCODE_PNG_FAILED".to_owned(),
                message: format!("编码原分辨率 PNG 截图失败：{err}"),
            };
        }
        (frame.width, frame.height, dhash, encoded)
    } else if device_id == "local" || device_id == "self" {
        match capture_local_screen_snapshot(4096) {
            Ok((w, h, dhash, Some(png))) => (w, h, dhash, png),
            Ok(_) => {
                return McpBridgeResponse::Error {
                    code: "CAPTURE_FAILED".to_owned(),
                    message: "本机截屏未返回 PNG 字节".to_owned(),
                };
            }
            Err(err) => {
                return McpBridgeResponse::Error {
                    code: "CAPTURE_FAILED".to_owned(),
                    message: err,
                };
            }
        }
    } else {
        return McpBridgeResponse::Error {
            code: "SESSION_NOT_FOUND".to_owned(),
            message: format!("未找到设备 `{device_id}` 的活跃远控会话（请先调用 remote_connect_device 或传 `local`）"),
        };
    };

    let mut out_dir = rt.layout.root().join("mcp_screenshots");
    if let Some(sub) = subdir.map(str::trim).filter(|s| !s.is_empty()) {
        match sanitize_mcp_path_segment(sub) {
            Ok(clean_sub) => out_dir = out_dir.join(clean_sub),
            Err(message) => {
                return McpBridgeResponse::Error {
                    code: "INVALID_PATH".to_owned(),
                    message,
                };
            }
        }
    }
    if let Err(err) = std::fs::create_dir_all(&out_dir) {
        return McpBridgeResponse::Error {
            code: "IO_ERROR".to_owned(),
            message: format!("创建巡检截图目录失败：{err}"),
        };
    }
    let stem = match file_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => match sanitize_mcp_path_segment(raw) {
            Ok(clean) => clean,
            Err(message) => {
                return McpBridgeResponse::Error {
                    code: "INVALID_PATH".to_owned(),
                    message,
                };
            }
        },
        None => {
            let ts = chrono::Local::now().format("%Y%m%d_%H%M%S_%3f");
            format!("inspect_{ts}")
        }
    };
    let final_path = out_dir.join(format!("{stem}.png"));
    let tmp_path = out_dir.join(format!("{stem}.png.tmp"));
    if let Err(err) = std::fs::write(&tmp_path, &png_bytes)
        .and_then(|_| std::fs::rename(&tmp_path, &final_path))
    {
        return McpBridgeResponse::Error {
            code: "IO_ERROR".to_owned(),
            message: format!("写入高清巡检截图失败：{err}"),
        };
    }
    let file_size_bytes = png_bytes.len() as u64;
    McpBridgeResponse::ScreenshotSaved {
        device_id: device_id.to_owned(),
        path: final_path.to_string_lossy().into_owned(),
        width,
        height,
        file_size_bytes,
        dhash64,
    }
}

/// 将 MCP 自动巡检条目与 `<data_dir>/mcp_screenshots/` 下的高清 PNG 截图汇总导出为
/// Word (`.docx`) / PDF / Markdown / 长图报告（落盘于 `<data_dir>/mcp_reports/`）。
fn generate_mcp_inspection_report(
    rt: &DesktopRuntime,
    title: &str,
    summary: Option<&str>,
    format_str: &str,
    subdir: Option<&str>,
    items: &[nndesk_domain::McpInspectionReportItem],
) -> McpBridgeResponse {
    use nndesk_domain::{TutorialActionKind, TutorialDocument, TutorialExportFormat, TutorialStep};
    use nndesk_infrastructure::{export_tutorial, is_path_within_root};

    if items.is_empty() {
        return McpBridgeResponse::Error {
            code: "INVALID_ARGUMENTS".to_owned(),
            message: "巡检报告至少需要包含 1 条检查项".to_owned(),
        };
    }

    let fmt = match format_str.trim().to_ascii_lowercase().as_str() {
        "docx" | "word" => TutorialExportFormat::WordDocx,
        "pdf" => TutorialExportFormat::Pdf,
        "md" | "markdown" => TutorialExportFormat::Markdown,
        "png" => TutorialExportFormat::Png,
        other => {
            return McpBridgeResponse::Error {
                code: "INVALID_FORMAT".to_owned(),
                message: format!("不支持的报告格式 `{other}`（支持 docx / pdf / markdown / png）"),
            };
        }
    };

    let screenshots_root = rt.layout.root().join("mcp_screenshots");
    let canonical_shots_root = std::fs::canonicalize(&screenshots_root).ok();

    let staging_dir = rt
        .layout
        .root()
        .join("mcp_reports")
        .join(format!(".staging_{}", uuid::Uuid::new_v4().simple()));
    if let Err(err) = std::fs::create_dir_all(&staging_dir) {
        return McpBridgeResponse::Error {
            code: "IO_ERROR".to_owned(),
            message: format!("创建报告暂存目录失败：{err}"),
        };
    }

    let mut steps = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let mut screenshot_file = String::new();
        let mut img_w = 0u32;
        let mut img_h = 0u32;

        if let Some(raw_shot) = item.screenshot_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let Some(ref shots_root) = canonical_shots_root else {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return McpBridgeResponse::Error {
                    code: "SCREENSHOT_SANDBOX_DENIED".to_owned(),
                    message: "尚未存在 mcp_screenshots 沙盒目录，拒绝引用外部截图路径".to_owned(),
                };
            };
            let candidate = match std::fs::canonicalize(raw_shot) {
                Ok(p) => p,
                Err(err) => {
                    let _ = std::fs::remove_dir_all(&staging_dir);
                    return McpBridgeResponse::Error {
                        code: "SCREENSHOT_NOT_FOUND".to_owned(),
                        message: format!("巡检截图文件不存在 `{raw_shot}`：{err}"),
                    };
                }
            };
            if !is_path_within_root(&candidate, shots_root) {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return McpBridgeResponse::Error {
                    code: "SCREENSHOT_SANDBOX_DENIED".to_owned(),
                    message: format!(
                        "安全拦截：巡检报告仅允许嵌入 `<data_dir>/mcp_screenshots/` 内的截图，拒绝 `{raw_shot}`"
                    ),
                };
            }
            let file_name = format!("step_{:03}.png", idx + 1);
            let dst = staging_dir.join(&file_name);
            if let Err(err) = std::fs::copy(&candidate, &dst) {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return McpBridgeResponse::Error {
                    code: "IO_ERROR".to_owned(),
                    message: format!("复制巡检截图 `{raw_shot}` 失败：{err}"),
                };
            }
            if let Ok((w, h)) = image::image_dimensions(&dst) {
                img_w = w;
                img_h = h;
            }
            screenshot_file = file_name;
        }

        let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        steps.push(TutorialStep {
            id: uuid::Uuid::new_v4(),
            step_no: (idx + 1) as u32,
            timestamp_ms: now_ms,
            action_kind: TutorialActionKind::ManualNote,
            title: item.title.trim().to_owned(),
            description: item.description.trim().to_owned(),
            window_title: "nnDesk-Pro MCP 自动巡检".to_owned(),
            ui_element_name: String::new(),
            ui_element_role: String::new(),
            click_x: None,
            click_y: None,
            screen_width: img_w,
            screen_height: img_h,
            screenshot_file: (!screenshot_file.is_empty()).then_some(screenshot_file),
            annotations: Vec::new(),
            crop: None,
        });
    }

    let mut out_dir = rt.layout.root().join("mcp_reports");
    if let Some(sub) = subdir.map(str::trim).filter(|s| !s.is_empty()) {
        match sanitize_mcp_path_segment(sub) {
            Ok(clean_sub) => out_dir = out_dir.join(clean_sub),
            Err(message) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return McpBridgeResponse::Error {
                    code: "INVALID_PATH".to_owned(),
                    message,
                };
            }
        }
    }

    let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
    let doc = TutorialDocument {
        id: uuid::Uuid::new_v4(),
        title: title.trim().to_owned(),
        summary: summary
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("由 nnDesk-Pro MCP 无人值守自动巡检生成")
            .to_owned(),
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        ai_polished: false,
        steps,
        video_artifact: None,
    };

    let exported = export_tutorial(&doc, &staging_dir, &out_dir, fmt);
    let _ = std::fs::remove_dir_all(&staging_dir);

    match exported {
        Ok(path) => {
            let file_size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            McpBridgeResponse::InspectionReportGenerated {
                path: path.to_string_lossy().into_owned(),
                format: fmt.extension().to_owned(),
                item_count: items.len(),
                file_size_bytes,
            }
        }
        Err(message) => McpBridgeResponse::Error {
            code: "REPORT_EXPORT_FAILED".to_owned(),
            message,
        },
    }
}
