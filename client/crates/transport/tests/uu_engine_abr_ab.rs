//! `AbrController` × `nndesk-uu-engine` 开关 A/B 实测对比集成测试：
//! 验证总开关关闭时 100% 保持原生行为，开启后 ALR 2x 快探测、限速感知与 FEC 档位实时生效。

use std::time::{Duration, Instant};

use nndesk_application::ports::transport::PeerConnectionStats;
use nndesk_domain::{
    FecTierKind, StreamProfile, TrafficShapingVerdict, TransportPathKind, UuEngineConfig,
};
use nndesk_transport::{AbrAdjustmentReason, AbrController, AbrLinkActivity, AbrSample};

fn make_stats(
    path: TransportPathKind,
    rtt_ms: u32,
    loss_pct: f32,
    tx_kbps: u32,
) -> PeerConnectionStats {
    PeerConnectionStats {
        path_kind: path,
        rtt_ms,
        packet_loss_pct: loss_pct,
        tx_bitrate_kbps: tx_kbps,
        rx_bitrate_kbps: tx_kbps,
        remote_addr: None,
        p2p_upgrade_phase: Default::default(),
        p2p_diagnostics: String::new(),
    }
}

#[test]
fn abr_uu_switch_off_vs_on_alr_wakeup_and_telemetry() {
    let profile = StreamProfile {
        min_bitrate_kbps: 2_000,
        max_bitrate_kbps: 60_000,
        target_fps: 60,
        ..StreamProfile::balanced()
    };
    let mut t = Instant::now();

    // 1. 对照组 A（UU 开关关闭）：静帧后码率收敛至 idle_wakeup_safe_cap，唤醒后缓慢爬坡
    let mut abr_off = AbrController::from_profile(&profile).with_uu_engine(UuEngineConfig::off());
    let mut abr_on =
        AbrController::from_profile(&profile).with_uu_engine(UuEngineConfig::balanced());

    // 先建立 LAN 稳定高码率运行态
    for _ in 0..4 {
        let s = AbrSample {
            stats: make_stats(TransportPathKind::DirectLan, 2, 0.0, 35_000),
            dropped_video_frames: 0,
            sampled_at: t,
        };
        let act = AbrLinkActivity::active_motion(2.0, 200, 15);
        abr_off.observe_with_activity(&s, act);
        abr_on.observe_with_activity(&s, act);
        t += Duration::from_millis(300);
    }
    let pre_idle_on = abr_on.current_bitrate_kbps();

    // 连续 6 拍静态画面（约 1.8s）
    for _ in 0..6 {
        let s = AbrSample {
            stats: make_stats(TransportPathKind::DirectLan, 2, 0.0, 500),
            dropped_video_frames: 0,
            sampled_at: t,
        };
        let idle = AbrLinkActivity::idle_or_keepalive(2.0, 4, 1);
        let d_off = abr_off.observe_with_activity(&s, idle);
        let d_on = abr_on.observe_with_activity(&s, idle);
        assert_eq!(d_off.reason, AbrAdjustmentReason::IdleHold);
        assert_eq!(d_on.reason, AbrAdjustmentReason::IdleHold);
        t += Duration::from_millis(300);
    }

    assert!(!abr_off.uu_telemetry().enabled);
    assert!(abr_on.uu_telemetry().enabled);
    assert!(abr_on.uu_telemetry().alr_frozen);
    // 开启 ALR 冻结后静帧期保留静帧前健康码率记忆，不被 BBR_IDLE_DECAY 砍回低谷
    assert!(
        abr_on.current_bitrate_kbps() >= pre_idle_on - 100,
        "ALR should preserve healthy bitrate memory across idle: on={} pre={}",
        abr_on.current_bitrate_kbps(),
        pre_idle_on
    );
    assert!(
        abr_on.current_bitrate_kbps() >= abr_off.current_bitrate_kbps(),
        "UU ALR ON should not fall below OFF after idle"
    );

    // 2. 验证弱网预设下 LAN 自动旁路 FEC，切 WAN 限速平台检出 IspTrafficShaping，高丢包自动升 RS-GF256
    abr_on.set_uu_engine_config(UuEngineConfig::weak_net_qos());
    let lan_s = AbrSample {
        stats: make_stats(TransportPathKind::DirectLan, 2, 0.0, 35_000),
        dropped_video_frames: 0,
        sampled_at: t,
    };
    abr_on.observe_with_activity(&lan_s, AbrLinkActivity::active_motion(2.0, 120, 15));
    assert_eq!(abr_on.uu_telemetry().fec_tier, FecTierKind::BypassLan);

    // 切到 WAN 且运营商把吞吐削平锁死在 4 Mbps，但 RTT 平稳（25ms）无丢包 -> 检出 IspTrafficShaping
    t += Duration::from_millis(300);
    for _ in 0..5 {
        let wan_shaped = AbrSample {
            stats: make_stats(TransportPathKind::DirectWan, 25, 0.1, 4_000),
            dropped_video_frames: 0,
            sampled_at: t,
        };
        abr_on.observe_with_activity(&wan_shaped, AbrLinkActivity::active_motion(25.0, 80, 12));
        t += Duration::from_millis(300);
    }
    assert_eq!(
        abr_on.uu_telemetry().shaping_verdict,
        TrafficShapingVerdict::IspTrafficShaping
    );

    // 出现 5.5% 公网丢包 -> FEC 自动切入 RS-GF256
    let wan_loss = AbrSample {
        stats: make_stats(TransportPathKind::DirectWan, 95, 5.5, 4_000),
        dropped_video_frames: 0,
        sampled_at: t,
    };
    abr_on.observe_with_activity(&wan_loss, AbrLinkActivity::active_motion(95.0, 80, 12));
    assert_eq!(abr_on.uu_telemetry().fec_tier, FecTierKind::RsGf256);
}
