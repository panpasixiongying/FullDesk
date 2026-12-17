//! Fake-TCP + TLS 1.3 协议互斥与协同仲裁矩阵外部集成测试。

use nndesk_domain::{
    DEFAULT_FAKETCP_MTU, FakeTcpFecOwner, LinkAlgorithmMode, MAX_FAKETCP_MTU, MIN_FAKETCP_MTU,
    TlsFingerprintPreset, UuEngineConfig, UuEnginePreset,
};

#[test]
fn faketcp_auto_suppresses_incompatible_udp_and_obfs_modules() {
    let mut cfg = UuEngineConfig::weak_net_qos();
    cfg.qos_multi_src_port = true;
    // 弱网预设 + 手动开启 [U4] 下，[U3]/[U4]/[U6]/[U8] 原先均开启
    assert!(cfg.effective_qos_port_scanner());
    assert!(cfg.effective_qos_multi_src_port());
    assert!(cfg.effective_qos_first_packet_obfs());
    assert!(cfg.effective_webrtc_p2p_upgrade());
    assert!(cfg.effective_adaptive_rs_fec());

    // 切换至 Fake-TCP TLS 1.3 模式
    cfg.link_mode = LinkAlgorithmMode::FakeTcpStealth;
    cfg.ensure_faketcp_defaults();
    cfg.validate().expect("Fake-TCP 默认配置校验应通过");

    // 硬互斥项全部被自动门禁关闭
    assert!(cfg.is_faketcp_active());
    assert!(!cfg.effective_qos_port_scanner());
    assert!(!cfg.effective_qos_multi_src_port());
    assert!(!cfg.effective_qos_first_packet_obfs());
    assert!(!cfg.effective_webrtc_p2p_upgrade());

    // 协同项保持开启
    assert!(cfg.effective_alr_fast_probe());
    assert!(cfg.effective_relative_path_switch());
    assert!(cfg.effective_qos_shaping_detector());
    assert!(cfg.effective_multi_relay_score_router());
    assert!(cfg.effective_media_enterprise_guard());
    assert!(cfg.effective_input_audio_polish());

    // 默认单层 FEC 归属 UU 自适应层
    assert_eq!(cfg.fake_tcp.fec_owner, FakeTcpFecOwner::UuAdaptiveFec);
    assert!(cfg.effective_adaptive_rs_fec());

    // 冲突仲裁报告明确列出全部被避让项与 MTU 钳制
    let report = cfg.conflict_report();
    assert_eq!(report.effective_mode, LinkAlgorithmMode::FakeTcpStealth);
    assert_eq!(report.effective_mtu_bytes, DEFAULT_FAKETCP_MTU);
    assert!(
        report.suppressed.len() >= 4,
        "应至少报告 [U3]/[U4]/[U6]/WebRTC P2P 四项硬互斥"
    );
    assert!(!report.synergistic.is_empty());
}

#[test]
fn faketcp_single_layer_fec_arbitration_prevents_double_fec() {
    let mut cfg = UuEngineConfig::weak_net_qos();
    cfg.link_mode = LinkAlgorithmMode::FakeTcpStealth;
    cfg.ensure_faketcp_defaults();

    // 1. 归属 UU 自适应层
    cfg.fake_tcp.fec_owner = FakeTcpFecOwner::UuAdaptiveFec;
    assert!(cfg.effective_adaptive_rs_fec());

    // 2. 归属承载层：自动关闭 UU [U8] 杜绝双层叠加
    cfg.fake_tcp.fec_owner = FakeTcpFecOwner::CarrierFec;
    assert!(!cfg.effective_adaptive_rs_fec());
    let report_carrier = cfg.conflict_report();
    assert!(
        report_carrier
            .suppressed
            .iter()
            .any(|item| item.module.contains("[U8]"))
    );

    // 3. 彻底关闭 FEC
    cfg.fake_tcp.fec_owner = FakeTcpFecOwner::Disabled;
    assert!(!cfg.effective_adaptive_rs_fec());
}

#[test]
fn faketcp_mtu_bounds_and_classic_passthrough_compatibility() {
    let mut cfg = UuEngineConfig::balanced();
    cfg.link_mode = LinkAlgorithmMode::FakeTcpStealth;
    cfg.ensure_faketcp_defaults();

    cfg.fake_tcp.mtu = MIN_FAKETCP_MTU - 1;
    assert!(cfg.validate().is_err());

    cfg.fake_tcp.mtu = MAX_FAKETCP_MTU + 1;
    assert!(cfg.validate().is_err());

    cfg.fake_tcp.mtu = 1320;
    cfg.fake_tcp.fingerprint = TlsFingerprintPreset::Firefox;
    assert!(cfg.validate().is_ok());
    assert_eq!(cfg.effective_mtu_bytes(), 1320);

    // 预设 Off 关闭总开关后即便 link_mode 是 FakeTcpStealth 也直通原生
    let mut off_cfg = UuEngineConfig::off();
    off_cfg.link_mode = LinkAlgorithmMode::FakeTcpStealth;
    assert_eq!(off_cfg.effective_link_mode(), LinkAlgorithmMode::Classic);
    assert!(!off_cfg.is_faketcp_active());
    assert_eq!(off_cfg.preset, UuEnginePreset::Off);
    assert!(off_cfg.conflict_report().suppressed.is_empty());
}
