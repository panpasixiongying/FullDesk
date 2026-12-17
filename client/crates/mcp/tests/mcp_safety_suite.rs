//! `nndesk-mcp` 双层安全 AI MCP Gateway 集成安全测试套件。
//! @author kongweiguang

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use nndesk_domain::{UuEngineConfig, UuEngineTelemetry};
use nndesk_mcp::{
    audit::redact_sensitive_audit_value,
    policy::{ControlMode, validate_mcp_transfer_path},
    protocol::{McpAdapterEngine, McpBackendHost},
    snapshot::ProjectedPoint,
};
use serde_json::{Value, json};
use uuid::Uuid;

struct MockMcpHost {
    dir: PathBuf,
    epoch: AtomicU64,
    dhash: AtomicU64,
    clicks: AtomicU64,
}

/// 操作参数可能直接包含用户私密数据，审计中只保留字段名。
#[test]
fn audit_masks_input_and_commands() {
    let args = json!({"text":"private", "command":"private",
        "idempotency_key":"private", "key":"private", "device_id":"visible"});
    let redacted = redact_sensitive_audit_value(&args);
    assert!(!redacted.to_string().contains("private"));
    assert_eq!(redacted["device_id"], "visible");
}

/// 满容量时保留进行中的请求，完成后才可回收名额。
#[test]
fn pending_requests_survive_cache_pressure() {
    use nndesk_mcp::idem::{IDEM_MAX_ENTRIES, IdemOutcomeState, IdemStore};
    let mut store = IdemStore::default();
    let now = Instant::now();
    for i in 0..IDEM_MAX_ENTRIES {
        assert!(store.reserve(i.to_string(), 1, now));
    }
    let later = now + Duration::from_secs(301);
    assert!(!store.reserve("extra".into(), 1, later));
    store.complete("1", IdemOutcomeState::Succeeded, json!(true), later);
    assert!(store.reserve("extra".into(), 1, later));
    assert!(store.check("1", later).is_none());
    assert!(store.check("0", later).is_some());
}

impl McpBackendHost for MockMcpHost {
    fn protected_data_dir(&self) -> PathBuf {
        self.dir.clone()
    }

    fn list_devices(&self) -> Value {
        json!([{ "id": "dev-1", "name": "RTX-5090-Rig", "online": true }])
    }

    fn uu_engine_status(&self) -> (UuEngineConfig, UuEngineTelemetry) {
        let cfg = UuEngineConfig::balanced();
        (
            cfg.clone(),
            UuEngineTelemetry {
                enabled: true,
                active_count: cfg.active_algorithm_count(),
                ..UuEngineTelemetry::default()
            },
        )
    }

    fn capture_frame_meta(
        &self,
        _device_id: &str,
    ) -> Result<(u64, u64, u32, u32, u32, u32), String> {
        Ok((
            self.epoch.load(Ordering::Acquire),
            self.dhash.load(Ordering::Acquire),
            3840,
            2160,
            1280,
            720,
        ))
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

/// 同一幂等键不得复用其他请求的结果，截图也必须绑定设备。
#[test]
fn request_identity_is_checked() {
    let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
    std::fs::create_dir_all(&dir).unwrap();
    let host = Arc::new(MockMcpHost {
        dir: dir.clone(),
        epoch: AtomicU64::new(1),
        dhash: AtomicU64::new(42),
        clicks: AtomicU64::new(0),
    });
    let engine = McpAdapterEngine::new(host.clone());
    let now = Instant::now();
    engine.human_grant_control(ControlMode::Operate, "tester", now);
    let call = |name: &str, arguments: Value| {
        let request = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":name,"arguments":arguments}});
        engine.handle_raw_request(&request.to_string(), now)["result"]["structuredContent"].clone()
    };
    let snap = call("remote_capture_snapshot", json!({"device_id":"a"}));
    let mut args = json!({"device_id":"b", "snapshot_token":snap["snapshot_token"], "x":3, "y":5});
    assert_eq!(
        call("remote_input_click", args.clone())["code"],
        "FRAME_STALE"
    );
    args["device_id"] = json!("a");
    args["idempotency_key"] = json!("test");
    assert_eq!(call("remote_input_click", args.clone())["ok"], true);
    args["x"] = json!(4);
    assert_eq!(
        call("remote_input_click", args)["code"],
        "IDEMPOTENCY_CONFLICT"
    );
    assert_eq!(host.clicks.load(Ordering::Acquire), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn mcp_enforces_human_in_the_loop_frame_stale_idempotency_and_zero_secret_schema() {
    let base = std::env::temp_dir().join(format!("nndesk-mcp-test-{}", Uuid::new_v4()));
    let data_dir = base.join("vault_data");
    let safe_dir = base.join("workspace");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&safe_dir).unwrap();

    // 1. 校验模型可见 Schema 中零 password/PIN/resume 工具
    let schemas_text = McpAdapterEngine::tool_schemas()
        .to_string()
        .to_ascii_lowercase();
    assert!(!schemas_text.contains("password"));
    assert!(!schemas_text.contains("security_pin"));
    assert!(!schemas_text.contains("resume"));

    let host = Arc::new(MockMcpHost {
        dir: data_dir.clone(),
        epoch: AtomicU64::new(1),
        dhash: AtomicU64::new(0x00FF_00FF_00FF_00FF),
        clicks: AtomicU64::new(0),
    });
    let engine = McpAdapterEngine::new(Arc::clone(&host) as Arc<dyn McpBackendHost>);
    let t0 = Instant::now();

    // 2. 截图签发 SnapshotToken
    let snap_resp = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "remote_capture_snapshot", "arguments": { "device_id": "dev-1" } }
        })
        .to_string(),
        t0,
    );
    let token = snap_resp["result"]["structuredContent"]["snapshot_token"]
        .as_str()
        .unwrap()
        .to_owned();

    // 3. 默认 View 模式下禁止点击
    let denied = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {
                "name": "remote_input_click",
                "arguments": { "device_id": "dev-1", "snapshot_token": token, "x": 640, "y": 360 }
            }
        })
        .to_string(),
        t0,
    );
    assert_eq!(denied["result"]["isError"], true);
    assert_eq!(
        denied["result"]["structuredContent"]["code"],
        "CONTROL_MODE_DENIED"
    );

    // 4. 人工授予 Operate 后，点击成功且 3x 坐标反投影精准映射 640x360 -> 1920x1080，带幂等防重放
    engine.human_grant_control(ControlMode::Operate, "claude-code", t0);
    let click_req = json!({
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {
            "name": "remote_input_click",
            "arguments": {
                "device_id": "dev-1",
                "snapshot_token": token,
                "x": 640, "y": 360,
                "idempotency_key": "idem-click-1"
            }
        }
    })
    .to_string();
    let ok1 = engine.handle_raw_request(&click_req, t0);
    assert_eq!(ok1["result"]["isError"], false);
    assert_eq!(ok1["result"]["structuredContent"]["projected"]["x"], 1920);
    assert_eq!(ok1["result"]["structuredContent"]["projected"]["y"], 1080);
    // 相同幂等键重放不重复注入点击
    let _ok2 = engine.handle_raw_request(&click_req, t0 + Duration::from_secs(1));
    assert_eq!(host.clicks.load(Ordering::Acquire), 1);

    // 5. 画面 dhash64 突变 -> 强制拒绝 FRAME_STALE
    host.dhash.store(0xFFFF_FFFF_0000_0000, Ordering::Release);
    let stale = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {
                "name": "remote_input_click",
                "arguments": { "device_id": "dev-1", "snapshot_token": token, "x": 100, "y": 100 }
            }
        })
        .to_string(),
        t0 + Duration::from_secs(2),
    );
    assert_eq!(stale["result"]["structuredContent"]["code"], "FRAME_STALE");

    // 6. 人工一键物理暂停 -> 立即拒绝一切操作
    engine.human_pause_control();
    let paused = engine.handle_raw_request(
        &json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": {
                "name": "remote_terminal_exec",
                "arguments": { "device_id": "dev-1", "command": "whoami" }
            }
        })
        .to_string(),
        t0 + Duration::from_secs(3),
    );
    assert_eq!(
        paused["result"]["structuredContent"]["code"],
        "HUMAN_PAUSED"
    );

    // 7. 审计脱敏与路径沙箱校验
    let safe_file = safe_dir.join("spinning.png");
    std::fs::write(&safe_file, b"ok").unwrap();
    assert!(validate_mcp_transfer_path(&safe_file.to_string_lossy(), &data_dir, false).is_ok());
    assert_eq!(
        validate_mcp_transfer_path(
            &data_dir.join("vault.key").to_string_lossy(),
            &data_dir,
            false
        ),
        Err("FILESYSTEM_SCOPE_DENIED")
    );
    assert_eq!(
        validate_mcp_transfer_path(
            &safe_dir.join(".ssh/authorized_keys").to_string_lossy(),
            &data_dir,
            true
        ),
        Err("FILESYSTEM_SCOPE_DENIED")
    );
    // 相对路径的敏感目录/凭据文件名同样必须被拒绝（不能只拦截带前导 `/` 的绝对路径）。
    assert_eq!(
        validate_mcp_transfer_path(".ssh/id_rsa", &data_dir, true),
        Err("FILESYSTEM_SCOPE_DENIED")
    );
    assert_eq!(
        validate_mcp_transfer_path(".gnupg/pubring.kbx", &data_dir, false),
        Err("FILESYSTEM_SCOPE_DENIED")
    );
    assert_eq!(
        validate_mcp_transfer_path("vault.key", &data_dir, true),
        Err("FILESYSTEM_SCOPE_DENIED")
    );

    let redacted = redact_sensitive_audit_value(&json!({
        "path": "spinning.png",
        "security_pin": "847291",
        "snapshot_token": token
    }));
    assert_eq!(redacted["path"], "spinning.png");
    assert_eq!(redacted["security_pin"], "[REDACTED]");
    assert_eq!(redacted["snapshot_token"], token);

    let _ = std::fs::remove_dir_all(&base);
}
