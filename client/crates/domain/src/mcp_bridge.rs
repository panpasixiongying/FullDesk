//! `nndesk-mcp` ↔ `nndesk-desktop` / `nndesk-host` 本地回环认证 IPC 契约（纯领域模型，零 I/O）。
//!
//! 安全约束：
//! - 服务端仅绑定 `127.0.0.1:0` 临时回环端口，不对外网暴露；
//! - 每次启动生成 256-bit 随机十六进制令牌并原子写入用户私有目录 `mcp-bridge.json`；
//! - 每条请求必须携带令牌，服务端常量时间比对通过后才执行业务动作；
//! - 物理鼠标/键盘输入发生时，桌面/宿主端立即将 `paused_by_human` 置位，MCP 工具端自动 fail-closed；
//! - 人工授权等级（`View` / `Background` / `Operate`）仅允许本地人工在桌面 UI 显式切换，永不向模型暴露提权接口。

use serde::{Deserialize, Serialize};

use crate::uu_engine::{LinkAlgorithmMode, UuEngineConfig, UuEnginePreset, UuEngineTelemetry};

/// 默认本地 IPC 发现文件名（落盘于 `<data_dir>/mcp-bridge.json`）。
pub const MCP_BRIDGE_FILE_NAME: &str = "mcp-bridge.json";

/// 允许通过环境变量覆写发现文件路径（便于多实例与集成测试隔离）。
pub const MCP_BRIDGE_ENV_VAR: &str = "NNDESK_MCP_BRIDGE_FILE";

/// 单条 IPC JSON 行最大长度上限（2 MiB，足以承载压缩后的 960px 多模态 PNG 截图 Base64）。
pub const MAX_MCP_IPC_LINE_BYTES: usize = 2 * 1024 * 1024;

/// 本地 IPC 宿主进程角色。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpBridgeRole {
    #[default]
    Desktop,
    Host,
}

/// 桌面端人工授予 AI MCP 的最高控制等级（三态权限，默认严格只读）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpControlLevel {
    /// 只读观察（仅允许列设备、看状态、截屏、读取无障碍语义树）。
    #[default]
    View,
    /// 后台终端（额外允许执行免 SSH 受控终端命令，禁止键鼠注入）。
    Background,
    /// 全量协助（允许基于 `SnapshotToken` 的键鼠操作与终端，动鼠即刻熔断）。
    Operate,
}

impl McpControlLevel {
    pub const fn label(self) -> &'static str {
        match self {
            Self::View => "只读观察",
            Self::Background => "后台终端",
            Self::Operate => "全控协助",
        }
    }
}

/// 落盘于 `mcp-bridge.json` 的回环发现描述符。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct McpBridgeDescriptor {
    pub addr: String,
    pub token: String,
    pub pid: u32,
    pub role: McpBridgeRole,
    pub updated_at_ms: u64,
}

/// 通过 IPC 暴露给 MCP 客户端的无凭据设备摘要（严格禁止携带 PIN/密码/私钥）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct McpBridgeDeviceSummary {
    pub device_id: String,
    pub name: String,
    pub os: String,
    pub online: bool,
    pub active_sessions: usize,
}

/// 面向 AI 语义定位的桌面无障碍控件节点（Windows UIA/Win32 / macOS AX 统一投影）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UiNodeSummary {
    /// 跨平台稳定节点标识（如 `unix-1` / `win-1a2b3c`）。
    #[serde(default)]
    pub node_id: String,
    pub name: String,
    #[serde(default)]
    pub class_name: String,
    pub role: String,
    /// 控件左上角与尺寸（跨平台统一坐标）。
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub center_x: i32,
    #[serde(default)]
    pub center_y: i32,
    /// `[left, top, width, height]` 屏幕物理像素矩形。
    #[serde(default)]
    pub rect: [i32; 4],
    /// `[cx, cy]` 控件几何中心像素坐标，供 AI 零漂移点击定位。
    #[serde(default)]
    pub center: [i32; 2],
    pub visible: bool,
    pub enabled: bool,
}

/// 已鉴权本地 IPC 请求包。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct McpBridgeRequest {
    pub token: String,
    pub op: McpBridgeOp,
}

/// 本地 IPC 业务操作枚举。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpBridgeOp {
    Ping,
    ListDevices,
    GetUuEngineStatus,
    SetUuEngineMode {
        link_mode: LinkAlgorithmMode,
        preset: Option<UuEnginePreset>,
    },
    CaptureSnapshot {
        device_id: String,
        #[serde(default)]
        include_image_base64: bool,
    },
    InspectUiTree {
        device_id: String,
        #[serde(default = "default_max_ui_nodes")]
        max_nodes: u16,
    },
    InputClick {
        device_id: String,
        x_norm: u16,
        y_norm: u16,
        button: u8,
    },
    InputType {
        device_id: String,
        text: String,
    },
    InputKey {
        device_id: String,
        key: String,
        #[serde(default)]
        modifiers: Vec<String>,
    },
    InputScroll {
        device_id: String,
        x_norm: u16,
        y_norm: u16,
        delta_x: i16,
        delta_y: i16,
    },
    InputDrag {
        device_id: String,
        start_x_norm: u16,
        start_y_norm: u16,
        end_x_norm: u16,
        end_y_norm: u16,
        button: u8,
    },
    TerminalExec {
        device_id: String,
        command: String,
    },
    /// 主动建立至已保存/受信任/局域网免密设备的远控巡检会话（零密码字段，需后台终端或全控权限）。
    ConnectDevice {
        device_id: String,
        #[serde(default = "default_connect_wait_ms")]
        wait_ready_ms: u32,
        /// `true`（默认）表示静默后台无窗巡检连接，不在跳板机弹出桌面窗口干扰人工操作；`false` 弹出常规会话窗。
        #[serde(default = "default_headless_true")]
        headless: bool,
    },
    /// 断开并回收指定设备的远控巡检会话（需后台终端或全控权限）。
    DisconnectDevice {
        device_id: String,
    },
    /// 将远端（或本机 `local`）原分辨率高清无损 PNG 截图安全落盘至 `<data_dir>/mcp_screenshots/` 供巡检报告引用。
    SaveScreenshot {
        device_id: String,
        #[serde(default)]
        file_name: Option<String>,
        #[serde(default)]
        subdir: Option<String>,
    },
    /// 将巡检条目与 `<data_dir>/mcp_screenshots/` 下的高清截图一键排版导出为 Word (.docx) / PDF / Markdown / 长图报告。
    GenerateInspectionReport {
        title: String,
        #[serde(default)]
        summary: Option<String>,
        #[serde(default = "default_report_format")]
        format: String,
        #[serde(default)]
        subdir: Option<String>,
        #[serde(default)]
        items: Vec<McpInspectionReportItem>,
    },
    GetHumanInputState,
}

/// 单条自动化巡检报告检查项（可引用 `remote_save_screenshot` 落盘的高清 PNG 截图）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct McpInspectionReportItem {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub screenshot_path: Option<String>,
}

fn default_max_ui_nodes() -> u16 {
    64
}

fn default_connect_wait_ms() -> u32 {
    8_000
}

fn default_headless_true() -> bool {
    true
}

fn default_report_format() -> String {
    "docx".to_owned()
}

/// 本地 IPC 响应枚举。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpBridgeResponse {
    Pong {
        role: McpBridgeRole,
        pid: u32,
    },
    Devices {
        devices: Vec<McpBridgeDeviceSummary>,
    },
    UuStatus {
        config: UuEngineConfig,
        telemetry: UuEngineTelemetry,
    },
    Snapshot {
        device_id: String,
        width: u32,
        height: u32,
        dhash64: u64,
        frame_age_ms: u64,
        paused_by_human: bool,
        display_label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        png_base64: Option<String>,
    },
    UiTree {
        window_title: String,
        screen_width: u32,
        screen_height: u32,
        nodes: Vec<UiNodeSummary>,
    },
    Ack {
        message: String,
    },
    TerminalOutput {
        exit_code: i32,
        stdout: String,
        stderr: String,
    },
    HumanInputState {
        paused_by_human: bool,
        last_human_input_ms: u64,
        #[serde(default)]
        authorized_mode: McpControlLevel,
    },
    SessionConnected {
        device_id: String,
        session_id: String,
        already_connected: bool,
        has_frame: bool,
        width: u32,
        height: u32,
    },
    ScreenshotSaved {
        device_id: String,
        path: String,
        width: u32,
        height: u32,
        file_size_bytes: u64,
        dhash64: u64,
    },
    InspectionReportGenerated {
        path: String,
        format: String,
        item_count: usize,
        file_size_bytes: u64,
    },
    Error {
        code: String,
        message: String,
    },
}
