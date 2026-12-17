//! `nndesk-mcp` 本地回环认证 IPC 客户端（纯标准库 `std::net::TcpStream`，零额外三方依赖）。
//!
//! 自动发现并连接运行中的 `nndesk-desktop` 或 `nndesk-host` 本地回环 IPC 桥：
//! 1. 优先读取环境变量 `NNDESK_MCP_BRIDGE_FILE` 指定的描述符路径；
//! 2. 否则读取 `<data_dir>/mcp-bridge.json`（含回环 `127.0.0.1:<port>` 与 256-bit 随机认证令牌）；
//! 3. 未连接时安全降级为只读离线模式并显式标注 `bridge_connected: false`。

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use nndesk_domain::{
    LinkAlgorithmMode, MAX_MCP_IPC_LINE_BYTES, MCP_BRIDGE_ENV_VAR, MCP_BRIDGE_FILE_NAME,
    McpBridgeDescriptor, McpBridgeOp, McpBridgeRequest, McpBridgeResponse, McpControlLevel,
    UuEngineConfig, UuEngineTelemetry,
};
use serde_json::{Value, json};

use crate::{protocol::McpBackendHost, snapshot::ProjectedPoint};

const IPC_CONNECT_TIMEOUT: Duration = Duration::from_millis(800);
const IPC_IO_TIMEOUT: Duration = Duration::from_millis(2_500);
/// 与桌面/宿主端 `encode_pixels_to_thumbnail_png(..., 960)` 保持一致。
const THUMBNAIL_MAX_WIDTH: u32 = 960;

/// 轻量同步回环 IPC 客户端，按需加载 `mcp-bridge.json` 并发起单次认证调用。
#[derive(Clone, Debug)]
pub struct McpIpcClient {
    descriptor_path: PathBuf,
}

impl McpIpcClient {
    pub fn from_data_dir(data_dir: &Path) -> Self {
        let descriptor_path = std::env::var_os(MCP_BRIDGE_ENV_VAR)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join(MCP_BRIDGE_FILE_NAME));
        Self { descriptor_path }
    }

    pub fn from_descriptor_path(descriptor_path: PathBuf) -> Self {
        Self { descriptor_path }
    }

    pub fn descriptor_path(&self) -> &Path {
        &self.descriptor_path
    }

    fn load_descriptor(&self) -> Result<McpBridgeDescriptor, String> {
        let mut candidates = vec![self.descriptor_path.clone()];
        // 兼容无头宿主服务（%ProgramData%\nnDesk\host）以及调试/正式两套用户目录，
        // 避免仅因数据目录解析差异就退化为离线模式。
        for folder in [".nndesk", ".nndesk-dev"] {
            #[cfg(windows)]
            if let Some(home) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
                candidates.push(PathBuf::from(&home).join(folder).join(MCP_BRIDGE_FILE_NAME));
            }
            #[cfg(not(windows))]
            if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
                candidates.push(PathBuf::from(&home).join(folder).join(MCP_BRIDGE_FILE_NAME));
            }
        }
        #[cfg(windows)]
        if let Some(program_data) = std::env::var_os("ProgramData").filter(|v| !v.is_empty()) {
            candidates.push(
                PathBuf::from(program_data)
                    .join("nnDesk")
                    .join("host")
                    .join(MCP_BRIDGE_FILE_NAME),
            );
        }
        let mut last_err = String::from("读取 MCP IPC 描述符失败：未找到发现文件");
        for candidate in candidates {
            let raw = match fs::read_to_string(&candidate) {
                Ok(raw) => raw,
                Err(err) => {
                    last_err = format!("读取 MCP IPC 描述符失败：{err}");
                    continue;
                }
            };
            let desc: McpBridgeDescriptor = serde_json::from_str(&raw)
                .map_err(|err| format!("解析 MCP IPC 描述符失败：{err}"))?;
            let addr: SocketAddr = desc
                .addr
                .parse()
                .map_err(|err| format!("非法 IPC 地址 `{}`：{err}", desc.addr))?;
            if !addr.ip().is_loopback() {
                return Err("安全拒绝：MCP IPC 仅允许连接本机回环地址".to_owned());
            }
            if desc.token.len() < 32 {
                return Err("安全拒绝：MCP IPC 认证令牌长度不足".to_owned());
            }
            return Ok(desc);
        }
        Err(last_err)
    }

    /// 发起一次带 256-bit 令牌认证的本地 IPC 请求。
    pub fn call(&self, op: McpBridgeOp) -> Result<McpBridgeResponse, String> {
        let desc = self.load_descriptor()?;
        let addr: SocketAddr = desc
            .addr
            .parse()
            .map_err(|err| format!("非法 IPC 地址：{err}"))?;
        let mut stream = TcpStream::connect_timeout(&addr, IPC_CONNECT_TIMEOUT)
            .map_err(|err| format!("连接本地 MCP IPC 桥 `{addr}` 失败：{err}"))?;
        let _ = stream.set_read_timeout(Some(IPC_IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IPC_IO_TIMEOUT));

        let req = McpBridgeRequest {
            token: desc.token,
            op,
        };
        let mut line =
            serde_json::to_string(&req).map_err(|err| format!("序列化 IPC 请求失败：{err}"))?;
        if line.len() > MAX_MCP_IPC_LINE_BYTES {
            return Err("IPC 请求超出最大长度限制".to_owned());
        }
        line.push('\n');
        stream
            .write_all(line.as_bytes())
            .and_then(|()| stream.flush())
            .map_err(|err| format!("发送 IPC 请求失败：{err}"))?;

        let mut reader = BufReader::new(stream);
        let mut resp_line = String::new();
        let read = reader
            .read_line(&mut resp_line)
            .map_err(|err| format!("读取 IPC 响应失败：{err}"))?;
        if read == 0 {
            return Err("本地 MCP IPC 桥提前断开连接".to_owned());
        }
        if resp_line.len() > MAX_MCP_IPC_LINE_BYTES {
            return Err("IPC 响应超出最大长度限制".to_owned());
        }
        serde_json::from_str::<McpBridgeResponse>(resp_line.trim())
            .map_err(|err| format!("解析 IPC 响应失败：{err}"))
    }

    /// 探测桌面端/宿主端 IPC 桥是否在线。
    pub fn ping(&self) -> Result<(nndesk_domain::McpBridgeRole, u32), String> {
        match self.call(McpBridgeOp::Ping)? {
            McpBridgeResponse::Pong { role, pid } => Ok((role, pid)),
            McpBridgeResponse::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("意外的 Ping 响应：{other:?}")),
        }
    }
}

/// 基于本地认证 IPC 桥的生产级 `McpBackendHost` 实现，自动桥接 `nndesk-desktop` / `nndesk-host`。
pub struct IpcBridgeHost {
    data_dir: PathBuf,
    client: McpIpcClient,
    last_source_size: Mutex<(u32, u32)>,
}

impl IpcBridgeHost {
    pub fn new(data_dir: PathBuf) -> Self {
        let client = McpIpcClient::from_data_dir(&data_dir);
        Self {
            data_dir,
            client,
            last_source_size: Mutex::new((1920, 1080)),
        }
    }

    pub fn with_descriptor(data_dir: PathBuf, descriptor_path: PathBuf) -> Self {
        Self {
            data_dir,
            client: McpIpcClient::from_descriptor_path(descriptor_path),
            last_source_size: Mutex::new((1920, 1080)),
        }
    }
}

impl McpBackendHost for IpcBridgeHost {
    fn protected_data_dir(&self) -> PathBuf {
        self.data_dir.clone()
    }

    fn is_bridge_connected(&self) -> bool {
        self.client.ping().is_ok()
    }

    fn is_human_paused_externally(&self) -> bool {
        matches!(
            self.client.call(McpBridgeOp::GetHumanInputState),
            Ok(McpBridgeResponse::HumanInputState {
                paused_by_human: true,
                ..
            })
        )
    }

    fn external_authorized_mode(&self) -> Option<McpControlLevel> {
        match self.client.call(McpBridgeOp::GetHumanInputState) {
            Ok(McpBridgeResponse::HumanInputState {
                authorized_mode, ..
            }) => Some(authorized_mode),
            _ => None,
        }
    }

    fn external_human_state(&self) -> Option<(McpControlLevel, bool)> {
        match self.client.call(McpBridgeOp::GetHumanInputState) {
            Ok(McpBridgeResponse::HumanInputState {
                authorized_mode,
                paused_by_human,
                ..
            }) => Some((authorized_mode, paused_by_human)),
            _ => None,
        }
    }

    fn list_devices(&self) -> Value {
        match self.client.call(McpBridgeOp::ListDevices) {
            Ok(McpBridgeResponse::Devices { devices }) => json!({
                "bridge_connected": true,
                "devices": devices,
            }),
            Ok(McpBridgeResponse::Error { code, message }) => json!({
                "bridge_connected": false,
                "devices": [],
                "error": format!("{code}: {message}"),
            }),
            _ => json!({
                "bridge_connected": false,
                "devices": [],
                "note": "未检测到运行中的 nndesk-desktop / nndesk-host 本地 IPC 桥，已降级为离线只读状态"
            }),
        }
    }

    fn uu_engine_status(&self) -> (UuEngineConfig, UuEngineTelemetry) {
        if let Ok(McpBridgeResponse::UuStatus { config, telemetry }) =
            self.client.call(McpBridgeOp::GetUuEngineStatus)
        {
            return (config, telemetry);
        }
        let cfg = UuEngineConfig::balanced();
        let tele = UuEngineTelemetry {
            enabled: cfg.is_uu_link_active(),
            link_mode: cfg.effective_link_mode(),
            active_count: cfg.active_algorithm_count(),
            ..UuEngineTelemetry::default()
        };
        (cfg, tele)
    }

    fn set_uu_engine_mode(
        &self,
        link_mode: LinkAlgorithmMode,
        preset: Option<nndesk_domain::UuEnginePreset>,
    ) -> Result<(UuEngineConfig, UuEngineTelemetry), String> {
        match self
            .client
            .call(McpBridgeOp::SetUuEngineMode { link_mode, preset })?
        {
            McpBridgeResponse::UuStatus { config, telemetry } => Ok((config, telemetry)),
            McpBridgeResponse::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("意外的设置响应：{other:?}")),
        }
    }

    fn capture_frame_meta(
        &self,
        device_id: &str,
    ) -> Result<(u64, u64, u32, u32, u32, u32), String> {
        match self.client.call(McpBridgeOp::CaptureSnapshot {
            device_id: device_id.to_owned(),
            include_image_base64: false,
        })? {
            McpBridgeResponse::Snapshot {
                width,
                height,
                dhash64,
                paused_by_human,
                ..
            } => {
                if paused_by_human {
                    return Err("HUMAN_PAUSED".to_owned());
                }
                let w = width.max(1);
                let h = height.max(1);
                if let Ok(mut guard) = self.last_source_size.lock() {
                    *guard = (w, h);
                }
                // 桥接端 PNG 缩略图会等比降采样至最大宽度 960；坐标反投影必须使用
                // 模型实际看到的图像尺寸，而不是远端源分辨率，否则高分屏点击会整体偏移。
                let image_w = w.min(THUMBNAIL_MAX_WIDTH);
                let image_h = ((u64::from(h) * u64::from(image_w)) / u64::from(w)).max(1) as u32;
                Ok((1, dhash64, w, h, image_w, image_h))
            }
            McpBridgeResponse::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("意外的抓帧响应：{other:?}")),
        }
    }

    fn capture_snapshot_image_b64(&self, device_id: &str) -> Option<String> {
        match self.client.call(McpBridgeOp::CaptureSnapshot {
            device_id: device_id.to_owned(),
            include_image_base64: true,
        }) {
            Ok(McpBridgeResponse::Snapshot { png_base64, .. }) => png_base64,
            _ => None,
        }
    }

    fn inspect_ui_tree(&self, device_id: &str, max_nodes: u16) -> Result<Value, String> {
        match self.client.call(McpBridgeOp::InspectUiTree {
            device_id: device_id.to_owned(),
            max_nodes,
        })? {
            McpBridgeResponse::UiTree {
                window_title,
                screen_width,
                screen_height,
                nodes,
            } => Ok(json!({
                "bridge_connected": true,
                "window_title": window_title,
                "screen_size": [screen_width, screen_height],
                "node_count": nodes.len(),
                "nodes": nodes,
            })),
            McpBridgeResponse::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("意外的 UI 树响应：{other:?}")),
        }
    }

    fn inject_click(
        &self,
        device_id: &str,
        point: ProjectedPoint,
        button: &str,
    ) -> Result<(), String> {
        let (sw, sh) = self
            .last_source_size
            .lock()
            .map(|g| *g)
            .unwrap_or((1920, 1080));
        let x_norm = ((point.x as f64 / sw.max(1) as f64).clamp(0.0, 1.0) * 65535.0).round() as u16;
        let y_norm = ((point.y as f64 / sh.max(1) as f64).clamp(0.0, 1.0) * 65535.0).round() as u16;
        let btn_code = match button {
            "right" => 1,
            "middle" => 2,
            _ => 0,
        };
        match self.client.call(McpBridgeOp::InputClick {
            device_id: device_id.to_owned(),
            x_norm,
            y_norm,
            button: btn_code,
        })? {
            McpBridgeResponse::Ack { .. } => Ok(()),
            McpBridgeResponse::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("意外的注入响应：{other:?}")),
        }
    }

    fn inject_type(&self, device_id: &str, text: &str) -> Result<(), String> {
        match self.client.call(McpBridgeOp::InputType {
            device_id: device_id.to_owned(),
            text: text.to_owned(),
        })? {
            McpBridgeResponse::Ack { .. } => Ok(()),
            McpBridgeResponse::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("意外的文本注入响应：{other:?}")),
        }
    }

    fn inject_key(&self, device_id: &str, key: &str, modifiers: &[String]) -> Result<(), String> {
        match self.client.call(McpBridgeOp::InputKey {
            device_id: device_id.to_owned(),
            key: key.to_owned(),
            modifiers: modifiers.to_vec(),
        })? {
            McpBridgeResponse::Ack { .. } => Ok(()),
            McpBridgeResponse::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("意外的按键注入响应：{other:?}")),
        }
    }

    fn inject_scroll(
        &self,
        device_id: &str,
        point: ProjectedPoint,
        delta_x: i16,
        delta_y: i16,
    ) -> Result<(), String> {
        let (sw, sh) = self
            .last_source_size
            .lock()
            .map(|g| *g)
            .unwrap_or((1920, 1080));
        let x_norm = ((point.x as f64 / sw.max(1) as f64).clamp(0.0, 1.0) * 65535.0).round() as u16;
        let y_norm = ((point.y as f64 / sh.max(1) as f64).clamp(0.0, 1.0) * 65535.0).round() as u16;
        match self.client.call(McpBridgeOp::InputScroll {
            device_id: device_id.to_owned(),
            x_norm,
            y_norm,
            delta_x,
            delta_y,
        })? {
            McpBridgeResponse::Ack { .. } => Ok(()),
            McpBridgeResponse::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("意外的滚轮注入响应：{other:?}")),
        }
    }

    fn inject_drag(
        &self,
        device_id: &str,
        start: ProjectedPoint,
        end: ProjectedPoint,
        button: &str,
    ) -> Result<(), String> {
        let (sw, sh) = self
            .last_source_size
            .lock()
            .map(|g| *g)
            .unwrap_or((1920, 1080));
        let to_norm = |v: i32, max: u32| -> u16 {
            ((v as f64 / max.max(1) as f64).clamp(0.0, 1.0) * 65535.0).round() as u16
        };
        let btn_code = match button {
            "right" => 1,
            "middle" => 2,
            _ => 0,
        };
        match self.client.call(McpBridgeOp::InputDrag {
            device_id: device_id.to_owned(),
            start_x_norm: to_norm(start.x, sw),
            start_y_norm: to_norm(start.y, sh),
            end_x_norm: to_norm(end.x, sw),
            end_y_norm: to_norm(end.y, sh),
            button: btn_code,
        })? {
            McpBridgeResponse::Ack { .. } => Ok(()),
            McpBridgeResponse::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("意外的拖拽注入响应：{other:?}")),
        }
    }

    fn exec_terminal(&self, device_id: &str, command: &str) -> Result<String, String> {
        match self.client.call(McpBridgeOp::TerminalExec {
            device_id: device_id.to_owned(),
            command: command.to_owned(),
        })? {
            McpBridgeResponse::TerminalOutput {
                exit_code,
                stdout,
                stderr,
            } => {
                if stderr.is_empty() {
                    Ok(format!("[exit={exit_code}]\n{stdout}"))
                } else {
                    Ok(format!("[exit={exit_code}]\n{stdout}\n[stderr]\n{stderr}"))
                }
            }
            McpBridgeResponse::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("意外的终端响应：{other:?}")),
        }
    }

    fn connect_device(&self, device_id: &str, wait_ready_ms: u32) -> Result<Value, String> {
        self.connect_device_with_options(device_id, wait_ready_ms, true)
    }

    fn connect_device_with_options(
        &self,
        device_id: &str,
        wait_ready_ms: u32,
        headless: bool,
    ) -> Result<Value, String> {
        match self.client.call(McpBridgeOp::ConnectDevice {
            device_id: device_id.to_owned(),
            wait_ready_ms,
            headless,
        })? {
            McpBridgeResponse::SessionConnected {
                device_id,
                session_id,
                already_connected,
                has_frame,
                width,
                height,
            } => Ok(json!({
                "ok": true,
                "device_id": device_id,
                "session_id": session_id,
                "already_connected": already_connected,
                "headless": headless,
                "has_frame": has_frame,
                "resolution": [width, height],
            })),
            McpBridgeResponse::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("意外的连接设备响应：{other:?}")),
        }
    }

    fn disconnect_device(&self, device_id: &str) -> Result<String, String> {
        match self.client.call(McpBridgeOp::DisconnectDevice {
            device_id: device_id.to_owned(),
        })? {
            McpBridgeResponse::Ack { message } => Ok(message),
            McpBridgeResponse::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("意外的断开设备响应：{other:?}")),
        }
    }

    fn save_screenshot(
        &self,
        device_id: &str,
        file_name: Option<&str>,
        subdir: Option<&str>,
    ) -> Result<Value, String> {
        match self.client.call(McpBridgeOp::SaveScreenshot {
            device_id: device_id.to_owned(),
            file_name: file_name.map(str::to_owned),
            subdir: subdir.map(str::to_owned),
        })? {
            McpBridgeResponse::ScreenshotSaved {
                device_id,
                path,
                width,
                height,
                file_size_bytes,
                dhash64,
            } => Ok(json!({
                "ok": true,
                "device_id": device_id,
                "path": path,
                "resolution": [width, height],
                "file_size_bytes": file_size_bytes,
                "dhash64": format!("{dhash64:016x}"),
            })),
            McpBridgeResponse::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("意外的截图落盘响应：{other:?}")),
        }
    }

    fn generate_inspection_report(
        &self,
        title: &str,
        summary: Option<&str>,
        format: &str,
        subdir: Option<&str>,
        items: Vec<nndesk_domain::McpInspectionReportItem>,
    ) -> Result<Value, String> {
        match self.client.call(McpBridgeOp::GenerateInspectionReport {
            title: title.to_owned(),
            summary: summary.map(str::to_owned),
            format: format.to_owned(),
            subdir: subdir.map(str::to_owned),
            items,
        })? {
            McpBridgeResponse::InspectionReportGenerated {
                path,
                format,
                item_count,
                file_size_bytes,
            } => Ok(json!({
                "ok": true,
                "path": path,
                "format": format,
                "item_count": item_count,
                "file_size_bytes": file_size_bytes,
            })),
            McpBridgeResponse::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("意外的巡检报告导出响应：{other:?}")),
        }
    }
}
