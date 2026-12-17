//! `nndesk-ui` 针对 UU 企业级算法开关与 HUD 实时遥测条的回归测试。

use nndesk_application::ports::storage::AppSettings;
use nndesk_domain::{
    EndpointIdentity, FecTierKind, TelemetrySnapshot, TrafficShapingVerdict, TransportPathKind,
    UuEngineConfig, UuEnginePreset, UuEngineTelemetry,
};
use nndesk_ui::{
    bridge::{InMemoryUiBridge, UiAppBridge},
    session::telemetry_hud::format_hud_resolution_summary,
};

#[test]
fn ui_bridge_persists_uu_engine_presets_and_individual_switches() {
    let local = EndpointIdentity::parse("a".repeat(64)).expect("local endpoint");
    let bridge = InMemoryUiBridge::new(local, Vec::new(), Vec::new(), AppSettings::default());
    let mut settings = bridge.settings();
    let rev0 = settings.revision;
    assert!(settings.uu_engine.enabled);
    assert_eq!(settings.uu_engine.preset, UuEnginePreset::Balanced);

    // 切至弱网抗限速预设并保存
    settings.uu_engine.apply_preset(UuEnginePreset::WeakNetQos);
    let saved = bridge
        .save_settings(settings, rev0)
        .expect("save weak net qos preset");
    assert_eq!(saved.revision, rev0 + 1);
    assert!(saved.uu_engine.effective_qos_port_scanner());
    assert!(saved.uu_engine.effective_adaptive_rs_fec());

    // 关闭总开关后全部子算法生效态必须立即清零
    let mut disabled = saved.clone();
    disabled.uu_engine.enabled = false;
    let saved2 = bridge
        .save_settings(disabled, saved.revision)
        .expect("save disabled uu engine");
    assert_eq!(saved2.uu_engine.active_algorithm_count(), 0);
    assert!(!saved2.uu_engine.effective_alr_fast_probe());
}

#[test]
fn telemetry_snapshot_carries_uu_engine_live_status_cleanly() {
    let cfg = UuEngineConfig::weak_net_qos();
    let snap = TelemetrySnapshot {
        path_kind: TransportPathKind::DirectWan,
        rtt_ms: 28,
        fps: 60.0,
        bitrate_kbps: 18_500,
        hw_accelerated: true,
        host_hw_encode: Some(true),
        uu_engine: UuEngineTelemetry {
            enabled: true,
            active_count: cfg.active_algorithm_count(),
            alr_frozen: false,
            alr_fast_probing: true,
            shaping_verdict: TrafficShapingVerdict::IspTrafficShaping,
            active_qos_port: Some(17842),
            port_swapped_once: true,
            fec_tier: FecTierKind::RsGf256,
            fec_recovered_packets: 19,
            media_dropped_inflight_frames: 0,
            ..UuEngineTelemetry::default()
        },
        ..TelemetrySnapshot::default()
    };

    assert!(snap.uu_engine.enabled);
    assert_eq!(snap.uu_engine.fec_tier.label(), "RS-GF256");
    assert_eq!(snap.uu_engine.shaping_verdict.label(), "疑似限速");
    assert_eq!(
        nndesk_domain::LinkAlgorithmMode::UuEnhanced.label(),
        "Full 企业级协议"
    );
    assert!(!format_hud_resolution_summary((2560, 1440), &snap).is_empty());
}
