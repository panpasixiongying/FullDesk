//! 自建中继匿名 QAD 提示透传（`HostCustomRelayHintDto`）与三段连通性探测纯逻辑测试。

use nndesk_application::ports::transport::RelayPolicy;
use nndesk_infrastructure::{
    HostCustomRelayHintDto, HostServiceConfigPatch,
    cloud::server_client::{
        build_quic_version_negotiation_probe, build_relay_upgrade_probe_url,
        extract_host_from_http_url,
    },
};

#[test]
fn host_service_config_patch_roundtrips_custom_relay_hint_and_stays_backward_compatible() {
    let patch = HostServiceConfigPatch {
        relay_policy: Some(RelayPolicy::Custom(vec![
            "https://desk.example.com/relay".to_owned(),
        ])),
        custom_relay_hint: Some(Some(HostCustomRelayHintDto {
            relay_url: Some("https://desk.example.com/relay".to_owned()),
            relay_quic_port: Some(7842),
            relay_stun_ports: Some([3478, 3479]),
            relay_quic_cert_pem: Some("-----BEGIN CERTIFICATE-----\nDEMO\n-----END CERTIFICATE-----".to_owned()),
        })),
        ..HostServiceConfigPatch::default()
    };

    let json = serde_json::to_string(&patch).expect("serialize patch");
    let decoded: HostServiceConfigPatch = serde_json::from_str(&json).expect("deserialize patch");
    assert_eq!(decoded, patch);

    // 旧版客户端不携带 custom_relay_hint 字段时必须兼容反序列化为 None。
    let legacy_json = r#"{"device_name":"OldDesktop"}"#;
    let legacy: HostServiceConfigPatch =
        serde_json::from_str(legacy_json).expect("deserialize legacy");
    assert_eq!(legacy.device_name.as_deref(), Some("OldDesktop"));
    assert_eq!(legacy.custom_relay_hint, None);
}

#[test]
fn relay_upgrade_url_host_extraction_and_quic_vn_probe_match_rfc() {
    assert_eq!(
        build_relay_upgrade_probe_url("https://desk.example.com/"),
        "https://desk.example.com/relay"
    );
    assert_eq!(
        build_relay_upgrade_probe_url("https://desk.example.com/relay/"),
        "https://desk.example.com/relay"
    );
    assert_eq!(
        extract_host_from_http_url("https://desk.example.com:8443/relay"),
        Some("desk.example.com".to_owned())
    );
    assert_eq!(
        extract_host_from_http_url("http://[2408:8266::1]:21116/api/v1/health"),
        Some("2408:8266::1".to_owned())
    );

    let pkt = build_quic_version_negotiation_probe();
    assert_eq!(pkt.len(), 1200);
    assert_eq!(pkt[0], 0xC0);
    assert_eq!(&pkt[1..5], &0x0a0a_0a0au32.to_be_bytes());
}
