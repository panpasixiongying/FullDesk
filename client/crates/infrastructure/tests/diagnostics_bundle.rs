//! 全链路诊断日志系统集成测试：
//! - 滚动日志文件写入、超限轮转（`.log` -> `.log.1`）与内存环形缓冲；
//! - ShareTicket / Bearer Token / password / pin / psk / api_key 自动脱敏；
//! - 高信噪比异常与告警日志提取；
//! - 系统环境诊断采集与结构化报告安全落盘。

use std::io::Write;

use nndesk_infrastructure::{
    RollingLogSink, collect_system_environment_diagnostics, extract_high_signal_log_lines,
    is_virtual_interface_name, read_tail_log_lines, recent_memory_log_lines,
    sanitize_diagnostic_json, sanitize_diagnostic_text, write_diagnostic_report,
};
use serde_json::json;

#[test]
fn rolling_log_sink_writes_rotates_and_populates_ring_buffer() {
    let tmp = tempfile::tempdir().expect("create temp dir");
    let log_dir = tmp.path().join("logs");
    let mut sink = RollingLogSink::new(log_dir.clone(), "desktop", 16 * 1024, false);

    let payload = format!("INFO diag-ring-probe {}\n", "x".repeat(400));
    for _ in 0..60 {
        sink.write_all(payload.as_bytes()).expect("write log line");
    }
    sink.flush().expect("flush log");

    let active = log_dir.join("desktop.log");
    let rotated = log_dir.join("desktop.log.1");
    assert!(active.exists(), "主滚动日志文件 desktop.log 必须存在");
    assert!(rotated.exists(), "超限后必须生成轮转备份 desktop.log.1");

    let tail = read_tail_log_lines(&active, 10, 64 * 1024);
    assert!(!tail.is_empty(), "应能读取主日志尾部行");
    assert!(tail.len() <= 10);

    let ring = recent_memory_log_lines(50);
    assert!(
        ring.iter().any(|l| l.contains("diag-ring-probe")),
        "内存环形缓冲应包含刚写入的日志行"
    );
}

#[test]
fn sanitizer_redacts_secrets_in_text_and_json_while_keeping_diagnostics() {
    let raw = "WARN dial failed ticket=nnd1:eyJhbGciOiJ0ZXN0In0 pin=839201 password=mySecret123 Authorization: Bearer tok_abc999 psk=k999 relay=https://relay.example.com";
    let clean = sanitize_diagnostic_text(raw);
    assert!(!clean.contains("eyJhbGciOiJ0ZXN0In0"));
    assert!(!clean.contains("839201"));
    assert!(!clean.contains("mySecret123"));
    assert!(!clean.contains("tok_abc999"));
    assert!(!clean.contains("k999"));
    assert!(clean.contains("nnd1:<redacted>"));
    assert!(clean.contains("Bearer <redacted>"));
    assert!(clean.contains("relay=https://relay.example.com"));

    let mut doc = json!({
        "relay_policy": "DefaultN0",
        "allow_lan_passwordless": true,
        "unattended_password": "secret-value",
        "temporary_pin": "123456",
        "nested": {
            "faketcp_psk": "topsecret",
            "api_key": "sk-12345",
            "share_ticket": "nnd1:abcdef",
            "note": "connect failed with nnd1:xyz123"
        }
    });
    sanitize_diagnostic_json(&mut doc);
    assert_eq!(doc["relay_policy"], "DefaultN0");
    assert_eq!(doc["allow_lan_passwordless"], true);
    assert_eq!(doc["unattended_password"], "<redacted>");
    assert_eq!(doc["temporary_pin"], "<redacted>");
    assert_eq!(doc["nested"]["faketcp_psk"], "<redacted>");
    assert_eq!(doc["nested"]["api_key"], "<redacted>");
    assert_eq!(doc["nested"]["share_ticket"], "<redacted>");
    assert_eq!(doc["nested"]["note"], "connect failed with nnd1:<redacted>");
}

#[test]
fn high_signal_extractor_and_virtual_nic_classifier_work() {
    let desktop = vec![
        "INFO startup ok".to_owned(),
        "WARN P2P hole punch timeout, falling back to relay".to_owned(),
        "INFO heartbeat".to_owned(),
    ];
    let host = vec![
        "INFO host listening".to_owned(),
        "ERROR 被控端鉴权失败：未开启局域网免密直连".to_owned(),
    ];
    let picked = extract_high_signal_log_lines(&[("desktop", &desktop), ("host", &host)], 20);
    assert_eq!(picked.len(), 2);
    assert!(picked[0].starts_with("[desktop] WARN"));
    assert!(picked[1].starts_with("[host] ERROR"));

    assert!(is_virtual_interface_name("VMware Network Adapter VMnet8"));
    assert!(is_virtual_interface_name("Tailscale"));
    assert!(!is_virtual_interface_name("WLAN"));
    assert!(!is_virtual_interface_name("Ethernet"));
}

#[test]
fn system_env_collection_and_report_write_succeed() {
    let env = collect_system_environment_diagnostics();
    assert!(!env.os_version_detail.is_empty());
    assert!(!env.privilege_level.is_empty());
    assert!(!env.internal_version.is_empty());

    let tmp = tempfile::tempdir().expect("create temp dir");
    let mut report = json!({
        "schema_version": 2,
        "system_env": env,
        "password": "must-be-redacted",
    });
    let out_path = write_diagnostic_report(tmp.path(), &mut report).expect("write report");
    assert!(out_path.exists());
    let written = std::fs::read_to_string(&out_path).expect("read written report");
    assert!(!written.contains("must-be-redacted"));
    assert!(written.contains("\"schema_version\": 2"));
}
