//! 可切换链路算法（`Classic` 原生零覆盖 vs `UuEnhanced` 真实数据面）与实发 12B UDP QoS 探测集成测试。

use std::time::Duration;

use nndesk_domain::{FecTierKind, LinkAlgorithmMode, TransportPathKind, UuEngineConfig};
use nndesk_transport::{UU_FEC_MAGIC, UuLinkAction, UuLinkDataPlane, probe_qos_udp_ports};
use nndesk_uu_engine::relative_judge::PathQualityMetrics;
use tokio::net::UdpSocket;

#[test]
fn classic_mode_never_modifies_packets_or_path_decisions() {
    let mut cfg = UuEngineConfig::weak_net_qos();
    cfg.link_mode = LinkAlgorithmMode::Classic;
    let mut dp = UuLinkDataPlane::new(cfg);

    assert_eq!(dp.effective_mode(), LinkAlgorithmMode::Classic);

    // 1) 首包不加混淆填充
    let raw = b"classic-nndesk-datagram";
    let wrapped = dp.wrap_outbound_datagram(raw);
    assert_eq!(wrapped, raw);

    // 2) 公网高丢包下也不加 FEC 头（100% 保持原版线缆）
    let group = vec![b"frame-1".to_vec(), b"frame-2".to_vec()];
    let encoded = dp.encode_media_group(TransportPathKind::Relay, 10.0, true, &group);
    assert_eq!(encoded, group);

    // 3) 路径评估返回 ClassicPassthrough
    let action = dp.evaluate_link_step(
        std::time::Instant::now(),
        PathQualityMetrics {
            rtt_ms: 80.0,
            loss_pct: 5.0,
            jitter_ms: 20.0,
            score: 400,
        },
        Some(PathQualityMetrics {
            rtt_ms: 20.0,
            loss_pct: 0.0,
            jitter_ms: 2.0,
            score: 900,
        }),
        20_000,
        500,
        4,
    );
    assert_eq!(action, UuLinkAction::ClassicPassthrough);
}

#[test]
fn uu_enhanced_mode_obfs_and_rs_fec_recover_dropped_unequal_packets() {
    let cfg = UuEngineConfig::weak_net_qos();
    let mut tx = UuLinkDataPlane::new(cfg.clone());
    let mut rx = UuLinkDataPlane::new(cfg);

    // 1) 首包混淆填充与自动解包（同时旧包零改动透传）
    let sample = b"hello-quic-dgram";
    let obfs = tx.wrap_outbound_datagram(sample);
    assert!(obfs.len() > sample.len());
    assert_eq!(rx.unwrap_inbound_datagram(&obfs), sample);
    assert_eq!(rx.unwrap_inbound_datagram(sample), sample);

    // 2) LAN 路径强制自动旁路 FEC（零冗余）
    let lan_group = vec![b"lan-a".to_vec(), b"lan-b".to_vec()];
    let lan_out = tx.encode_media_group(TransportPathKind::DirectLan, 8.0, false, &lan_group);
    assert_eq!(lan_out, lan_group);

    // 3) 公网 6% 丢包启用 RS-GF256：4 个不等长视频包生成校验片，随机丢弃 2 个数据片后 100% 精确恢复
    let wan_group = vec![
        b"nalu-sps-pps-short".to_vec(),
        vec![0xAB; 137],
        vec![0xCD; 51],
        vec![0xEF; 204],
    ];
    let wire_shards = tx.encode_media_group(TransportPathKind::Relay, 6.0, false, &wan_group);
    assert!(wire_shards.len() >= wan_group.len() + 2);
    assert_eq!(&wire_shards[0][0..2], &UU_FEC_MAGIC);

    // 模拟丢弃 0 号和 2 号数据片，仅送达 1 号、3 号数据片及全部校验片
    let mut recovered_payloads = Vec::new();
    for (idx, shard) in wire_shards.iter().enumerate() {
        if idx == 0 || idx == 2 {
            continue;
        }
        let delivered = rx.decode_media_packet(TransportPathKind::Relay, 6.0, shard);
        recovered_payloads.extend(delivered);
    }

    assert_eq!(recovered_payloads.len(), wan_group.len());
    for expected in &wan_group {
        assert!(
            recovered_payloads.contains(expected),
            "RS-GF256 must exactly restore dropped unequal-length payload"
        );
    }
    let tele = rx.telemetry_snapshot();
    assert_eq!(tele.link_mode, LinkAlgorithmMode::UuEnhanced);
    assert_eq!(tele.fec_tier, FecTierKind::RsGf256);
    assert_eq!(tele.fec_recovered_packets, 2);
}

#[tokio::test]
async fn real_udp_12b_qos_port_probe_measures_and_picks_port() {
    // 在本机启动两个真实 UDP 12B 回显器（与 nndesk-server::qos_probe 协议完全一致）
    let sock_fast = UdpSocket::bind("127.0.0.1:0").await.expect("bind fast");
    let sock_slow = UdpSocket::bind("127.0.0.1:0").await.expect("bind slow");
    let fast_port = sock_fast.local_addr().unwrap().port();
    let slow_port = sock_slow.local_addr().unwrap().port();

    let h_fast = tokio::spawn(async move {
        let mut buf = [0u8; 64];
        for _ in 0..4 {
            if let Ok((n, peer)) = sock_fast.recv_from(&mut buf).await
                && n == 12
                && buf[4] == 0x03
            {
                let _ = sock_fast.send_to(&buf[..12], peer).await;
            }
        }
    });
    let h_slow = tokio::spawn(async move {
        let mut buf = [0u8; 64];
        for _ in 0..4 {
            if let Ok((n, peer)) = sock_slow.recv_from(&mut buf).await
                && n == 12
                && buf[4] == 0x03
            {
                tokio::time::sleep(Duration::from_millis(35)).await;
                let _ = sock_slow.send_to(&buf[..12], peer).await;
            }
        }
    });

    let res = probe_qos_udp_ports(
        "127.0.0.1".parse().unwrap(),
        &[slow_port, fast_port],
        2,
        Duration::from_millis(200),
    )
    .await;

    h_fast.abort();
    h_slow.abort();

    assert!(res.samples_received >= 2);
    assert_eq!(res.best_port, Some(fast_port));
    assert!(res.best_rtt_ms.is_some());
}

#[test]
fn uu_enhanced_direct_lan_never_false_triggers_isp_shaping_swap() {
    let cfg = UuEngineConfig::weak_net_qos();
    let mut dp = UuLinkDataPlane::new(cfg);
    let now = std::time::Instant::now();
    // 连续喂入 8 轮局域网低运动量静屏样本（target=45Mbps、actual=12Mbps、rtt=6ms、0% 丢包），
    // DirectLan 必须跳过 [U5] ISP 限速归因，绝不误触发换口或切线。
    for i in 0..8u64 {
        let action = dp.evaluate_link_step_for_path(
            TransportPathKind::DirectLan,
            now + Duration::from_secs(i),
            PathQualityMetrics {
                rtt_ms: 6.0,
                loss_pct: 0.0,
                jitter_ms: 1.0,
                score: 985,
            },
            None,
            45_000,
            12_000,
            0,
        );
        assert_eq!(
            action,
            UuLinkAction::KeepCurrent,
            "DirectLan 静屏低码率不应触发 ISP 限速切换动作"
        );
    }
}
