//! Layer 1 JSON-RPC 2.0 MCP 协议适配器 + Layer 2 `McpBackendHost` 执行接口。

// @author kongweiguang
use std::hash::{BuildHasher, RandomState};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};

use nndesk_domain::{
    LinkAlgorithmMode, McpControlLevel, UuEngineConfig, UuEnginePreset, UuEngineTelemetry,
};
use serde_json::{Value, json};

use crate::{
    audit::append_audit_record,
    idem::{IdemOutcomeState, IdemStore},
    policy::{ControlMode, HumanControlTriad, validate_mcp_transfer_path},
    snapshot::{ProjectedPoint, SnapshotTokenStore},
};

/// 单条 JSON-RPC 请求硬上限（512 KiB）与最大 JSON 嵌套深度（32）。
pub const MAX_MCP_PAYLOAD_BYTES: usize = 512 * 1024;
pub const MAX_JSON_DEPTH: usize = 32;

/// Layer 2 宿主执行抽象（隔离协议层与真实远程会话/设备簿实现）。
pub trait McpBackendHost: Send + Sync {
    fn protected_data_dir(&self) -> PathBuf;
    fn is_bridge_connected(&self) -> bool {
        false
    }
    fn is_human_paused_externally(&self) -> bool {
        false
    }
    fn external_authorized_mode(&self) -> Option<McpControlLevel> {
        None
    }
    /// 一次 IPC 往返同时读取人工授权等级与物理暂停态（避免两次调用间状态撕裂）。
    fn external_human_state(&self) -> Option<(McpControlLevel, bool)> {
        None
    }
    fn list_devices(&self) -> Value;
    fn uu_engine_status(&self) -> (UuEngineConfig, UuEngineTelemetry);
    fn set_uu_engine_mode(
        &self,
        _link_mode: LinkAlgorithmMode,
        _preset: Option<UuEnginePreset>,
    ) -> Result<(UuEngineConfig, UuEngineTelemetry), String> {
        Err("live IPC bridge not attached".to_owned())
    }
    fn capture_frame_meta(&self, device_id: &str)
    -> Result<(u64, u64, u32, u32, u32, u32), String>;
    fn capture_snapshot_image_b64(&self, _device_id: &str) -> Option<String> {
        None
    }
    fn inspect_ui_tree(&self, _device_id: &str, _max_nodes: u16) -> Result<Value, String> {
        Err("UI accessibility tree requires live desktop/host IPC bridge".to_owned())
    }
    fn inject_click(
        &self,
        device_id: &str,
        point: ProjectedPoint,
        button: &str,
    ) -> Result<(), String>;
    fn inject_type(&self, _device_id: &str, _text: &str) -> Result<(), String> {
        Err("text input requires live desktop IPC bridge".to_owned())
    }
    fn inject_key(
        &self,
        _device_id: &str,
        _key: &str,
        _modifiers: &[String],
    ) -> Result<(), String> {
        Err("key input requires live desktop IPC bridge".to_owned())
    }
    fn inject_scroll(
        &self,
        _device_id: &str,
        _point: ProjectedPoint,
        _delta_x: i16,
        _delta_y: i16,
    ) -> Result<(), String> {
        Err("scroll input requires live desktop IPC bridge".to_owned())
    }
    fn inject_drag(
        &self,
        _device_id: &str,
        _start: ProjectedPoint,
        _end: ProjectedPoint,
        _button: &str,
    ) -> Result<(), String> {
        Err("drag input requires live desktop IPC bridge".to_owned())
    }
    fn exec_terminal(&self, device_id: &str, command: &str) -> Result<String, String>;
    fn connect_device(&self, _device_id: &str, _wait_ready_ms: u32) -> Result<Value, String> {
        Err("connect_device requires live desktop IPC bridge".to_owned())
    }
    fn connect_device_with_options(
        &self,
        device_id: &str,
        wait_ready_ms: u32,
        _headless: bool,
    ) -> Result<Value, String> {
        self.connect_device(device_id, wait_ready_ms)
    }
    fn disconnect_device(&self, _device_id: &str) -> Result<String, String> {
        Err("disconnect_device requires live desktop IPC bridge".to_owned())
    }
    fn save_screenshot(
        &self,
        _device_id: &str,
        _file_name: Option<&str>,
        _subdir: Option<&str>,
    ) -> Result<Value, String> {
        Err("save_screenshot requires live desktop IPC bridge".to_owned())
    }
    fn generate_inspection_report(
        &self,
        _title: &str,
        _summary: Option<&str>,
        _format: &str,
        _subdir: Option<&str>,
        _items: Vec<nndesk_domain::McpInspectionReportItem>,
    ) -> Result<Value, String> {
        Err("generate_inspection_report requires live desktop IPC bridge".to_owned())
    }
}

/// Dual-Layer Safe MCP 协议引擎。
pub struct McpAdapterEngine {
    host: Arc<dyn McpBackendHost>,
    triad: Mutex<HumanControlTriad>,
    snapshots: Mutex<SnapshotTokenStore>,
    request_hasher: RandomState,
    idem: Mutex<IdemStore>,
}

impl McpAdapterEngine {
    /// 每个引擎独立生成请求摘要密钥，避免保存输入明文。
    pub fn new(host: Arc<dyn McpBackendHost>) -> Self {
        Self {
            host,
            triad: Mutex::new(HumanControlTriad::default()),
            snapshots: Mutex::new(SnapshotTokenStore::default()),
            request_hasher: RandomState::new(),
            idem: Mutex::new(IdemStore::default()),
        }
    }

    /// 本地人工授予控制权（绝不通过 MCP JSON-RPC 向模型暴露）。
    pub fn human_grant_control(&self, mode: ControlMode, holder: impl Into<String>, now: Instant) {
        if let Ok(mut t) = self.triad.lock() {
            t.human_grant(mode, holder, now);
        }
    }

    /// 本地人工一键暂停/物理接管（动鼠即刻冻结 AI）。
    pub fn human_pause_control(&self) {
        if let Ok(mut t) = self.triad.lock() {
            t.human_pause();
        }
    }

    /// 本地人工解除暂停。
    pub fn human_resume_control(&self, now: Instant) {
        if let Ok(mut t) = self.triad.lock() {
            t.human_resume(now);
        }
    }

    /// 处理单条原始 JSON-RPC 2.0 文本报文，强制执行 512 KiB 与 32 层嵌套 Fail-Closed 门禁。
    pub fn handle_raw_request(&self, raw: &str, now: Instant) -> Value {
        if raw.len() > MAX_MCP_PAYLOAD_BYTES {
            return json_rpc_error(Value::Null, -32600, "PAYLOAD_TOO_LARGE");
        }
        let Ok(req) = serde_json::from_str::<Value>(raw) else {
            return json_rpc_error(Value::Null, -32700, "PARSE_ERROR");
        };
        if json_depth(&req) > MAX_JSON_DEPTH {
            return json_rpc_error(Value::Null, -32600, "JSON_DEPTH_EXCEEDED");
        }
        self.handle_value(req, now)
    }

    /// 返回所有模型可见工具定义（带严格 MCP `annotations`，零密码/PIN 字段，零模型可调 resume 工具）。
    pub fn tool_schemas() -> Value {
        json!([
            {
                "name": "remote_list_devices",
                "description": "List online and saved remote devices without exposing credentials.",
                "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
                "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
            },
            {
                "name": "remote_get_control_state",
                "description": "Inspect current Human-in-the-Loop control mode and pause state.",
                "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
                "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
            },
            {
                "name": "remote_uu_engine_status",
                "description": "Inspect UU enterprise network/media algorithm switches and live telemetry.",
                "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
                "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
            },
            {
                "name": "remote_capture_snapshot",
                "description": "Capture current remote screen metadata, optional PNG image base64, and issue a SnapshotToken with dhash64 drift guard.",
                "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
                "inputSchema": {
                    "type": "object",
                    "required": ["device_id"],
                    "properties": {
                        "device_id": { "type": "string" },
                        "include_image_base64": { "type": "boolean" }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "remote_inspect_ui_tree",
                "description": "Inspect live desktop accessibility/UI semantic tree (window title, button/input labels, roles, pixel rectangles and center coordinates) for zero-drift AI clicking.",
                "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
                "inputSchema": {
                    "type": "object",
                    "required": ["device_id"],
                    "properties": {
                        "device_id": { "type": "string" },
                        "max_nodes": { "type": "integer", "minimum": 1, "maximum": 256 }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "remote_input_click",
                "description": "Click a coordinate validated against a fresh SnapshotToken (Operate mode only; fails closed on FRAME_STALE or human pause).",
                "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false },
                "inputSchema": {
                    "type": "object",
                    "required": ["device_id", "snapshot_token", "x", "y"],
                    "properties": {
                        "device_id": { "type": "string" },
                        "snapshot_token": { "type": "string" },
                        "x": { "type": "number" },
                        "y": { "type": "number" },
                        "button": { "type": "string", "enum": ["left", "right", "middle"] },
                        "idempotency_key": { "type": "string" }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "remote_input_type",
                "description": "Type Unicode text into the focused remote window (Operate mode only; fails closed on human pause).",
                "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false },
                "inputSchema": {
                    "type": "object",
                    "required": ["device_id", "text"],
                    "properties": {
                        "device_id": { "type": "string" },
                        "text": { "type": "string", "maxLength": 1024 },
                        "idempotency_key": { "type": "string" }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "remote_input_key",
                "description": "Press and release a key or shortcut combo (e.g. Enter, Tab, Escape, ctrl+c) on the remote host (Operate mode only).",
                "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false },
                "inputSchema": {
                    "type": "object",
                    "required": ["device_id", "key"],
                    "properties": {
                        "device_id": { "type": "string" },
                        "key": { "type": "string" },
                        "modifiers": { "type": "array", "items": { "type": "string", "enum": ["ctrl", "alt", "shift", "meta"] } },
                        "idempotency_key": { "type": "string" }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "remote_input_scroll",
                "description": "Scroll mouse wheel at a SnapshotToken-validated coordinate (Operate mode only).",
                "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false },
                "inputSchema": {
                    "type": "object",
                    "required": ["device_id", "snapshot_token", "x", "y", "delta_y"],
                    "properties": {
                        "device_id": { "type": "string" },
                        "snapshot_token": { "type": "string" },
                        "x": { "type": "number" },
                        "y": { "type": "number" },
                        "delta_x": { "type": "integer", "minimum": -120, "maximum": 120 },
                        "delta_y": { "type": "integer", "minimum": -120, "maximum": 120 },
                        "idempotency_key": { "type": "string" }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "remote_input_drag",
                "description": "Drag mouse from (start_x, start_y) to (end_x, end_y) validated against a fresh SnapshotToken (Operate mode only).",
                "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false },
                "inputSchema": {
                    "type": "object",
                    "required": ["device_id", "snapshot_token", "start_x", "start_y", "end_x", "end_y"],
                    "properties": {
                        "device_id": { "type": "string" },
                        "snapshot_token": { "type": "string" },
                        "start_x": { "type": "number" },
                        "start_y": { "type": "number" },
                        "end_x": { "type": "number" },
                        "end_y": { "type": "number" },
                        "button": { "type": "string", "enum": ["left", "right", "middle"] },
                        "idempotency_key": { "type": "string" }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "remote_terminal_exec",
                "description": "Run a shell command over the Zero-SSH remote PTY (Background or Operate mode).",
                "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": true },
                "inputSchema": {
                    "type": "object",
                    "required": ["device_id", "command"],
                    "properties": {
                        "device_id": { "type": "string" },
                        "command": { "type": "string" },
                        "idempotency_key": { "type": "string" }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "remote_validate_transfer_path",
                "description": "Validate whether a local transfer path complies with MCP filesystem sandbox boundaries.",
                "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
                "inputSchema": {
                    "type": "object",
                    "required": ["path", "is_write"],
                    "properties": {
                        "path": { "type": "string" },
                        "is_write": { "type": "boolean" }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "remote_connect_device",
                "description": "Connect to a saved, trusted, or LAN-passwordless remote device for automated inspection without credentials (Background or Operate mode). Defaults to headless=true so no desktop window steals focus on the jump host.",
                "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true },
                "inputSchema": {
                    "type": "object",
                    "required": ["device_id"],
                    "properties": {
                        "device_id": { "type": "string", "description": "Saved device UUID, device name, or EndpointId from remote_list_devices." },
                        "wait_ready_ms": { "type": "integer", "minimum": 1000, "maximum": 15000 },
                        "headless": { "type": "boolean", "description": "When true (default), connects silently in the background without opening a session window." },
                        "idempotency_key": { "type": "string" }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "remote_disconnect_device",
                "description": "Disconnect an active remote inspection session cleanly (Background or Operate mode).",
                "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false },
                "inputSchema": {
                    "type": "object",
                    "required": ["device_id"],
                    "properties": {
                        "device_id": { "type": "string" },
                        "idempotency_key": { "type": "string" }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "remote_save_screenshot",
                "description": "Save a full native-resolution lossless PNG screenshot of the remote session (or `local`) into the sandboxed `<data_dir>/mcp_screenshots/` report folder.",
                "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false },
                "inputSchema": {
                    "type": "object",
                    "required": ["device_id"],
                    "properties": {
                        "device_id": { "type": "string" },
                        "file_name": { "type": "string", "description": "Optional filename stem without path separators (e.g. `host1_disk_check`)." },
                        "subdir": { "type": "string", "description": "Optional single-level report subfolder (e.g. `2026-12-16_daily`)." }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "remote_generate_inspection_report",
                "description": "Generate a formatted inspection report (Word .docx / PDF / Markdown / PNG) with embedded high-resolution screenshots saved under `<data_dir>/mcp_screenshots/`.",
                "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false },
                "inputSchema": {
                    "type": "object",
                    "required": ["title", "items"],
                    "properties": {
                        "title": { "type": "string" },
                        "summary": { "type": "string" },
                        "format": { "type": "string", "enum": ["docx", "pdf", "markdown", "png"] },
                        "subdir": { "type": "string", "description": "Optional single-level report output subfolder under `<data_dir>/mcp_reports/`." },
                        "items": {
                            "type": "array",
                            "minItems": 1,
                            "items": {
                                "type": "object",
                                "required": ["title"],
                                "properties": {
                                    "title": { "type": "string" },
                                    "description": { "type": "string" },
                                    "screenshot_path": { "type": "string", "description": "Absolute path returned by remote_save_screenshot." }
                                },
                                "additionalProperties": false
                            }
                        }
                    },
                    "additionalProperties": false
                }
            }
        ])
    }

    fn handle_value(&self, req: Value, now: Instant) -> Value {
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-03-26",
                    "serverInfo": { "name": "nndesk-pro-mcp", "version": env!("CARGO_PKG_VERSION") },
                    "capabilities": { "tools": { "listChanged": false } },
                    "instructions": "Human-in-the-Loop Safe Remote MCP Gateway. Always capture a fresh SnapshotToken before input actions. Never retry blindly on HUMAN_PAUSED or FRAME_STALE."
                }
            }),
            "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": Self::tool_schemas() }
            }),
            "tools/call" => {
                let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
                let tool = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let res = self.dispatch_tool(tool, &args, now);
                let audit_path = self.host.protected_data_dir().join("mcp_audit.jsonl");
                let outcome = if res.get("isError").and_then(Value::as_bool) == Some(true) {
                    "error"
                } else {
                    "ok"
                };
                let _ = append_audit_record(&audit_path, tool, &args, outcome);
                json!({ "jsonrpc": "2.0", "id": id, "result": res })
            }
            _ => json_rpc_error(id, -32601, "METHOD_NOT_FOUND"),
        }
    }

    /// 原子检查并预留幂等键，执行宿主调用时释放锁。
    fn dispatch_tool(&self, tool: &str, args: &Value, now: Instant) -> Value {
        let Some(key) = args.get("idempotency_key") else {
            return self.execute_tool(tool, args, now);
        };
        let Some(key) = key.as_str().filter(|key| !key.trim().is_empty()) else {
            return tool_err("INVALID_ARGUMENTS", "invalid idempotency_key", false);
        };
        let fingerprint = self.request_hasher.hash_one((tool, args));
        {
            let mut store = self.idem.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(existing) = store.check(key, now) {
                if existing.fingerprint != fingerprint {
                    return tool_err(
                        "IDEMPOTENCY_CONFLICT",
                        "key belongs to another request",
                        false,
                    );
                }
                return existing
                    .response
                    .clone()
                    .unwrap_or_else(|| tool_err("IN_FLIGHT", "request still running", true));
            }
            if !store.reserve(key.to_owned(), fingerprint, now) {
                return tool_err("BUSY", "too many pending requests", false);
            }
        }
        let result = self.execute_tool(tool, args, now);
        let state = if result["structuredContent"]["dirty"] == true {
            IdemOutcomeState::FailedDirty
        } else if result["isError"] == true {
            IdemOutcomeState::FailedClean
        } else {
            IdemOutcomeState::Succeeded
        };
        let mut store = self.idem.lock().unwrap_or_else(|p| p.into_inner());
        store.complete(key, state, result.clone(), now.max(Instant::now()));
        result
    }

    /// 集中处理工具调用，使参数错误等提前返回也能结束幂等记录。
    fn execute_tool(&self, tool: &str, args: &Value, now: Instant) -> Value {
        match tool {
            "remote_list_devices" => tool_ok(self.host.list_devices()),
            "remote_get_control_state" => {
                self.sync_external_human_authority(now);
                let t = self.triad.lock().unwrap_or_else(|p| p.into_inner());
                tool_ok(json!({
                    "bridge_connected": self.host.is_bridge_connected(),
                    "mode": t.mode(),
                    "paused_by_human": t.is_paused(),
                    "holder": t.holder(),
                }))
            }
            "remote_uu_engine_status" => {
                let (cfg, tele) = self.host.uu_engine_status();
                tool_ok(json!({
                    "bridge_connected": self.host.is_bridge_connected(),
                    "config": cfg,
                    "telemetry": tele,
                }))
            }
            "remote_capture_snapshot" => {
                let Some(device_id) = args.get("device_id").and_then(Value::as_str) else {
                    return tool_err("INVALID_ARGUMENTS", "missing device_id", false);
                };
                let include_img = args
                    .get("include_image_base64")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match self.host.capture_frame_meta(device_id) {
                    Ok((epoch, dhash64, sw, sh, iw, ih)) => {
                        let mut snaps = self.snapshots.lock().unwrap_or_else(|p| p.into_inner());
                        let rec = snaps.issue(device_id, epoch, dhash64, sw, sh, iw, ih, now);
                        let png_b64 = if include_img {
                            self.host.capture_snapshot_image_b64(device_id)
                        } else {
                            None
                        };
                        tool_ok(json!({
                            "snapshot_token": rec.token,
                            "epoch": rec.epoch,
                            "dhash64": format!("{:016x}", rec.dhash64),
                            "source_size": [rec.source_width, rec.source_height],
                            "image_size": [rec.image_width, rec.image_height],
                            "png_base64": png_b64,
                        }))
                    }
                    Err(e) => tool_err("CAPTURE_FAILED", &e, false),
                }
            }
            "remote_inspect_ui_tree" => {
                let Some(device_id) = args.get("device_id").and_then(Value::as_str) else {
                    return tool_err("INVALID_ARGUMENTS", "missing device_id", false);
                };
                let max_nodes = args
                    .get("max_nodes")
                    .and_then(Value::as_u64)
                    .map(|v| v.clamp(1, 256) as u16)
                    .unwrap_or(64);
                match self.host.inspect_ui_tree(device_id, max_nodes) {
                    Ok(tree) => tool_ok(tree),
                    Err(e) => tool_err("UI_TREE_FAILED", &e, false),
                }
            }
            "remote_input_click" => self.handle_input_click(args, now),
            "remote_input_type" => self.handle_input_type(args, now),
            "remote_input_key" => self.handle_input_key(args, now),
            "remote_input_scroll" => self.handle_input_scroll(args, now),
            "remote_input_drag" => self.handle_input_drag(args, now),
            "remote_terminal_exec" => self.handle_terminal_exec(args, now),
            "remote_validate_transfer_path" => {
                let path = args.get("path").and_then(Value::as_str).unwrap_or("");
                let is_write = args
                    .get("is_write")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match validate_mcp_transfer_path(path, &self.host.protected_data_dir(), is_write) {
                    Ok(canon) => tool_ok(json!({ "allowed": true, "canonical": canon })),
                    Err(code) => tool_err(code, "path denied by MCP sandbox", false),
                }
            }
            "remote_connect_device" => {
                self.sync_external_human_authority(now);
                {
                    let mut triad = self.triad.lock().unwrap_or_else(|p| p.into_inner());
                    if let Err(code) = triad.authorize(ControlMode::Background, now) {
                        return tool_err(
                            code,
                            "background or operate control required and must not be paused",
                            false,
                        );
                    }
                }
                let Some(device_id) = args
                    .get("device_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return tool_err("INVALID_ARGUMENTS", "missing device_id", false);
                };
                let wait_ready_ms = args
                    .get("wait_ready_ms")
                    .and_then(Value::as_u64)
                    .map(|v| v.clamp(1_000, 15_000) as u32)
                    .unwrap_or(8_000);
                let headless = args
                    .get("headless")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                match self
                    .host
                    .connect_device_with_options(device_id, wait_ready_ms, headless)
                {
                    Ok(val) => tool_ok(val),
                    Err(e) => tool_err("CONNECT_FAILED", &e, true),
                }
            }
            "remote_disconnect_device" => {
                self.sync_external_human_authority(now);
                {
                    let mut triad = self.triad.lock().unwrap_or_else(|p| p.into_inner());
                    if let Err(code) = triad.authorize(ControlMode::Background, now) {
                        return tool_err(
                            code,
                            "background or operate control required and must not be paused",
                            false,
                        );
                    }
                }
                let Some(device_id) = args
                    .get("device_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return tool_err("INVALID_ARGUMENTS", "missing device_id", false);
                };
                match self.host.disconnect_device(device_id) {
                    Ok(msg) => tool_ok(json!({ "ok": true, "device_id": device_id, "message": msg })),
                    Err(e) => tool_err("DISCONNECT_FAILED", &e, false),
                }
            }
            "remote_save_screenshot" => {
                self.sync_external_human_authority(now);
                if self.triad.lock().unwrap_or_else(|p| p.into_inner()).is_paused() {
                    return tool_err("HUMAN_PAUSED", "human takeover paused MCP capture", false);
                }
                let Some(device_id) = args
                    .get("device_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return tool_err("INVALID_ARGUMENTS", "missing device_id", false);
                };
                let file_name = args.get("file_name").and_then(Value::as_str);
                let subdir = args.get("subdir").and_then(Value::as_str);
                match self.host.save_screenshot(device_id, file_name, subdir) {
                    Ok(val) => tool_ok(val),
                    Err(e) => tool_err("SAVE_SCREENSHOT_FAILED", &e, false),
                }
            }
            "remote_generate_inspection_report" => {
                self.sync_external_human_authority(now);
                if self.triad.lock().unwrap_or_else(|p| p.into_inner()).is_paused() {
                    return tool_err(
                        "HUMAN_PAUSED",
                        "human takeover paused inspection report generation",
                        false,
                    );
                }
                let Some(title) = args
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return tool_err("INVALID_ARGUMENTS", "missing title", false);
                };
                let summary = args.get("summary").and_then(Value::as_str);
                let format = args
                    .get("format")
                    .and_then(Value::as_str)
                    .unwrap_or("docx");
                let subdir = args.get("subdir").and_then(Value::as_str);
                let Some(raw_items) = args.get("items").and_then(Value::as_array) else {
                    return tool_err("INVALID_ARGUMENTS", "missing items array", false);
                };
                if raw_items.is_empty() || raw_items.len() > 200 {
                    return tool_err(
                        "INVALID_ARGUMENTS",
                        "items must contain between 1 and 200 entries",
                        false,
                    );
                }
                let mut items = Vec::with_capacity(raw_items.len());
                for raw in raw_items {
                    let Some(item_title) = raw
                        .get("title")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        return tool_err("INVALID_ARGUMENTS", "every item requires title", false);
                    };
                    let description = raw
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let screenshot_path = raw
                        .get("screenshot_path")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    items.push(nndesk_domain::McpInspectionReportItem {
                        title: item_title.to_owned(),
                        description,
                        screenshot_path,
                    });
                }
                match self
                    .host
                    .generate_inspection_report(title, summary, format, subdir, items)
                {
                    Ok(val) => tool_ok(val),
                    Err(e) => tool_err("REPORT_EXPORT_FAILED", &e, false),
                }
            }
            _ => tool_err("UNKNOWN_TOOL", "tool not found", false),
        }
    }

    /// 从桌面端本地 IPC 同步人工授权等级与物理输入熔断态（仅本地人工 UI 可授出更高等级）。
    fn sync_external_human_authority(&self, now: Instant) {
        if let Some((ext_level, paused)) = self.host.external_human_state() {
            let mapped = match ext_level {
                McpControlLevel::View => ControlMode::View,
                McpControlLevel::Background => ControlMode::Background,
                McpControlLevel::Operate => ControlMode::Operate,
            };
            let mut t = self.triad.lock().unwrap_or_else(|p| p.into_inner());
            if t.mode() != mapped {
                t.human_grant(mapped, "desktop-ui", now);
            }
            if paused {
                t.human_pause();
            } else {
                // 桌面端本地人工已显式点击「恢复 AI」：必须把解除暂停同步到本进程状态机，
                // 否则首次动鼠熔断后模型将永久收到 HUMAN_PAUSED。
                t.human_resume(now);
            }
            return;
        }
        if let Some(ext_level) = self.host.external_authorized_mode() {
            let mapped = match ext_level {
                McpControlLevel::View => ControlMode::View,
                McpControlLevel::Background => ControlMode::Background,
                McpControlLevel::Operate => ControlMode::Operate,
            };
            if let Ok(mut t) = self.triad.lock()
                && t.mode() != mapped
            {
                t.human_grant(mapped, "desktop-ui", now);
            }
        }
        if self.host.is_human_paused_externally() {
            self.human_pause_control();
        }
    }

    /// 注入前核对当前设备及画面尺寸，避免在错误的桌面执行。
    fn handle_input_click(&self, args: &Value, now: Instant) -> Value {
        self.sync_external_human_authority(now);
        {
            let mut triad = self.triad.lock().unwrap_or_else(|p| p.into_inner());
            if let Err(code) = triad.authorize(ControlMode::Operate, now) {
                return tool_err(
                    code,
                    "operate control required and must not be paused",
                    false,
                );
            }
        }
        let Some(device_id) = args.get("device_id").and_then(Value::as_str) else {
            return tool_err("INVALID_ARGUMENTS", "missing device_id", false);
        };
        let Some(token) = args.get("snapshot_token").and_then(Value::as_str) else {
            return tool_err("INVALID_ARGUMENTS", "missing snapshot_token", false);
        };
        let Some(x) = args.get("x").and_then(Value::as_f64) else {
            return tool_err("INVALID_ARGUMENTS", "missing x", false);
        };
        let Some(y) = args.get("y").and_then(Value::as_f64) else {
            return tool_err("INVALID_ARGUMENTS", "missing y", false);
        };
        let button = args.get("button").and_then(Value::as_str).unwrap_or("left");

        let Ok(frame) = self.host.capture_frame_meta(device_id) else {
            return tool_err("FRAME_STALE", "failed to verify current frame", false);
        };
        let projected = {
            let snaps = self.snapshots.lock().unwrap_or_else(|p| p.into_inner());
            match snaps.validate_frame(token, device_id, frame, now) {
                Ok(rec) => match SnapshotTokenStore::project_point(rec, x, y) {
                    Ok(pt) => pt,
                    Err(code) => return tool_err(code, "invalid coordinates", false),
                },
                Err(code) => return tool_err(code, "snapshot expired or screen mutated", false),
            }
        };

        match self.host.inject_click(device_id, projected, button) {
            Ok(()) => tool_ok(json!({
                "ok": true,
                "projected": { "x": projected.x, "y": projected.y },
                "button": button
            })),
            Err(e) => tool_err("INJECT_FAILED", &e, true),
        }
    }

    fn handle_input_type(&self, args: &Value, now: Instant) -> Value {
        self.sync_external_human_authority(now);
        {
            let mut triad = self.triad.lock().unwrap_or_else(|p| p.into_inner());
            if let Err(code) = triad.authorize(ControlMode::Operate, now) {
                return tool_err(
                    code,
                    "operate control required and must not be paused",
                    false,
                );
            }
        }
        let Some(device_id) = args.get("device_id").and_then(Value::as_str) else {
            return tool_err("INVALID_ARGUMENTS", "missing device_id", false);
        };
        let Some(text) = args.get("text").and_then(Value::as_str) else {
            return tool_err("INVALID_ARGUMENTS", "missing text", false);
        };
        if text.is_empty() || text.len() > 1024 {
            return tool_err("INVALID_ARGUMENTS", "text must be 1..=1024 bytes", false);
        }
        match self.host.inject_type(device_id, text) {
            Ok(()) => tool_ok(json!({ "ok": true, "chars": text.chars().count() })),
            Err(e) => tool_err("INJECT_FAILED", &e, true),
        }
    }

    fn handle_input_key(&self, args: &Value, now: Instant) -> Value {
        self.sync_external_human_authority(now);
        {
            let mut triad = self.triad.lock().unwrap_or_else(|p| p.into_inner());
            if let Err(code) = triad.authorize(ControlMode::Operate, now) {
                return tool_err(
                    code,
                    "operate control required and must not be paused",
                    false,
                );
            }
        }
        let Some(device_id) = args.get("device_id").and_then(Value::as_str) else {
            return tool_err("INVALID_ARGUMENTS", "missing device_id", false);
        };
        let Some(key) = args.get("key").and_then(Value::as_str) else {
            return tool_err("INVALID_ARGUMENTS", "missing key", false);
        };
        let modifiers: Vec<String> = args
            .get("modifiers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        match self.host.inject_key(device_id, key, &modifiers) {
            Ok(()) => tool_ok(json!({ "ok": true, "key": key, "modifiers": modifiers })),
            Err(e) => tool_err("INJECT_FAILED", &e, true),
        }
    }

    /// 注入前核对当前设备及画面尺寸，避免在错误的桌面执行。
    fn handle_input_scroll(&self, args: &Value, now: Instant) -> Value {
        self.sync_external_human_authority(now);
        {
            let mut triad = self.triad.lock().unwrap_or_else(|p| p.into_inner());
            if let Err(code) = triad.authorize(ControlMode::Operate, now) {
                return tool_err(
                    code,
                    "operate control required and must not be paused",
                    false,
                );
            }
        }
        let Some(device_id) = args.get("device_id").and_then(Value::as_str) else {
            return tool_err("INVALID_ARGUMENTS", "missing device_id", false);
        };
        let Some(token) = args.get("snapshot_token").and_then(Value::as_str) else {
            return tool_err("INVALID_ARGUMENTS", "missing snapshot_token", false);
        };
        let Some(x) = args.get("x").and_then(Value::as_f64) else {
            return tool_err("INVALID_ARGUMENTS", "missing x", false);
        };
        let Some(y) = args.get("y").and_then(Value::as_f64) else {
            return tool_err("INVALID_ARGUMENTS", "missing y", false);
        };
        let delta_x = args
            .get("delta_x")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(-120, 120) as i16;
        let delta_y = args
            .get("delta_y")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(-120, 120) as i16;

        let Ok(frame) = self.host.capture_frame_meta(device_id) else {
            return tool_err("FRAME_STALE", "failed to verify current frame", false);
        };
        let projected = {
            let snaps = self.snapshots.lock().unwrap_or_else(|p| p.into_inner());
            match snaps.validate_frame(token, device_id, frame, now) {
                Ok(rec) => match SnapshotTokenStore::project_point(rec, x, y) {
                    Ok(pt) => pt,
                    Err(code) => return tool_err(code, "invalid coordinates", false),
                },
                Err(code) => return tool_err(code, "snapshot expired or screen mutated", false),
            }
        };
        match self
            .host
            .inject_scroll(device_id, projected, delta_x, delta_y)
        {
            Ok(()) => tool_ok(json!({
                "ok": true,
                "projected": { "x": projected.x, "y": projected.y },
                "delta_x": delta_x,
                "delta_y": delta_y
            })),
            Err(e) => tool_err("INJECT_FAILED", &e, true),
        }
    }

    /// 注入前核对当前设备及画面尺寸，避免在错误的桌面执行。
    fn handle_input_drag(&self, args: &Value, now: Instant) -> Value {
        self.sync_external_human_authority(now);
        {
            let mut triad = self.triad.lock().unwrap_or_else(|p| p.into_inner());
            if let Err(code) = triad.authorize(ControlMode::Operate, now) {
                return tool_err(
                    code,
                    "operate control required and must not be paused",
                    false,
                );
            }
        }
        let Some(device_id) = args.get("device_id").and_then(Value::as_str) else {
            return tool_err("INVALID_ARGUMENTS", "missing device_id", false);
        };
        let Some(token) = args.get("snapshot_token").and_then(Value::as_str) else {
            return tool_err("INVALID_ARGUMENTS", "missing snapshot_token", false);
        };
        let (Some(sx), Some(sy), Some(ex), Some(ey)) = (
            args.get("start_x").and_then(Value::as_f64),
            args.get("start_y").and_then(Value::as_f64),
            args.get("end_x").and_then(Value::as_f64),
            args.get("end_y").and_then(Value::as_f64),
        ) else {
            return tool_err(
                "INVALID_ARGUMENTS",
                "missing start_x/start_y/end_x/end_y",
                false,
            );
        };
        let button = args.get("button").and_then(Value::as_str).unwrap_or("left");

        let Ok(frame) = self.host.capture_frame_meta(device_id) else {
            return tool_err("FRAME_STALE", "failed to verify current frame", false);
        };
        let (start_pt, end_pt) = {
            let snaps = self.snapshots.lock().unwrap_or_else(|p| p.into_inner());
            match snaps.validate_frame(token, device_id, frame, now) {
                Ok(rec) => {
                    let s = match SnapshotTokenStore::project_point(rec, sx, sy) {
                        Ok(pt) => pt,
                        Err(code) => return tool_err(code, "invalid start coordinates", false),
                    };
                    let e = match SnapshotTokenStore::project_point(rec, ex, ey) {
                        Ok(pt) => pt,
                        Err(code) => return tool_err(code, "invalid end coordinates", false),
                    };
                    (s, e)
                }
                Err(code) => return tool_err(code, "snapshot expired or screen mutated", false),
            }
        };
        match self.host.inject_drag(device_id, start_pt, end_pt, button) {
            Ok(()) => tool_ok(json!({
                "ok": true,
                "start": { "x": start_pt.x, "y": start_pt.y },
                "end": { "x": end_pt.x, "y": end_pt.y },
                "button": button
            })),
            Err(e) => tool_err("INJECT_FAILED", &e, true),
        }
    }

    fn handle_terminal_exec(&self, args: &Value, now: Instant) -> Value {
        self.sync_external_human_authority(now);
        {
            let mut triad = self.triad.lock().unwrap_or_else(|p| p.into_inner());
            if let Err(code) = triad.authorize(ControlMode::Background, now) {
                return tool_err(code, "background or operate control required", false);
            }
        }
        let Some(device_id) = args.get("device_id").and_then(Value::as_str) else {
            return tool_err("INVALID_ARGUMENTS", "missing device_id", false);
        };
        let Some(command) = args.get("command").and_then(Value::as_str) else {
            return tool_err("INVALID_ARGUMENTS", "missing command", false);
        };
        match self.host.exec_terminal(device_id, command) {
            Ok(stdout) => tool_ok(json!({ "stdout": stdout })),
            Err(e) => tool_err("EXEC_FAILED", &e, true),
        }
    }
}

fn tool_ok(payload: Value) -> Value {
    json!({
        "isError": false,
        "content": [{ "type": "text", "text": payload.to_string() }],
        "structuredContent": payload
    })
}

fn tool_err(code: &str, message: &str, dirty: bool) -> Value {
    let payload = json!({ "code": code, "message": message, "dirty": dirty });
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": payload.to_string() }],
        "structuredContent": payload
    })
}

fn json_rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

fn json_depth(v: &Value) -> usize {
    match v {
        Value::Array(arr) => 1 + arr.iter().map(json_depth).max().unwrap_or(0),
        Value::Object(map) => 1 + map.values().map(json_depth).max().unwrap_or(0),
        _ => 1,
    }
}
