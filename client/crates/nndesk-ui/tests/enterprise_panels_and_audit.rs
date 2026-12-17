//! P1-4 / P1-5 / P1-6：免 VPN CIDR 子网代理、团队 RBAC 分组与防篡改 BLAKE3 审计链契约回归测试。

use nndesk_ui::{
    InMemoryUiBridge, SessionAuditEntryView, SessionAuditReport, SubnetRouteView, TeamGroupView,
    UiAppBridge,
};
use uuid::Uuid;

#[test]
fn enterprise_ui_bridge_defaults_are_safe_and_consistent() {
    let bridge = InMemoryUiBridge::demo();

    // 默认未登录状态：分组列表为空，写操作返回可读中文提示而非 panic
    assert!(bridge.list_team_groups().expect("list groups").is_empty());
    assert!(bridge.create_team_group("研发组").is_err());
    assert!(
        bridge
            .upsert_team_group_member("g1", "alice", "operator")
            .is_err()
    );
    assert!(bridge.bind_device_to_team_group("g1", "ep1").is_err());

    // 默认审计链报告健康且零条目
    let audit = bridge.inspect_session_audit_log();
    assert!(audit.chain_valid);
    assert_eq!(audit.verified_count, 0);
    assert!(audit.error.is_none());
    assert!(audit.recent_entries.is_empty());
}

#[test]
fn enterprise_view_dtos_preserve_fields_cleanly() {
    let route = SubnetRouteView {
        id: Uuid::new_v4(),
        cidr: "10.0.0.0/24".to_owned(),
        label: "办公网段".to_owned(),
        enabled: true,
    };
    assert_eq!(route.cidr, "10.0.0.0/24");

    let group = TeamGroupView {
        id: "grp-1".to_owned(),
        name: "核心运维组".to_owned(),
        my_role: "owner".to_owned(),
        can_manage: true,
        can_control: true,
        can_view: true,
        created_at: "2026-12-14T00:00:00Z".to_owned(),
    };
    assert!(group.can_manage && group.can_control && group.can_view);

    let report = SessionAuditReport {
        chain_valid: true,
        verified_count: 1,
        error: None,
        recent_entries: vec![SessionAuditEntryView {
            seq: 1,
            ts_ms: 1_700_000_000_000,
            session_id: "sess-1".to_owned(),
            actor: "local-user".to_owned(),
            action: "switch_transport_protocol".to_owned(),
            detail: "Fake-TCP".to_owned(),
            hash_prefix: "abcdef012345".to_owned(),
        }],
    };
    assert_eq!(report.recent_entries.len(), 1);
}
