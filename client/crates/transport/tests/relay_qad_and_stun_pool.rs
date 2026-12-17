//! 自建中继 QAD 主机名解析、国内 4 节点 STUN 池同步与极速 OOB 打洞节拍回归测试。

use std::{str::FromStr, time::Duration};

use iroh::RelayUrl;
use nndesk_domain::DOMESTIC_STUN_HOSTS;
use nndesk_transport::{
    CustomRelayHint, DEFAULT_DOMESTIC_STUN_SERVERS, EndpointConfig, build_custom_relay_config,
};

#[test]
fn self_hosted_relay_qad_accepts_full_url_host_without_disabling_port() {
    let relay_url = RelayUrl::from_str("http://203.0.113.65:3340/").expect("valid relay url");
    let mut hint = CustomRelayHint::default();
    hint.set_qad_configured("http://203.0.113.65:3340", "http://203.0.113.65:3340", 7842);

    let cfg = build_custom_relay_config(relay_url, &hint, false);
    let quic = cfg
        .quic
        .expect("同主机自建中继即使传入完整 URL 也不得误关 QAD");
    assert_eq!(quic.port, 7842);
}

#[test]
fn domestic_stun_pool_matches_proxy_direct_hosts_and_oob_timing_is_fast() {
    assert_eq!(DEFAULT_DOMESTIC_STUN_SERVERS.len(), 4);
    assert_eq!(DOMESTIC_STUN_HOSTS.len(), 4);
    for (server, expected_host) in DEFAULT_DOMESTIC_STUN_SERVERS
        .iter()
        .zip(DOMESTIC_STUN_HOSTS.iter())
    {
        let (host, port_str) = server
            .rsplit_once(':')
            .expect("STUN 地址必须包含 host:port");
        assert_eq!(host, *expected_host);
        assert!(port_str.parse::<u16>().expect("valid port") > 0);
    }

    let timing = EndpointConfig::default().oob_timing;
    assert!(
        timing.initial_delay <= Duration::from_millis(500),
        "首轮 OOB 打洞应在中继出屏后 500ms 内并行起跳"
    );
    assert!(
        timing.backoff[0] <= Duration::from_secs(5),
        "首轮碰撞未命中应在 5 秒内快重试"
    );
}
