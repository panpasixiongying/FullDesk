//! `nndesk-uu-engine` 10 大 UU 企业级算法全量外置集成测试与 A/B 开关验证套件。

use std::time::{Duration, Instant};

use nndesk_domain::{
    FecTierKind, TrafficShapingVerdict, TransportPathKind, UuEngineConfig, UuEnginePreset,
};
use nndesk_uu_engine::{
    UuSessionRuntime,
    alr::{AlrFastProbeController, AlrProbeAction},
    fec::{AdaptiveFecCodec, select_fec_policy},
    input_polish::{
        DpiCursorCacheKey, DragGesturePhase, DragGestureTracker, expand_unicode_to_utf16_pairs,
        should_restore_default_microphone,
    },
    media_guard::{
        BitrateRunawayGuard, CapabilityRuleSet, DirtyRect, InflightFrameGate, KeyedMutexAction,
        classify_keyed_mutex_status, should_use_single_dirty_fast_path,
    },
    multi_src_port::MultiSrcPortRotator,
    obfs_pad::FirstPacketObfsPadder,
    port_scanner::{
        UdpPortScanner, compute_probe_interval_ms, decode_probe_packet, encode_probe_packet,
    },
    relative_judge::{HeartBeater32, PathQualityMetrics, RelativeSwitchJudge, SwitchVerdict},
    relay_scorer::{MultiRelayScoreRouter, RelayCandidate, RelaySelection},
    traffic_monitor::{TrafficShapingDetector, TrafficWindowSample},
};

#[test]
fn u0_config_presets_and_master_switch_gating() {
    let mut cfg = UuEngineConfig::off();
    assert!(!cfg.enabled);
    assert_eq!(cfg.active_algorithm_count(), 0);
    assert!(!cfg.effective_alr_fast_probe());
    assert!(cfg.validate().is_ok());

    cfg.apply_preset(UuEnginePreset::Balanced);
    assert!(cfg.enabled);
    assert!(cfg.effective_alr_fast_probe());
    assert!(cfg.effective_relative_path_switch());
    assert!(!cfg.effective_qos_port_scanner());
    assert!(!cfg.effective_adaptive_rs_fec());
    assert!(cfg.validate().is_ok());

    cfg.apply_preset(UuEnginePreset::WeakNetQos);
    assert!(cfg.effective_qos_port_scanner());
    assert!(cfg.effective_qos_first_packet_obfs());
    assert!(cfg.effective_adaptive_rs_fec());
    assert!(cfg.validate().is_ok());

    // 关闭总开关时所有子算法必须立即失效（A/B 回退原生保障）。
    cfg.enabled = false;
    assert_eq!(cfg.active_algorithm_count(), 0);
    assert!(!cfg.effective_alr_fast_probe());
    assert!(!cfg.effective_adaptive_rs_fec());
}

#[test]
fn u1_alr_freezes_idle_samples_and_fast_probes_2x_bounded() {
    let mut alr = AlrFastProbeController::new(true, 80_000);

    // 活跃态记录 40 Mbps 健康基线
    assert_eq!(
        alr.evaluate(false, false, 40_000.0, 100_000.0),
        AlrProbeAction::PassThrough
    );

    // 静帧 3 拍：冻结样本并保持 40 Mbps 记忆
    for _ in 0..3 {
        assert_eq!(
            alr.evaluate(true, false, 40_000.0, 100_000.0),
            AlrProbeAction::FreezeSample {
                held_bitrate_kbps: 40_000.0
            }
        );
    }
    assert!(alr.is_frozen());

    // 唤醒进入运动（假设底层当前跌至 15 Mbps）：严格 2x 探测到 30 Mbps（而非 10x 洪峰），下一拍再爬到 40 Mbps
    assert_eq!(
        alr.evaluate(false, false, 15_000.0, 100_000.0),
        AlrProbeAction::FastWakeupProbe {
            target_bitrate_kbps: 30_000.0
        }
    );
    assert_eq!(
        alr.evaluate(false, false, 30_000.0, 100_000.0),
        AlrProbeAction::FastWakeupProbe {
            target_bitrate_kbps: 40_000.0
        }
    );

    // 关闭开关后直接透传
    alr.reconfigure(false, 80_000);
    assert_eq!(
        alr.evaluate(true, false, 20_000.0, 100_000.0),
        AlrProbeAction::PassThrough
    );
}

#[test]
fn u2_relative_switch_judge_holds_when_both_bad_and_respects_cooldown() {
    let mut judge = RelativeSwitchJudge::new(true, 45, 5);
    let t0 = Instant::now();

    // 整体网络都差（两者都 8% 丢包、90ms 延迟）：绝不瞎跳！
    let bad_cur = PathQualityMetrics {
        rtt_ms: 92.0,
        loss_pct: 8.0,
        jitter_ms: 15.0,
        score: 520,
    };
    let bad_shadow = PathQualityMetrics {
        rtt_ms: 88.0,
        loss_pct: 7.5,
        jitter_ms: 14.0,
        score: 524, // 仅差 4 分 <= 5 分容差
    };
    assert_eq!(
        judge.evaluate_switch(t0, bad_cur, bad_shadow, 6),
        SwitchVerdict::HoldCurrent
    );

    // 影子明显更优（延迟低 65ms、无丢包）：允许切换
    let good_shadow = PathQualityMetrics {
        rtt_ms: 25.0,
        loss_pct: 0.0,
        jitter_ms: 2.0,
        score: 860,
    };
    assert_eq!(
        judge.evaluate_switch(t0, bad_cur, good_shadow, 6),
        SwitchVerdict::SwitchToCandidate
    );

    // 45s 冷却期内拒绝二次切换防乒乓
    assert_eq!(
        judge.evaluate_switch(t0 + Duration::from_secs(20), bad_cur, good_shadow, 8),
        SwitchVerdict::HoldCurrent
    );
    assert_eq!(
        judge.evaluate_switch(t0 + Duration::from_secs(50), bad_cur, good_shadow, 8),
        SwitchVerdict::SwitchToCandidate
    );

    // 三项不更差才升级校验
    assert!(RelativeSwitchJudge::is_candidate_non_worse_upgrade(
        bad_cur,
        good_shadow
    ));
    let higher_jitter = PathQualityMetrics {
        rtt_ms: 20.0,
        loss_pct: 0.0,
        jitter_ms: 30.0, // 抖动更差，拒绝盲切
        score: 850,
    };
    assert!(!RelativeSwitchJudge::is_candidate_non_worse_upgrade(
        bad_cur,
        higher_jitter
    ));

    // 32 包交替心跳状态机校验
    let mut hb = HeartBeater32::new();
    for _ in 0..31 {
        hb.observe_send_probe(false);
    }
    hb.observe_send_probe(false);
    let sig = hb.settle_receive_round(2, 5);
    assert!(matches!(
        sig,
        nndesk_uu_engine::relative_judge::HeartBeatSignal::CompareWithShadow { .. }
    ));
}

#[test]
fn u3_qos_port_scanner_rate_formula_clock_rollback_and_swap_once() {
    assert_eq!(compute_probe_interval_ms(8), 50); // 3.75 * 8 = 30 -> clamped to 50ms
    assert_eq!(compute_probe_interval_ms(20), 75); // 3.75 * 20 = 75ms
    assert_eq!(compute_probe_interval_ms(40), 150);

    let pkt = encode_probe_packet(12_345, 7, 17842);
    assert_eq!(decode_probe_packet(&pkt), Some((12_345, 7, 17842)));

    let mut scanner = UdpPortScanner::new(true, 7842, &[17842, 27842]);
    for i in 0..4 {
        let p1 = scanner.build_probe_for_port(7842, 1_000 + i * 100);
        // 7842 被限速，RTT 90ms
        assert_eq!(
            scanner.on_probe_reply(7842, &p1, 1_090 + i * 100),
            Some(90.0)
        );
        // 时钟回拨样本（now < sent）必须丢弃
        assert_eq!(scanner.on_probe_reply(7842, &p1, 900), None);

        let p2 = scanner.build_probe_for_port(17842, 1_000 + i * 100);
        // 17842 畅通，RTT 18ms
        assert_eq!(
            scanner.on_probe_reply(17842, &p2, 1_018 + i * 100),
            Some(18.0)
        );
    }

    // 首次择优热替换切到 17842
    assert_eq!(scanner.try_commit_once_swap(3, 15.0), Some(17842));
    assert!(scanner.swapped_once());
    assert_eq!(scanner.active_port(), 17842);

    // 灵魂铁律：同连接内严禁二次热替换
    for i in 0..4 {
        let p3 = scanner.build_probe_for_port(27842, 2_000 + i * 100);
        assert_eq!(
            scanner.on_probe_reply(27842, &p3, 2_005 + i * 100),
            Some(5.0)
        );
    }
    assert_eq!(scanner.try_commit_once_swap(3, 5.0), None);
    assert_eq!(scanner.active_port(), 17842);
}

#[test]
fn u4_u5_u6_multi_src_port_shaping_detector_and_obfs_padding() {
    let mut rot = MultiSrcPortRotator::new(true, 4);
    assert_eq!(
        (0..6).map(|_| rot.next_slot_index()).collect::<Vec<_>>(),
        vec![0, 1, 2, 3, 0, 1]
    );
    rot.set_symmetric_nat(true);
    assert_eq!(rot.next_slot_index(), 0);

    // [U5] 区分真实拥塞 vs 运营商限速整形
    let mut detector = TrafficShapingDetector::new(true, 6);
    for _ in 0..5 {
        let v = detector.observe(
            true,
            TrafficWindowSample {
                target_bitrate_kbps: 20_000,
                actual_bitrate_kbps: 5_000, // 被削平锁死在 5Mbps
                rtt_min_ms: 20.0,
                rtt_max_ms: 24.0,
                rtt_mean_ms: 22.0, // RTT 平稳
                loss_pct: 0.2,
            },
            250,
        );
        if detector.uplink_total_bytes() > 500_000 {
            assert_eq!(v, TrafficShapingVerdict::IspTrafficShaping);
        }
    }
    assert_eq!(
        detector.last_verdict(),
        TrafficShapingVerdict::IspTrafficShaping
    );

    // [U6] 首包随机填充往返无损，关闭开关零开销透传
    let mut padder = FirstPacketObfsPadder::new(true, 16, 64, 42);
    let payload = b"hello-nndesk-handshake";
    let wrapped = padder.wrap_first_packet(payload);
    assert!(wrapped.len() >= payload.len() + 4 + 16);
    assert!(wrapped.len() <= payload.len() + 4 + 64);
    assert_eq!(
        FirstPacketObfsPadder::unwrap_first_packet(&wrapped),
        payload
    );

    padder.reconfigure(false, 16, 64);
    assert_eq!(padder.wrap_first_packet(payload), payload);
}

#[test]
fn u7_relay_1000_point_score_router_pending_and_probabilistic_share() {
    let router = MultiRelayScoreRouter::new(true, 5);

    let pending_list = vec![RelayCandidate {
        id: "sh-1".into(),
        url: "https://sh1.example.com".into(),
        client_to_relay_ms: None,
        relay_to_host_ms: 0,
        load_pct: 20,
        mode_factor: 1.0,
        loss_pct: 0,
    }];
    assert_eq!(router.select(&pending_list, 0), RelaySelection::Pending);

    let candidates = vec![
        RelayCandidate {
            id: "near-bad-second-hop".into(),
            url: "https://a.example.com".into(),
            client_to_relay_ms: Some(15),
            relay_to_host_ms: 140, // 总路径差
            load_pct: 30,
            mode_factor: 1.0,
            loss_pct: 0,
        },
        RelayCandidate {
            id: "best-total-path".into(),
            url: "https://b.example.com".into(),
            client_to_relay_ms: Some(20),
            relay_to_host_ms: 15, // 2*20 + 15 = 55 -> s_rtt = 645, total = 945
            load_pct: 50,
            mode_factor: 1.0,
            loss_pct: 3, // 出厂 w_loss = 0 不受短窗噪声影响
        },
        RelayCandidate {
            id: "close-second".into(),
            url: "https://c.example.com".into(),
            client_to_relay_ms: Some(21),
            relay_to_host_ms: 16, // 2*21 + 16 = 58 -> s_rtt = 642, total = 942 (分差 3 <= 5)
            load_pct: 40,
            mode_factor: 1.0,
            loss_pct: 0,
        },
        RelayCandidate {
            id: "timed-out".into(),
            url: "https://dead.example.com".into(),
            client_to_relay_ms: Some(2_000), // 超时直接淘汰
            relay_to_host_ms: 10,
            load_pct: 10,
            mode_factor: 1.0,
            loss_pct: 0,
        },
    ];

    // roll <= 180 选最优 b
    match router.select(&candidates, 100) {
        RelaySelection::Selected(s) => assert_eq!(s.id, "best-total-path"),
        other => panic!("unexpected selection: {other:?}"),
    }
    // roll > 180 且分差 <= 5 分：按 ~29.3% 概率分摊到 c
    match router.select(&candidates, 220) {
        RelaySelection::Selected(s) => assert_eq!(s.id, "close-second"),
        other => panic!("unexpected selection: {other:?}"),
    }
}

#[test]
fn u8_adaptive_fec_lan_bypass_xor_dup_and_rs_gf256_multi_loss_recovery() {
    // LAN 必须自动旁路
    assert_eq!(
        select_fec_policy(true, TransportPathKind::DirectLan, 10.0, true),
        (FecTierKind::BypassLan, 0)
    );
    // WAN 关键帧走 2x Dup
    assert_eq!(
        select_fec_policy(true, TransportPathKind::DirectWan, 2.0, true),
        (FecTierKind::DupKeyframe, 1)
    );
    // WAN 2% 走 XOR，6% 走 RS-GF256
    assert_eq!(
        select_fec_policy(true, TransportPathKind::DirectWan, 2.0, false),
        (FecTierKind::Xor, 1)
    );
    assert_eq!(
        select_fec_policy(true, TransportPathKind::DirectWan, 6.0, false),
        (FecTierKind::RsGf256, 2)
    );

    // 验证真 Reed-Solomon GF(256)：K=6 数据分片 + M=3 校验分片，任意丢失 3 个分片 100% 字节级无损恢复！
    let data: Vec<Vec<u8>> = (0..6)
        .map(|i| (0..128).map(|j| ((i * 37 + j * 13) & 0xFF) as u8).collect())
        .collect();
    let parities = AdaptiveFecCodec::encode(FecTierKind::RsGf256, &data, 3).expect("RS encode");
    assert_eq!(parities.len(), 3);

    let mut received: Vec<Option<Vec<u8>>> =
        data.iter().cloned().chain(parities).map(Some).collect();
    // 模拟丢弃 3 个数据分片（索引 0, 2, 5）
    received[0] = None;
    received[2] = None;
    received[5] = None;

    let recovered = AdaptiveFecCodec::decode(FecTierKind::RsGf256, 6, &mut received)
        .expect("RS decode should recover 3 lost shards");
    assert_eq!(recovered, 3);
    for (i, orig) in data.iter().enumerate() {
        assert_eq!(received[i].as_ref().unwrap(), orig);
    }

    // 验证 XOR 单丢包恢复
    let xor_p = AdaptiveFecCodec::encode(FecTierKind::Xor, &data, 1).expect("XOR encode");
    let mut xor_rx: Vec<Option<Vec<u8>>> = data.iter().cloned().chain(xor_p).map(Some).collect();
    xor_rx[3] = None;
    assert_eq!(
        AdaptiveFecCodec::decode(FecTierKind::Xor, 6, &mut xor_rx).unwrap(),
        1
    );
    assert_eq!(xor_rx[3].as_ref().unwrap(), &data[3]);
}

#[test]
fn u9_u10_media_guard_blacklist_input_polish_and_runtime_telemetry() {
    let mut gate = InflightFrameGate::new(true);
    assert!(gate.try_acquire_slot());
    assert!(!gate.try_acquire_slot()); // 在途上限=1，必须直接丢弃绝不重试
    assert_eq!(gate.dropped_frames(), 1);
    gate.release_slot();
    assert!(gate.try_acquire_slot());

    assert_eq!(
        classify_keyed_mutex_status(0x80),
        KeyedMutexAction::RebuildTexture
    );
    assert!(should_use_single_dirty_fast_path(
        1920,
        1080,
        &[DirtyRect {
            width: 200,
            height: 100
        }]
    ));

    let rules = CapabilityRuleSet::default();
    let gtx960 = rules.evaluate_gpu("NVIDIA GeForce GTX 960");
    assert!(gtx960.disable_hevc && gtx960.disable_av1);
    let radeon780m = rules.evaluate_gpu("AMD Radeon 780M Graphics");
    assert!(radeon780m.enforce_rate_guard);

    let mut rc = BitrateRunawayGuard::new(true, 10_000);
    // 模拟编码器单帧失控吐出 2 MB（远超 10Mbps 预算）
    assert!(!rc.admit_frame_before_encode(16, 2_000_000));

    // [U10] 拖拽手势 + Emoji 代理对 + DPI 光标键 + 条件还原麦克风
    let mut drag = DragGestureTracker::default();
    let b = drag.begin(10, 20);
    let m = drag.move_to(30, 40).unwrap();
    let e = drag.end(50, 60, false).unwrap();
    assert_eq!(b.gesture_id, m.gesture_id);
    assert_eq!(m.gesture_id, e.gesture_id);
    assert_eq!(b.phase, DragGesturePhase::Begin);
    assert_eq!(e.phase, DragGesturePhase::End);
    assert_eq!(e.seq, 2);

    let units = expand_unicode_to_utf16_pairs("A中🚀");
    assert_eq!(units.len(), 3);
    assert_eq!(units[0].len(), 1);
    assert_eq!(units[1].len(), 1);
    assert_eq!(units[2].len(), 2); // Emoji 必须成对展开

    let k1 = DpiCursorCacheKey {
        shape_hash: 99,
        width: 32,
        height: 32,
        hotspot_x: 0,
        hotspot_y: 0,
        dpi_scale_pct: 100,
        monochrome: false,
    };
    let mut k2 = k1;
    k2.dpi_scale_pct = 150;
    assert_ne!(k1, k2);
    assert!(!should_restore_default_microphone(true, false));
    assert!(should_restore_default_microphone(true, true));

    // 聚合运行时遥测快照验证
    let mut rt = UuSessionRuntime::new(UuEngineConfig::weak_net_qos());
    rt.update_fec_state(TransportPathKind::DirectWan, 5.0, false, 12);
    rt.record_qos_port_state(17842, true);
    let snap = rt.telemetry_snapshot();
    assert!(snap.enabled);
    assert_eq!(snap.active_qos_port, Some(17842));
    assert!(snap.port_swapped_once);
    assert_eq!(snap.fec_tier, FecTierKind::RsGf256);
    assert_eq!(snap.fec_recovered_packets, 12);
}
// @author kongweiguang
/// 副本不足时必须保留原始分片，便于后续重试。
#[test]
fn failed_duplicate_decode_is_atomic() {
    let mut shards = [None, None, Some(vec![1]), None];
    let before = shards.clone();
    assert!(AdaptiveFecCodec::decode(FecTierKind::DupKeyframe, 2, &mut shards).is_err());
    assert_eq!(shards, before);
}

/// 极端冗余数量应返回配置错误。
#[test]
fn parity_count_cannot_overflow() {
    assert!(AdaptiveFecCodec::encode(FecTierKind::RsGf256, &[vec![1]], usize::MAX).is_err());
}
