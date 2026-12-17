//! 桌面端本地人工「恢复 AI」必须把解除暂停同步回 MCP 协议状态机（否则首次动鼠熔断后永久 HUMAN_PAUSED）。

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use nndesk_domain::{McpControlLevel, UuEngineConfig, UuEngineTelemetry};
use nndesk_mcp::{
    policy::ControlMode,
    protocol::{McpAdapterEngine, McpBackendHost},
    snapshot::ProjectedPoint,
};
use serde_json::{Value, json};

struct LiveHumanHost {
    level: Mutex<McpControlLevel>,
    paused: Mutex<bool>,
    clicks: AtomicU64,
}

impl McpBackendHost for LiveHumanHost {
    fn protected_data_dir(&self) -> PathBuf {
        std::env::temp_dir()
    }
    fn external_human_state(&self) -> Option<(McpControlLevel, bool)> {
        Some((*self.level.lock().unwrap(), *self.paused.lock().unwrap()))
    }
    fn list_devices(&self) -> Value {
        json!([])
    }
    fn uu_engine_status(&self) -> (UuEngineConfig, UuEngineTelemetry) {
        (UuEngineConfig::off(), UuEngineTelemetry::default())
    }
    fn capture_frame_meta(
        &self,
        _device_id: &str,
    ) -> Result<(u64, u64, u32, u32, u32, u32), String> {
        Ok((1, 0, 1920, 1080, 960, 540))
    }
    fn inject_click(
        &self,
        _device_id: &str,
        _point: ProjectedPoint,
        _button: &str,
    ) -> Result<(), String> {
        self.clicks.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
    fn exec_terminal(&self, _device_id: &str, command: &str) -> Result<String, String> {
        Ok(format!("ran:{command}"))
    }
}

#[test]
fn local_resume_clears_physical_pause_in_mcp_engine() {
    let host = Arc::new(LiveHumanHost {
        level: Mutex::new(McpControlLevel::Operate),
        paused: Mutex::new(false),
        clicks: AtomicU64::new(0),
    });
    let engine = McpAdapterEngine::new(host.clone());
    let now = Instant::now();
    let call = |name: &str, arguments: Value| {
        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        });
        engine.handle_raw_request(&request.to_string(), now)["result"]["structuredContent"].clone()
    };
    let token = call("remote_capture_snapshot", json!({"device_id": "dev"}))["snapshot_token"]
        .as_str()
        .unwrap()
        .to_owned();

    // 本地人工动鼠 -> HUMAN_PAUSED
    *host.paused.lock().unwrap() = true;
    let denied = call(
        "remote_input_click",
        json!({"device_id":"dev", "snapshot_token":token, "x":10, "y":10}),
    );
    assert_eq!(denied["code"], "HUMAN_PAUSED");

    // 本地人工点击「恢复 AI」 -> 下一次工具调用必须恢复可执行
    *host.paused.lock().unwrap() = false;
    let resumed = call(
        "remote_input_click",
        json!({"device_id":"dev", "snapshot_token":token, "x":10, "y":10}),
    );
    assert_eq!(resumed["ok"], true);
    assert_eq!(host.clicks.load(Ordering::Acquire), 1);

    // 桌面端切回只读观察 -> 必须即时拒绝输入
    *host.level.lock().unwrap() = McpControlLevel::View;
    let denied_again = call(
        "remote_input_click",
        json!({"device_id":"dev", "snapshot_token":token, "x":10, "y":10}),
    );
    assert_eq!(denied_again["code"], "CONTROL_MODE_DENIED");
    assert_eq!(host.clicks.load(Ordering::Acquire), 1);

    // 前置条件：引擎本地仍能授予 Operate（确保前面的拒绝确实来自同步状态而非本地未授权）
    engine.human_grant_control(ControlMode::Operate, "tester", now);
    *host.level.lock().unwrap() = McpControlLevel::Operate;
    let allowed = call(
        "remote_input_click",
        json!({"device_id":"dev", "snapshot_token":token, "x":10, "y":10}),
    );
    assert_eq!(allowed["ok"], true);
}
