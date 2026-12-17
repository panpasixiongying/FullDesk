//! 「局域网邻居免密直连」IP 信任边界回归测试：
//! 确保仅 RFC1918 / 链路本地 / 环回 / IPv6 ULA 允许免密，
//! 明确阻止同 `/64` 全局 IPv6、CGNAT（Tailscale）与 TUN Fake-IP 绕过验证码/固定密码。

use nndesk_application::host::effective_passwordless_path_kind;
use nndesk_domain::TransportPathKind;

#[test]
fn strict_lan_passwordless_allows_only_rfc1918_ula_link_local_and_loopback() {
    for allowed in [
        "192.168.88.120",
        "10.0.1.5:41900",
        "172.16.20.8",
        "169.254.10.2",
        "127.0.0.1",
        "fe80::1234:5678",
        "fd12:3456:789a::1",
        "::1",
        "::ffff:192.168.1.9",
    ] {
        assert_eq!(
            effective_passwordless_path_kind(TransportPathKind::DirectLan, Some(allowed)),
            TransportPathKind::DirectLan,
            "{allowed} 应允许作为局域网免密直连地址"
        );
    }
}

#[test]
fn strict_lan_passwordless_blocks_global_ipv6_cgnat_and_tun_fake_ip() {
    for rejected in [
        "2408:8266:2030:4180:9104:4a7b:c781:ea0a",
        "[2408:8266:2030:4180::42]:41900",
        "100.64.0.12",
        "100.100.20.30",
        "198.18.0.1",
        "8.8.8.8",
        "relay.example.com",
    ] {
        assert_eq!(
            effective_passwordless_path_kind(TransportPathKind::DirectLan, Some(rejected)),
            TransportPathKind::DirectWan,
            "{rejected} 绝不能绕过密码/验证码触发局域网免密直连"
        );
    }

    assert_eq!(
        effective_passwordless_path_kind(TransportPathKind::Relay, Some("192.168.1.2")),
        TransportPathKind::Relay
    );
}
