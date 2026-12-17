//! 传输协议控制中心导航、平滑协议切换桥接与互斥仲裁 UI 测试。

use nndesk_application::ports::storage::AppSettings;
use nndesk_domain::{CarrierHandoffPhase, EndpointIdentity, LinkAlgorithmMode};
use nndesk_ui::{InMemoryUiBridge, UiAppBridge, console::ConsoleNav};

#[test]
fn transport_control_center_nav_and_smooth_protocol_switch_roundtrip() {
    let nav = ConsoleNav::TransportCenter;
    assert_ne!(nav, ConsoleNav::Settings);
    assert_ne!(nav, ConsoleNav::ScreenWall);

    let bridge = InMemoryUiBridge::new(
        EndpointIdentity::parse("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
            .expect("valid endpoint id"),
        Vec::new(),
        Vec::new(),
        AppSettings::default(),
    );

    // 1. 切至 Classic
    let snap_classic = bridge
        .switch_transport_protocol_smooth(LinkAlgorithmMode::Classic)
        .expect("切至 Classic 应成功");
    assert_eq!(snap_classic.active_mode, LinkAlgorithmMode::Classic);
    assert_eq!(snap_classic.phase, CarrierHandoffPhase::Idle);
    assert!(snap_classic.zero_frame_drop);
    assert_eq!(
        bridge.settings().uu_engine.effective_link_mode(),
        LinkAlgorithmMode::Classic
    );

    // 2. 切至 FakeTcpStealth（自动填充 SNI 并激活互斥仲裁）
    let snap_fake = bridge
        .switch_transport_protocol_smooth(LinkAlgorithmMode::FakeTcpStealth)
        .expect("切至 FakeTcpStealth 应成功");
    assert_eq!(snap_fake.active_mode, LinkAlgorithmMode::FakeTcpStealth);
    let saved = bridge.settings();
    assert!(saved.uu_engine.is_faketcp_active());
    assert_eq!(saved.uu_engine.effective_mtu_bytes(), 1350);
    assert!(saved.uu_engine.conflict_report().suppressed.len() >= 4);

    // 3. 切回 UuEnhanced
    let snap_uu = bridge
        .switch_transport_protocol_smooth(LinkAlgorithmMode::UuEnhanced)
        .expect("切回 UuEnhanced 应成功");
    assert_eq!(snap_uu.active_mode, LinkAlgorithmMode::UuEnhanced);
    assert_eq!(
        bridge.settings().uu_engine.effective_link_mode(),
        LinkAlgorithmMode::UuEnhanced
    );
}
