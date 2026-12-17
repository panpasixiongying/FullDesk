//! 服务端 UU `[U3]` L1 多端口无状态 QoS 探测回显器与 `/api/v1/relays` 多中继节点下发集成测试。

use std::net::SocketAddr;

use nndesk_server::{
    RunningServer,
    config::ServerConfig,
    qos_probe::{QOS_PROBE_PACKET_LEN, QOS_PROBE_PACKET_TYPE},
};
use tempfile::tempdir;
use tokio::net::UdpSocket;

#[tokio::test]
async fn server_exposes_relays_and_echoes_only_valid_12b_qos_probes() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = tempdir().expect("tempdir");
    let cfg = ServerConfig {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        data_dir: dir.path().to_path_buf(),
        disable_embedded_relay: true,
        disable_embedded_stun: true,
        public_relay_url: Some("https://primary-relay.example.com".to_owned()),
        extra_relay_urls: vec!["https://edge-sg.example.com".to_owned()],
        stealth_knock_token: None,
        qos_probe_binds: vec![
            SocketAddr::from(([127, 0, 0, 1], 0)),
            SocketAddr::from(([127, 0, 0, 1], 0)),
        ],
        ..ServerConfig::default()
    };

    let server = RunningServer::start(cfg).await.expect("start server");
    let probe_ports = server.qos_probe_ports().to_vec();
    assert_eq!(probe_ports.len(), 2);

    // 1. 验证 /api/v1/relays 返回主中继、集群节点及两个 QoS 探测端口
    let client = reqwest::Client::new();
    let relays: serde_json::Value = client
        .get(format!("{}/api/v1/relays", server.http_base_url()))
        .send()
        .await
        .expect("get relays")
        .json()
        .await
        .expect("json");
    let nodes = relays["nodes"].as_array().expect("nodes array");
    assert_eq!(nodes.len(), 2);
    assert_eq!(nodes[0]["id"], "primary");
    assert_eq!(nodes[0]["qos_probe_ports"].as_array().unwrap().len(), 2);
    assert_eq!(nodes[1]["id"], "cluster-1");

    // 2. 验证合法 12B 探测包原样回显（含时间戳），且畸形包零放大丢弃
    let sock = UdpSocket::bind("127.0.0.1:0").await.expect("udp bind");
    let target = SocketAddr::from(([127, 0, 0, 1], probe_ports[0]));
    let mut pkt = [0u8; QOS_PROBE_PACKET_LEN];
    pkt[0..4].copy_from_slice(&123_456u32.to_le_bytes());
    pkt[4] = QOS_PROBE_PACKET_TYPE;
    pkt[6..8].copy_from_slice(&9u16.to_le_bytes());
    sock.send_to(&pkt, target).await.expect("send valid probe");

    let mut rx = [0u8; 64];
    let (n, _) = tokio::time::timeout(std::time::Duration::from_secs(2), sock.recv_from(&mut rx))
        .await
        .expect("probe reply within 2s")
        .expect("recv");
    assert_eq!(n, QOS_PROBE_PACKET_LEN);
    assert_eq!(&rx[..n], &pkt);

    // 发送非法长度包，必须被静默丢弃不回包
    sock.send_to(b"junk-packet", target)
        .await
        .expect("send junk");
    let timed_out = tokio::time::timeout(
        std::time::Duration::from_millis(120),
        sock.recv_from(&mut rx),
    )
    .await
    .is_err();
    assert!(timed_out, "malformed UDP packet must never be echoed");

    server.shutdown().await.expect("shutdown");
}
