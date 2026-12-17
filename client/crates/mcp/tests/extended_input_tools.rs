use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};

use nndesk_domain::{UuEngineConfig, UuEngineTelemetry};
use nndesk_mcp::{
    policy::ControlMode,
    protocol::{McpAdapterEngine, McpBackendHost},
    snapshot::ProjectedPoint,
};
use serde_json::{Value, json};

#[derive(Default)]
struct MockInputHost {
    events: Mutex<Vec<String>>,
}

impl McpBackendHost for MockInputHost {
    fn protected_data_dir(&self) -> PathBuf {
        std::env::temp_dir().join("nndesk-mcp-ext-test")
    }
    fn list_devices(&self) -> Value {
        json!({ "devices": [] })
    }
    fn uu_engine_status(&self) -> (UuEngineConfig, UuEngineTelemetry) {
        (UuEngineConfig::default(), UuEngineTelemetry::default())
    }
    fn capture_frame_meta(
        &self,
        _device_id: &str,
    ) -> Result<(u64, u64, u32, u32, u32, u32), String> {
        Ok((1, 0xAAAA_BBBB_CCCC_DDDD, 1920, 1080, 1920, 1080))
    }
    fn inject_click(&self, _device_id: &str, pt: ProjectedPoint, btn: &str) -> Result<(), String> {
        self.events
            .lock()
            .unwrap()
            .push(format!("click:{}:{}:{}", pt.x, pt.y, btn));
        Ok(())
    }
    fn inject_type(&self, _device_id: &str, text: &str) -> Result<(), String> {
        self.events.lock().unwrap().push(format!("type:{text}"));
        Ok(())
    }
    fn inject_key(&self, _device_id: &str, key: &str, mods: &[String]) -> Result<(), String> {
        self.events
            .lock()
            .unwrap()
            .push(format!("key:{}:{:?}", key, mods));
        Ok(())
    }
    fn inject_scroll(
        &self,
        _device_id: &str,
        pt: ProjectedPoint,
        dx: i16,
        dy: i16,
    ) -> Result<(), String> {
        self.events
            .lock()
            .unwrap()
            .push(format!("scroll:{}:{}:{}:{}", pt.x, pt.y, dx, dy));
        Ok(())
    }
    fn inject_drag(
        &self,
        _device_id: &str,
        start: ProjectedPoint,
        end: ProjectedPoint,
        btn: &str,
    ) -> Result<(), String> {
        self.events.lock().unwrap().push(format!(
            "drag:{},{}->{},{}:{}",
            start.x, start.y, end.x, end.y, btn
        ));
        Ok(())
    }
    fn exec_terminal(&self, _device_id: &str, _command: &str) -> Result<String, String> {
        Ok("ok".to_owned())
    }
}

#[test]
fn extended_mcp_input_tools_enforce_operate_and_dispatch() {
    let host = Arc::new(MockInputHost::default());
    let engine = McpAdapterEngine::new(host.clone());
    let now = Instant::now();

    // 默认 View 模式下禁止键盘输入
    let denied = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "remote_input_type", "arguments": { "device_id": "dev1", "text": "hello" } }
        })
        .to_string(),
        now,
    );
    assert_eq!(denied["result"]["isError"], true);

    // 本地人工授出 Operate 后，获取快照并测试 type / key / scroll / drag
    engine.human_grant_control(ControlMode::Operate, "local-human", now);
    let snap = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "remote_capture_snapshot", "arguments": { "device_id": "dev1" } }
        })
        .to_string(),
        now,
    );
    let token = snap["result"]["structuredContent"]["snapshot_token"]
        .as_str()
        .expect("snapshot_token")
        .to_owned();

    let r_type = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "remote_input_type", "arguments": { "device_id": "dev1", "text": "nnDesk" } }
        })
        .to_string(),
        now,
    );
    assert_eq!(r_type["result"]["isError"], false);

    let r_key = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": { "name": "remote_input_key", "arguments": { "device_id": "dev1", "key": "c", "modifiers": ["ctrl"] } }
        })
        .to_string(),
        now,
    );
    assert_eq!(r_key["result"]["isError"], false);

    let r_scroll = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": { "name": "remote_input_scroll", "arguments": { "device_id": "dev1", "snapshot_token": token, "x": 400, "y": 300, "delta_y": -3 } }
        })
        .to_string(),
        now,
    );
    assert_eq!(r_scroll["result"]["isError"], false);

    let r_drag = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": { "name": "remote_input_drag", "arguments": { "device_id": "dev1", "snapshot_token": token, "start_x": 100, "start_y": 100, "end_x": 500, "end_y": 400 } }
        })
        .to_string(),
        now,
    );
    assert_eq!(r_drag["result"]["isError"], false);

    let evs = host.events.lock().unwrap();
    assert_eq!(evs.len(), 4);
    assert_eq!(evs[0], "type:nnDesk");
    assert!(evs[1].starts_with("key:c:"));
    assert!(evs[2].starts_with("scroll:400:300:0:-3"));
    assert!(evs[3].starts_with("drag:100,100->500,400:left"));
}
