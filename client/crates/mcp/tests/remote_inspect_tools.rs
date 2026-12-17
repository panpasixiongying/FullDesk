//! MCP 自动巡检三项新工具（`remote_connect_device`、`remote_disconnect_device`、`remote_save_screenshot`）权限与契约回归测试。

use std::{path::PathBuf, sync::Arc, time::Instant};

use nndesk_domain::{UuEngineConfig, UuEngineTelemetry};
use nndesk_mcp::{
    policy::ControlMode,
    protocol::{McpAdapterEngine, McpBackendHost},
    snapshot::ProjectedPoint,
};
use serde_json::{Value, json};

struct MockInspectHost {
    data_dir: PathBuf,
}

impl McpBackendHost for MockInspectHost {
    fn protected_data_dir(&self) -> PathBuf {
        self.data_dir.clone()
    }
    fn is_bridge_connected(&self) -> bool {
        true
    }
    fn list_devices(&self) -> Value {
        json!({ "devices": [{ "device_id": "srv-01", "name": "Prod-01", "online": true }] })
    }
    fn uu_engine_status(&self) -> (UuEngineConfig, UuEngineTelemetry) {
        (UuEngineConfig::default(), UuEngineTelemetry::default())
    }
    fn capture_frame_meta(
        &self,
        _device_id: &str,
    ) -> Result<(u64, u64, u32, u32, u32, u32), String> {
        Ok((1, 0x1234, 1920, 1080, 960, 540))
    }
    fn inject_click(
        &self,
        _device_id: &str,
        _point: ProjectedPoint,
        _button: &str,
    ) -> Result<(), String> {
        Ok(())
    }
    fn exec_terminal(&self, _device_id: &str, _command: &str) -> Result<String, String> {
        Ok("ok".to_owned())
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
        Ok(json!({
            "ok": true,
            "device_id": device_id,
            "session_id": "sess-99",
            "wait_ready_ms": wait_ready_ms,
            "headless": headless,
            "has_frame": true
        }))
    }
    fn disconnect_device(&self, device_id: &str) -> Result<String, String> {
        Ok(format!("disconnected {device_id}"))
    }
    fn save_screenshot(
        &self,
        device_id: &str,
        file_name: Option<&str>,
        subdir: Option<&str>,
    ) -> Result<Value, String> {
        Ok(json!({
            "ok": true,
            "device_id": device_id,
            "path": format!("{}/{}/{}.png", self.data_dir.display(), subdir.unwrap_or("mcp_screenshots"), file_name.unwrap_or("inspect")),
            "resolution": [1920, 1080],
            "file_size_bytes": 42000
        }))
    }
    fn generate_inspection_report(
        &self,
        title: &str,
        _summary: Option<&str>,
        format: &str,
        subdir: Option<&str>,
        items: Vec<nndesk_domain::McpInspectionReportItem>,
    ) -> Result<Value, String> {
        Ok(json!({
            "ok": true,
            "path": format!("{}/mcp_reports/{}/{}.{}", self.data_dir.display(), subdir.unwrap_or("daily"), title, format),
            "format": format,
            "item_count": items.len(),
            "file_size_bytes": 12345
        }))
    }
}

#[test]
fn mcp_inspect_tools_expose_schemas_and_enforce_human_authority() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "nndesk_mcp_inspect_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let engine = McpAdapterEngine::new(Arc::new(MockInspectHost {
        data_dir: tmp_dir.clone(),
    }));
    let now = Instant::now();

    // 1. tools/list 必须暴露 3 个巡检新工具且严禁暴露任何密码/PIN 字段
    let list_req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string();
    let list_resp = engine.handle_raw_request(&list_req, now);
    let tools = list_resp["result"]["tools"].as_array().expect("tools array");
    for name in [
        "remote_connect_device",
        "remote_disconnect_device",
        "remote_save_screenshot",
        "remote_generate_inspection_report",
    ] {
        let schema = tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("tools/list 缺少 {name}"));
        let props = schema["inputSchema"]["properties"].to_string();
        assert!(!props.contains("password") && !props.contains("pin") && !props.contains("credential"));
    }

    // 2. 默认 View 只读模式下拒绝连接/断开，但放行只读高清截图落盘
    let conn_denied = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "remote_connect_device", "arguments": { "device_id": "srv-01" } }
        })
        .to_string(),
        now,
    );
    assert_eq!(conn_denied["result"]["isError"], true);

    let shot_ok = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "remote_save_screenshot",
                "arguments": { "device_id": "srv-01", "file_name": "disk_check", "subdir": "daily" }
            }
        })
        .to_string(),
        now,
    );
    assert_ne!(shot_ok["result"]["isError"], true);
    assert_eq!(shot_ok["result"]["structuredContent"]["ok"], true);

    // 3. 本地人工授予 Background/Operate 后放行自动连接与断开
    engine.human_grant_control(ControlMode::Operate, "operator", now);
    let conn_ok = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "remote_connect_device", "arguments": { "device_id": "srv-01", "wait_ready_ms": 5000 } }
        })
        .to_string(),
        now,
    );
    assert_ne!(conn_ok["result"]["isError"], true);
    assert_eq!(conn_ok["result"]["structuredContent"]["session_id"], "sess-99");
    assert_eq!(conn_ok["result"]["structuredContent"]["headless"], true);

    let report_ok = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0",
            "id": 41,
            "method": "tools/call",
            "params": {
                "name": "remote_generate_inspection_report",
                "arguments": {
                    "title": "机房巡检日报",
                    "summary": "全量健康",
                    "format": "docx",
                    "items": [
                        { "title": "磁盘空间检查", "description": "C 盘剩余 68%" }
                    ]
                }
            }
        })
        .to_string(),
        now,
    );
    assert_ne!(report_ok["result"]["isError"], true);
    assert_eq!(report_ok["result"]["structuredContent"]["format"], "docx");
    assert_eq!(report_ok["result"]["structuredContent"]["item_count"], 1);

    let disc_ok = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "remote_disconnect_device", "arguments": { "device_id": "srv-01" } }
        })
        .to_string(),
        now,
    );
    assert_ne!(disc_ok["result"]["isError"], true);

    // 4. 人工动鼠熔断后，连高清截图落盘也必须 fail-closed
    engine.human_pause_control();
    let shot_paused = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": { "name": "remote_save_screenshot", "arguments": { "device_id": "srv-01" } }
        })
        .to_string(),
        now,
    );
    assert_eq!(shot_paused["result"]["isError"], true);
    let _ = std::fs::remove_dir_all(&tmp_dir);
}
