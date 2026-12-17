//! Fake-TCP 环境自检与跨平台 RST 抑制防火墙规则生成器测试。

use nndesk_domain::{LinkAlgorithmMode, UuEngineConfig};
use nndesk_infrastructure::{generate_rst_guard_rules, probe_faketcp_environment};

#[test]
fn legacy_uu_engine_json_without_faketcp_deserializes_cleanly() {
    let legacy_json = r#"{"enabled":true,"preset":"balanced","link_mode":"classic"}"#;
    let parsed: UuEngineConfig =
        serde_json::from_str(legacy_json).expect("旧版无 fake_tcp 字段的 JSON 应向后兼容");
    assert_eq!(parsed.effective_link_mode(), LinkAlgorithmMode::Classic);
    assert!(!parsed.is_faketcp_active());
    assert!(parsed.conflict_report().suppressed.is_empty());
}

#[test]
fn probe_environment_returns_structured_non_empty_snapshot() {
    let snap = probe_faketcp_environment();
    assert!(!snap.summary.trim().is_empty());
    assert!(!snap.guidance.trim().is_empty());
}

#[test]
fn generate_rst_guard_rules_covers_windows_and_linux() {
    let win = generate_rst_guard_rules(true, "203.0.113.10", 443);
    assert!(win.contains("netsh advfirewall"));
    assert!(win.contains("203.0.113.10"));
    assert!(win.contains("443"));

    let linux = generate_rst_guard_rules(false, "203.0.113.10", 21443);
    assert!(linux.contains("nft add rule"));
    assert!(linux.contains("tcp sport 21443 drop"));
    assert!(linux.contains("203.0.113.10"));
}
