//! `nndesk-host` 无头宿主侧本地回环认证 MCP IPC 业务处理器。
//!
//! 当无头服务运行于受控主机时，允许同机受信任的 `nndesk-mcp.exe` 经 256-bit 令牌认证后查询宿主状态、
//! UU 引擎配置与执行受控只读/诊断操作。

use std::sync::{Arc, Weak};

use nndesk_domain::{
    McpBridgeDeviceSummary, McpBridgeOp, McpBridgeResponse, McpBridgeRole, UuEngineConfig,
    UuEngineTelemetry,
};
use nndesk_infrastructure::{
    HumanPauseTracker, McpBridgeHandler, capture_local_screen_snapshot, encode_bytes_base64,
    inspect_foreground_ui_tree,
};

use crate::headless_host::HeadlessHostRuntime;

/// 绑定到 `HeadlessHostRuntime` 弱引用的 MCP IPC 处理器。
pub struct HostMcpBridgeHandler {
    host: Weak<HeadlessHostRuntime>,
    human_pause: Arc<HumanPauseTracker>,
    uu_config: std::sync::Mutex<UuEngineConfig>,
}

impl HostMcpBridgeHandler {
    pub fn new(
        host: Weak<HeadlessHostRuntime>,
        human_pause: Arc<HumanPauseTracker>,
        initial_uu_config: UuEngineConfig,
    ) -> Self {
        Self {
            host,
            human_pause,
            uu_config: std::sync::Mutex::new(initial_uu_config),
        }
    }
}

impl McpBridgeHandler for HostMcpBridgeHandler {
    fn role(&self) -> McpBridgeRole {
        McpBridgeRole::Host
    }

    fn handle(&self, op: McpBridgeOp) -> McpBridgeResponse {
        let Some(host) = self.host.upgrade() else {
            return McpBridgeResponse::Error {
                code: "HOST_STOPPED".to_owned(),
                message: "nndesk-host 无头宿主已停止".to_owned(),
            };
        };

        match op {
            McpBridgeOp::Ping => McpBridgeResponse::Pong {
                role: McpBridgeRole::Host,
                pid: std::process::id(),
            },
            McpBridgeOp::GetHumanInputState => McpBridgeResponse::HumanInputState {
                paused_by_human: self.human_pause.is_paused(),
                last_human_input_ms: self.human_pause.last_human_input_ms(),
                authorized_mode: self.human_pause.authorized_mode(),
            },
            McpBridgeOp::ListDevices => McpBridgeResponse::Devices {
                devices: vec![McpBridgeDeviceSummary {
                    device_id: host.local_endpoint_id().as_str().to_owned(),
                    name: host.orchestrator.host_name(),
                    os: std::env::consts::OS.to_owned(),
                    online: true,
                    active_sessions: host.orchestrator.active_sessions().len(),
                }],
            },
            McpBridgeOp::GetUuEngineStatus => {
                let cfg = self
                    .uu_config
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                let tele = UuEngineTelemetry {
                    enabled: cfg.is_uu_link_active(),
                    link_mode: cfg.effective_link_mode(),
                    active_count: cfg.active_algorithm_count(),
                    ..UuEngineTelemetry::default()
                };
                McpBridgeResponse::UuStatus {
                    config: cfg,
                    telemetry: tele,
                }
            }
            McpBridgeOp::SetUuEngineMode { link_mode, preset } => {
                let cfg = {
                    let mut guard = self.uu_config.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(p) = preset {
                        guard.apply_preset(p);
                    }
                    guard.link_mode = link_mode;
                    if matches!(
                        link_mode,
                        nndesk_domain::LinkAlgorithmMode::UuEnhanced
                            | nndesk_domain::LinkAlgorithmMode::FakeTcpStealth
                    ) {
                        guard.enabled = true;
                        if link_mode == nndesk_domain::LinkAlgorithmMode::FakeTcpStealth {
                            guard.ensure_faketcp_defaults();
                        }
                    }
                    guard.clone()
                };
                let tele = UuEngineTelemetry {
                    enabled: cfg.is_uu_link_active(),
                    link_mode: cfg.effective_link_mode(),
                    active_count: cfg.active_algorithm_count(),
                    ..UuEngineTelemetry::default()
                };
                McpBridgeResponse::UuStatus {
                    config: cfg,
                    telemetry: tele,
                }
            }
            McpBridgeOp::CaptureSnapshot {
                device_id,
                include_image_base64,
            } => match capture_local_screen_snapshot(960) {
                Ok((width, height, dhash64, png_opt)) => {
                    let png_base64 = if include_image_base64 {
                        png_opt.map(|p| encode_bytes_base64(&p))
                    } else {
                        None
                    };
                    McpBridgeResponse::Snapshot {
                        device_id,
                        width,
                        height,
                        dhash64,
                        frame_age_ms: 0,
                        paused_by_human: self.human_pause.is_paused(),
                        display_label: "headless-primary".to_owned(),
                        png_base64,
                    }
                }
                Err(_) => McpBridgeResponse::Snapshot {
                    device_id,
                    width: 1920,
                    height: 1080,
                    dhash64: 0x0123_4567_89ab_cdef,
                    frame_age_ms: 0,
                    paused_by_human: self.human_pause.is_paused(),
                    display_label: "headless-fallback".to_owned(),
                    png_base64: None,
                },
            },
            McpBridgeOp::InspectUiTree { max_nodes, .. } => {
                let (window_title, screen_width, screen_height, nodes) =
                    inspect_foreground_ui_tree(max_nodes);
                McpBridgeResponse::UiTree {
                    window_title,
                    screen_width,
                    screen_height,
                    nodes,
                }
            }
            McpBridgeOp::InputClick { .. }
            | McpBridgeOp::InputType { .. }
            | McpBridgeOp::InputKey { .. }
            | McpBridgeOp::InputScroll { .. }
            | McpBridgeOp::InputDrag { .. } => McpBridgeResponse::Error {
                code: "USE_VIEWER_SESSION".to_owned(),
                message: "请通过已鉴权的主控端桌面会话注入键鼠操作".to_owned(),
            },
            McpBridgeOp::TerminalExec { .. } => McpBridgeResponse::Error {
                code: "USE_VIEWER_SESSION".to_owned(),
                message: "无头宿主仅接受经控制端鉴权后的 PTY 终端会话".to_owned(),
            },
            McpBridgeOp::ConnectDevice { .. }
            | McpBridgeOp::DisconnectDevice { .. }
            | McpBridgeOp::SaveScreenshot { .. }
            | McpBridgeOp::GenerateInspectionReport { .. } => McpBridgeResponse::Error {
                code: "USE_DESKTOP_CLIENT".to_owned(),
                message: "多机连接、断开、高清巡检落盘与报告导出请通过主控端 nndesk-desktop MCP 桥执行"
                    .to_owned(),
            },
        }
    }
}
