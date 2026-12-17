//! 局域网邻居免密直连安全策略领域测试：
//! 验证默认关闭、仅 `DirectLan` 生效、公网/中继严格拦截以及向后兼容旧版不含该字段的 TOML/JSON 反序列化。
//!
//! @author kongweiguang

use chrono::Utc;
use nndesk_domain::{
    AccessDecision, AccessMode, AccessPolicy, EndpointIdentity, TransportPathKind,
};

fn sample_peer() -> EndpointIdentity {
    EndpointIdentity::parse("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        .expect("valid endpoint id")
}

#[test]
fn lan_passwordless_is_disabled_by_default_and_only_applies_to_direct_lan() {
    let now = Utc::now();
    let peer = sample_peer();
    let mut policy = AccessPolicy::default();
    assert!(!policy.allow_lan_passwordless);

    // 默认关闭时，即便 DirectLan 也必须鉴权。
    assert!(matches!(
        policy.evaluate_peer_with_path(&peer, TransportPathKind::DirectLan, now),
        AccessDecision::RequireAuthentication { .. }
    ));

    // 开启后仅 DirectLan 免密直通，DirectWan 与 Relay 仍强制要求鉴权。
    policy.allow_lan_passwordless = true;
    assert_eq!(
        policy.evaluate_peer_with_path(&peer, TransportPathKind::DirectLan, now),
        AccessDecision::TrustedDirect {
            granted_mode: AccessMode::FullControl,
        }
    );
    assert!(matches!(
        policy.evaluate_peer_with_path(&peer, TransportPathKind::DirectWan, now),
        AccessDecision::RequireAuthentication { .. }
    ));
    assert!(matches!(
        policy.evaluate_peer_with_path(&peer, TransportPathKind::Relay, now),
        AccessDecision::RequireAuthentication { .. }
    ));

    // 关闭「允许他人接入」时，即便开启局域网免密也必须拒绝。
    policy.allow_incoming = false;
    assert!(matches!(
        policy.evaluate_peer_with_path(&peer, TransportPathKind::DirectLan, now),
        AccessDecision::Denied { .. }
    ));
}

#[test]
fn legacy_access_policy_json_without_lan_passwordless_defaults_to_false() {
    let legacy = r#"{
        "allow_incoming": true,
        "allow_unattended": true,
        "require_confirmation_for_untrusted": true,
        "default_access_mode": "FullControl",
        "pin_rotation": { "EveryMinutes": 30 },
        "max_auth_failures_before_lockout": 3,
        "base_lockout_secs": 5,
        "max_lockout_secs": 900,
        "trusted_peers": []
    }"#;
    let parsed: AccessPolicy = serde_json::from_str(legacy).expect("legacy policy parses");
    assert!(!parsed.allow_lan_passwordless);
}
