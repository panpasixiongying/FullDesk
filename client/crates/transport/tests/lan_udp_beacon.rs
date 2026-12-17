//! 多网卡局域网 UDP 广播发现信标单元测试：
//! 验证子网定向广播地址计算、报文本编解码往返、以及结合真实来源 IPv4 优先置顶可达局域网地址的合并逻辑。
//!
//! @author kongweiguang

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

use nndesk_domain::DeviceOs;
use nndesk_transport::{
    LanUdpPacket, compute_ipv4_subnet_broadcast, decode_beacon_os, decode_lan_udp_packet,
    encode_beacon_os, encode_lan_udp_packet, merge_beacon_addresses,
};

#[test]
fn subnet_broadcast_calculation_handles_common_lan_masks() {
    assert_eq!(
        compute_ipv4_subnet_broadcast(
            Ipv4Addr::new(192, 168, 88, 121),
            Ipv4Addr::new(255, 255, 255, 0),
        ),
        Ipv4Addr::new(192, 168, 88, 255)
    );
    assert_eq!(
        compute_ipv4_subnet_broadcast(Ipv4Addr::new(10, 20, 3, 45), Ipv4Addr::new(255, 255, 0, 0),),
        Ipv4Addr::new(10, 20, 255, 255)
    );
}

#[test]
fn lan_udp_beacon_packet_roundtrip_and_os_codec() {
    let beacon = LanUdpPacket::Beacon {
        v: 1,
        ep: "53ca9b0123456789abcdef0123456789abcdef0123456789abcdef012345ca48".to_owned(),
        name: "DESKTOP-S8J0E6P".to_owned(),
        os: encode_beacon_os(DeviceOs::Windows).to_owned(),
        addrs: vec!["192.168.88.121:54321".to_owned()],
    };
    let wire = encode_lan_udp_packet(&beacon).expect("encode beacon");
    let decoded = decode_lan_udp_packet(&wire).expect("decode beacon");
    assert_eq!(decoded, beacon);
    assert_eq!(decode_beacon_os("windows"), DeviceOs::Windows);
    assert_eq!(decode_beacon_os("macos"), DeviceOs::MacOs);
    assert_eq!(decode_beacon_os("linux"), DeviceOs::Linux);
}

#[test]
fn merge_beacon_addresses_prioritizes_real_lan_sender_ip_over_virtual_nic() {
    let src = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(192, 168, 88, 121), 41888));
    let announced = vec![
        "192.168.217.1:51234".to_owned(),
        "198.18.0.1:51234".to_owned(),
    ];
    let merged = merge_beacon_addresses(src, &announced);
    assert_eq!(
        merged.first().map(String::as_str),
        Some("192.168.88.121:51234")
    );
    assert!(!merged.iter().any(|a| a.starts_with("198.18.")));
}
