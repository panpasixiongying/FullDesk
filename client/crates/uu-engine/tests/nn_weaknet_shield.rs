//! NN 企业级增强引擎 `[N8+]` / `[N11]` / `[N12]` 洁净室算法外置集成测试。

use nndesk_domain::{
    EcmpPathRole, FecTierKind, FakeTcpFecOwner, LinkAlgorithmMode, LinkScoreGrade,
    PacketSizeProbeStatus, TransportPathKind, UuEngineConfig, compute_link_experience_score,
};
use nndesk_uu_engine::{
    UuSessionRuntime,
    drop_window::{DEFAULT_PROBE_SIZES, DropWindowCalibrator},
    ecmp_multipath::EcmpMultipathSelector,
    fec::{
        estimate_residual_loss_pct, select_confidence_fec_policy, wilson_upper_loss_bound_95,
    },
};

#[test]
fn nn_brand_labels_have_zero_uu_leak_and_12_algorithms_gate_cleanly() {
    assert_eq!(LinkAlgorithmMode::Classic.label(), "经典原生（QUIC）");
    assert_eq!(LinkAlgorithmMode::UuEnhanced.label(), "Full 企业级协议");
    assert!(!LinkAlgorithmMode::UuEnhanced.label().contains("UU"));
    assert!(!LinkAlgorithmMode::UuEnhanced.label().contains("NN"));
    assert!(FakeTcpFecOwner::UuAdaptiveFec.label().contains("FF 数据面"));
    assert!(!FakeTcpFecOwner::UuAdaptiveFec.label().contains("UU"));
    assert!(!FakeTcpFecOwner::UuAdaptiveFec.label().contains("NN"));

    let balanced = UuEngineConfig::balanced();
    assert!(balanced.effective_drop_window_avoidance());
    assert!(balanced.effective_ecmp_multipath_select());
    assert_eq!(balanced.active_algorithm_count(), 8);

    let mut fake = UuEngineConfig::weak_net_qos();
    fake.link_mode = LinkAlgorithmMode::FakeTcpStealth;
    fake.ensure_faketcp_defaults();
    // Fake-TCP 模式下 [N12] ECMP 多源端口必须自动互斥抑制，[N11] PMTU 保持协同
    assert!(fake.effective_drop_window_avoidance());
    assert!(!fake.effective_ecmp_multipath_select());
    assert!(
        fake.conflict_report()
            .suppressed
            .iter()
            .any(|item| item.module_key == "n12_ecmp_multipath")
    );
}

#[test]
fn n11_drop_window_calibrator_detects_middle_hole_pmtu_and_roundtrips_pad_up() {
    let mut cal = DropWindowCalibrator::new(true, 1_420);

    // 模拟运营商过滤 [384..=512] 中段包长黑洞，且真实 PMTU 为 1200B（1360/1420 超限丢弃）
    for &sz in &DEFAULT_PROBE_SIZES {
        let ok = !(384..=512).contains(&sz) && sz <= 1_200;
        for _ in 0..3 {
            cal.record_probe(sz, ok.then_some(22));
        }
    }

    assert_eq!(cal.detected_window(), Some((384, 512)));
    assert_eq!(cal.effective_pmtu_bytes(), 1_200);

    // 命中黑洞窗口（420B）：自动密文内 Pad-Up 到 >512B 且 <=1200B，接收侧精确还原
    let payload_in_hole = vec![0x42u8; 420];
    let (wire, dodged) = cal.pad_datagram_if_needed(&payload_in_hole);
    assert!(dodged);
    assert!(wire.len() > 512 && wire.len() <= 1_200);
    assert_eq!(DropWindowCalibrator::unpad_datagram_if_needed(&wire), payload_in_hole);
    assert_eq!(cal.dodged_packets(), 1);

    // 未命中黑洞窗口（200B）：零字节开销原样直通
    let payload_safe = vec![0x11u8; 200];
    let (wire_safe, dodged_safe) = cal.pad_datagram_if_needed(&payload_safe);
    assert!(!dodged_safe);
    assert_eq!(wire_safe, payload_safe);

    // 校验快照桶状态可用于 UI 绘制绿/红/灰三色条
    let snap = cal.snapshot();
    assert!(snap.probed);
    assert!(
        snap.buckets
            .iter()
            .any(|b| b.size_bytes == 448 && b.status == PacketSizeProbeStatus::Dropped)
    );
    assert!(
        snap.buckets
            .iter()
            .any(|b| b.size_bytes == 1_360 && b.status == PacketSizeProbeStatus::OverMtu)
    );
    assert!(
        snap.buckets
            .iter()
            .any(|b| b.size_bytes == 768 && b.status == PacketSizeProbeStatus::Passed)
    );
}

#[test]
fn n12_ecmp_multipath_selector_avoids_lossy_paths_and_roundrobins_healthy_ones() {
    let mut ecmp = EcmpMultipathSelector::new(true, 4);
    ecmp.record_slot_metrics(0, 50001, 95.0, 18.5, 20, 16); // 高丢包烂路 -> Avoided
    ecmp.record_slot_metrics(1, 50002, 34.0, 0.3, 20, 20);  // 最优路 -> Primary
    ecmp.record_slot_metrics(2, 50003, 39.0, 1.1, 20, 20);  // 近优路 -> Active
    ecmp.record_slot_metrics(3, 50004, 62.0, 3.8, 20, 19);  // 备选 -> Standby

    let snap = ecmp.snapshot();
    assert_eq!(snap.len(), 4);
    assert_eq!(snap[0].role, EcmpPathRole::Avoided);
    assert_eq!(snap[1].role, EcmpPathRole::Primary);
    assert_eq!(snap[2].role, EcmpPathRole::Active);
    assert_eq!(snap[3].role, EcmpPathRole::Standby);
    assert_eq!(ecmp.role_counts(), (2, 1));

    // 连续选路 10 次，绝不能把业务帧发到 Avoided 槽位 0
    for _ in 0..10 {
        let picked = ecmp.select_next_tx_slot().expect("slot");
        assert!(picked == 1 || picked == 2, "unexpected slot {picked}");
    }
}

#[test]
fn n8_confidence_fec_and_scorecard_reflect_loss_recovery() {
    // 小样本（5/50 = 10%）的 95% Wilson 上界应明显高于点估计，大样本（500/5000）应收敛贴近 10%
    let u_small = wilson_upper_loss_bound_95(5, 50);
    let u_large = wilson_upper_loss_bound_95(500, 5000);
    assert!(u_small > 0.14 && u_small < 0.25);
    assert!(u_large > 0.10 && u_large < u_small);

    let (tier_lan, parity_lan, _) =
        select_confidence_fec_policy(true, TransportPathKind::DirectLan, 10, 100, 10.0, 8, 0.001, false);
    assert_eq!(tier_lan, FecTierKind::BypassLan);
    assert_eq!(parity_lan, 0);

    let (tier_wan, parity_wan, upper_pct) =
        select_confidence_fec_policy(true, TransportPathKind::Relay, 8, 100, 8.0, 8, 0.001, false);
    assert_eq!(tier_wan, FecTierKind::RsGf256);
    assert!((3..=6).contains(&parity_wan));
    assert!(upper_pct > 8.0);

    let residual = estimate_residual_loss_pct(8.0, tier_wan, 8, parity_wan);
    assert!(residual < 0.8, "residual loss {residual} should drop sharply");

    let (score_raw, _) = compute_link_experience_score(8.0, 45, 8);
    let (score_fec, grade_fec) = compute_link_experience_score(residual, 45, 8);
    assert!(score_fec > score_raw + 25);
    assert!(matches!(grade_fec, LinkScoreGrade::S | LinkScoreGrade::A));

    let mut rt = UuSessionRuntime::new(UuEngineConfig::weak_net_qos());
    rt.update_fec_state(TransportPathKind::Relay, 8.0, false, 12);
    rt.observe_link_latency(42, 6, 8.0);
    let tele = rt.telemetry_snapshot();
    assert!(tele.experience_score >= 85);
    assert!(tele.raw_loss_pct_x10 > tele.residual_loss_pct_x10);
    assert_eq!(tele.fec_recovered_packets, 12);
}
