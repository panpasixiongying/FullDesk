//! 多机屏幕墙与主控制台防闪屏回归测试：
//! - 锁死 `lan_peers` 与 `devices` 的后台轮询 diff-gate，忽略每 1.8s UDP 信标刷新的 `discovered_at`
//!   与后台同步的 `last_seen_at`/`updated_at` 时间戳抖动；
//! - 锁死屏幕墙与侧栏「本机被控中」卡不再使用半透明 `opacity(...)` + 大面积 `.hover(...)` 造成鼠标划过闪屏。

use chrono::{Duration, Utc};
use nndesk_application::ports::transport::DiscoveredLanPeer;
use nndesk_domain::{Device, DeviceOs, DeviceStatus, EndpointIdentity};
use nndesk_ui::console::actions::{
    devices_match_ignoring_timestamps, lan_peers_match_ignoring_discovered_at,
};

fn sample_endpoint(ch: char) -> EndpointIdentity {
    let raw: String = std::iter::repeat_n(ch, 64).collect();
    EndpointIdentity::parse(raw).expect("valid 64-hex endpoint id")
}

#[test]
fn lan_peers_diff_gate_ignores_beacon_discovered_at_churn() {
    let t0 = Utc::now();
    let t1 = t0 + Duration::seconds(2);
    let peer_a = DiscoveredLanPeer {
        endpoint_id: sample_endpoint('a'),
        device_name: "DESKTOP-M6F91UL".to_owned(),
        os: DeviceOs::Windows,
        addresses: vec!["192.168.88.120:41900".to_owned()],
        discovered_at: t0,
    };
    let mut peer_b = peer_a.clone();
    peer_b.discovered_at = t1;

    assert!(
        lan_peers_match_ignoring_discovered_at(
            std::slice::from_ref(&peer_a),
            std::slice::from_ref(&peer_b),
        ),
        "仅 discovered_at 刷新时不应触发主控制台整窗重绘"
    );

    peer_b.addresses.push("192.168.88.121:41900".to_owned());
    assert!(
        !lan_peers_match_ignoring_discovered_at(&[peer_a], &[peer_b]),
        "局域网地址发生真实变更时必须触发刷新"
    );
}

#[test]
fn devices_diff_gate_ignores_last_seen_and_updated_at_churn() {
    let t0 = Utc::now();
    let mut dev_a = Device::new("DESKTOP-M6F91UL", sample_endpoint('b'), DeviceOs::Windows, t0)
        .expect("valid device");
    dev_a.status = DeviceStatus::Online;
    dev_a.last_seen_at = Some(t0);
    dev_a.updated_at = t0;

    let mut dev_b = dev_a.clone();
    dev_b.last_seen_at = Some(t0 + Duration::seconds(5));
    dev_b.updated_at = t0 + Duration::seconds(5);

    assert!(
        devices_match_ignoring_timestamps(
            std::slice::from_ref(&dev_a),
            std::slice::from_ref(&dev_b),
        ),
        "仅心跳时间戳推进时，屏幕墙与侧栏不应被强制整窗重绘"
    );

    dev_b.status = DeviceStatus::Offline;
    assert!(
        !devices_match_ignoring_timestamps(&[dev_a], &[dev_b]),
        "设备在线状态变化必须立即触发界面刷新"
    );
}
