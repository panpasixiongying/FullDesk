//! 传输层路径地址归一化与本机控制端 IP 匹配回归测试。
//!
//! @author kongweiguang

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use nndesk_domain::TransportPathKind;
use nndesk_transport::{format_display_ip, select_local_display_ip};

#[test]
fn format_display_ip_unmaps_ipv4_mapped_ipv6_and_preserves_native_addrs() {
    let mapped = IpAddr::V6(Ipv4Addr::new(192, 168, 1, 50).to_ipv6_mapped());
    assert_eq!(format_display_ip(mapped), "192.168.1.50");

    let v4 = IpAddr::V4(Ipv4Addr::new(42, 228, 230, 99));
    assert_eq!(format_display_ip(v4), "42.228.230.99");

    let v6 = IpAddr::V6(Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 1));
    assert_eq!(format_display_ip(v6), "2001:db8::1");
}

#[test]
fn select_local_display_ip_matches_active_transport_path_scope() {
    let candidates = vec![
        "0.0.0.0:0".to_owned(),
        "127.0.0.1:45678".to_owned(),
        "192.168.31.18:54321".to_owned(),
        "[::ffff:61.183.115.202]:54321".to_owned(),
        "not-an-addr".to_owned(),
    ];

    assert_eq!(
        select_local_display_ip(TransportPathKind::DirectLan, &candidates).as_deref(),
        Some("192.168.31.18")
    );
    assert_eq!(
        select_local_display_ip(TransportPathKind::DirectWan, &candidates).as_deref(),
        Some("61.183.115.202")
    );
    assert_eq!(
        select_local_display_ip(TransportPathKind::Relay, &candidates).as_deref(),
        Some("61.183.115.202")
    );
    assert_eq!(
        select_local_display_ip(TransportPathKind::Connecting, &candidates),
        None
    );

    // 仅有局域网地址时，中继/WAN 仍可优雅回退展示本机私网 IP，不留空也不回退 0.0.0.0
    let lan_only = vec!["127.0.0.1:1000".to_owned(), "10.0.0.5:2000".to_owned()];
    assert_eq!(
        select_local_display_ip(TransportPathKind::Relay, &lan_only).as_deref(),
        Some("10.0.0.5")
    );
}

#[test]
fn same_slash64_global_ipv6_neighbor_is_classified_as_direct_lan_while_other_prefixes_stay_wan() {
    use nndesk_transport::{classify_ip_path_kind, classify_peer_ip_with_local_v6_prefixes};

    let local_prefixes = [[0x2408, 0x8266, 0x2030, 0x4180]];
    let same_wifi_neighbor: IpAddr = "2408:8266:2030:4180:9104:4a7b:c781:ea0a"
        .parse()
        .expect("valid v6");
    let remote_internet_v6: IpAddr = "2408:8266:9999:0001::42".parse().expect("valid wan v6");

    // 静态判定保持 DirectWan（供 STUN/公网可达探测使用）
    assert_eq!(
        classify_ip_path_kind(same_wifi_neighbor),
        TransportPathKind::DirectWan
    );
    // 同 /64 双栈局域网邻居判定为 DirectLan，确保「局域网免密直连」对 IPv6 局域网生效
    assert_eq!(
        classify_peer_ip_with_local_v6_prefixes(same_wifi_neighbor, &local_prefixes),
        TransportPathKind::DirectLan
    );
    // 不同 /64 前缀的公网 IPv6 仍严格判定为 DirectWan，绝不误放行免密
    assert_eq!(
        classify_peer_ip_with_local_v6_prefixes(remote_internet_v6, &local_prefixes),
        TransportPathKind::DirectWan
    );
}

#[test]
fn vpn_and_virtual_nic_ipv6_prefixes_are_excluded_from_local_lan_prefixes() {
    use nndesk_transport::{
        classify_peer_ip_with_local_v6_prefixes, collect_local_ipv6_lan_prefixes_from,
    };

    let vpn_v6: IpAddr = "2408:8266:7777:0001::10".parse().unwrap();
    let hyperv_v6: IpAddr = "2408:8266:8888:0001::10".parse().unwrap();
    let wlan_v6: IpAddr = "2408:8266:2030:4180::10".parse().unwrap();

    let prefixes = collect_local_ipv6_lan_prefixes_from(&[
        ("Tailscale", vpn_v6),
        ("WireGuard Tunnel", vpn_v6),
        ("vEthernet (WSL)", hyperv_v6),
        ("WLAN", wlan_v6),
    ]);
    assert_eq!(prefixes, vec![[0x2408, 0x8266, 0x2030, 0x4180]]);

    // VPN / 虚拟网卡的同 /64 对端不得被识别为 DirectLan
    assert_eq!(
        classify_peer_ip_with_local_v6_prefixes("2408:8266:7777:0001::99".parse().unwrap(), &prefixes),
        TransportPathKind::DirectWan
    );
    assert_eq!(
        classify_peer_ip_with_local_v6_prefixes("2408:8266:8888:0001::99".parse().unwrap(), &prefixes),
        TransportPathKind::DirectWan
    );
    // 物理 WLAN 同 /64 仍可识别
    assert_eq!(
        classify_peer_ip_with_local_v6_prefixes("2408:8266:2030:4180::99".parse().unwrap(), &prefixes),
        TransportPathKind::DirectLan
    );
}
