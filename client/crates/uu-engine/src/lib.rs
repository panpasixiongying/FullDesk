//! `nndesk-uu-engine` —— 独立可开关的 NN 企业级网络与媒体增强算法内核。
//!
//! 包含 12 项纯 Rust 洁净室实现的企业级算法模块，全部受 `nndesk_domain::UuEngineConfig` 开关控制：
//! - `[N1]` `alr`：ALR 严格样本冻结 + 2x 有界快探测（根治静态画面转动态发糊）；
//! - `[N2]` `relative_judge`：32 包交替心跳 + 影子对照相对判据 + 5 分容差防抖；
//! - `[N3]` `port_scanner`：L1 恒速多端口探测 (`max(50, 3.75*n) ms`) + 每连接一次性热替换钉死；
//! - `[N4]` `multi_src_port`：L2 多源端口轮转池（抗五元组令牌桶限速）；
//! - `[N5]` `traffic_monitor`：双上下文旁路流量监测（区分真实拥塞与运营商限速整形）；
//! - `[N6]` `obfs_pad`：L3 首包随机长度填充混淆（抗 DPI 特征限速）；
//! - `[N7]` `relay_scorer`：多中继 1000 分总路径路由评分 + 同档 29.3% 概率分摊 + `Pending` 探测占位；
//! - `[N8]` `fec`：95% 单侧置信界四级自适应 RS-FEC（LAN 自动旁路，公网 Dir/Dup/Xor/RS-GF256）；
//! - `[N9]` `media_guard`：在途=1帧丢弃不重试 + 单脏区快路径 + 跨卡三档定死 + GPU 规则库与码率兜底；
//! - `[N10]` `input_polish`：拖拽手势状态机 + UTF-16 代理对 + DPI 光标缓存 + 条件式麦克风还原；
//! - `[N11]` `drop_window`：UDP 包长黑洞自动扫描 + 动态 PMTU 钳制 + 密文内 Pad-Up 绕行；
//! - `[N12]` `ecmp_multipath`：ECMP 多源端口并行探测 + 上下行独立择优（最多 4 路自动躲避烂路由）。

pub mod alr;
pub mod chroma_adaptive;
pub mod drop_window;
pub mod ecmp_multipath;
pub mod fec;
pub mod input_polish;
pub mod media_guard;
pub mod multi_src_port;
pub mod obfs_pad;
pub mod port_scanner;
pub mod relative_judge;
pub mod relay_scorer;
pub mod traffic_monitor;

use nndesk_domain::{
    FecTierKind, TransportPathKind, UuEngineConfig, UuEngineTelemetry,
    compute_link_experience_score,
};

/// 单会话 NN 企业级算法聚合运行时，统一负责开关热同步与实时遥测快照输出。
#[derive(Clone, Debug)]
pub struct UuSessionRuntime {
    config: UuEngineConfig,
    pub alr: alr::AlrFastProbeController,
    pub relative_judge: relative_judge::RelativeSwitchJudge,
    pub heartbeater: relative_judge::HeartBeater32,
    pub traffic_monitor: traffic_monitor::TrafficShapingDetector,
    pub multi_src_port: multi_src_port::MultiSrcPortRotator,
    pub obfs_padder: obfs_pad::FirstPacketObfsPadder,
    pub relay_router: relay_scorer::MultiRelayScoreRouter,
    pub inflight_gate: media_guard::InflightFrameGate,
    pub drop_window: drop_window::DropWindowCalibrator,
    pub ecmp_selector: ecmp_multipath::EcmpMultipathSelector,
    active_qos_port: Option<u16>,
    port_swapped_once: bool,
    current_fec_tier: FecTierKind,
    current_fec_parity: usize,
    fec_recovered_packets: u64,
    fec_encoded_blocks: u64,
    fec_confidence_upper_loss_pct: f32,
    last_raw_loss_pct: f32,
    last_residual_loss_pct: f32,
    last_rtt_ms: u32,
    last_jitter_ms: u32,
    obfs_padded_packets: u64,
    src_port_rotations: u32,
    path_switches: u32,
    selected_relay_url: Option<String>,
    selected_relay_score: Option<u16>,
}

impl UuSessionRuntime {
    pub fn new(config: UuEngineConfig) -> Self {
        let alr = alr::AlrFastProbeController::new(
            config.effective_alr_fast_probe(),
            config.alr_probe_max_bitrate_kbps,
        );
        let relative_judge = relative_judge::RelativeSwitchJudge::new(
            config.effective_relative_path_switch(),
            config.switch_cooldown_secs,
            config.score_hysteresis_margin,
        );
        let traffic_monitor = traffic_monitor::TrafficShapingDetector::new(
            config.effective_qos_shaping_detector(),
            8,
        );
        let multi_src_port =
            multi_src_port::MultiSrcPortRotator::new(config.effective_qos_multi_src_port(), 8);
        let obfs_padder = obfs_pad::FirstPacketObfsPadder::new(
            config.effective_qos_first_packet_obfs(),
            config.obfs_pad_min_bytes,
            config.obfs_pad_max_bytes,
            0x0000_5555_4E4E_2026,
        );
        let relay_router = relay_scorer::MultiRelayScoreRouter::new(
            config.effective_multi_relay_score_router(),
            config.score_hysteresis_margin,
        );
        let inflight_gate =
            media_guard::InflightFrameGate::new(config.effective_media_enterprise_guard());
        let drop_window = drop_window::DropWindowCalibrator::new(
            config.effective_drop_window_avoidance(),
            config.effective_mtu_bytes(),
        );
        let ecmp_selector = ecmp_multipath::EcmpMultipathSelector::new(
            config.effective_ecmp_multipath_select(),
            ecmp_multipath::DEFAULT_ECMP_SLOT_COUNT,
        );

        Self {
            config,
            alr,
            relative_judge,
            heartbeater: relative_judge::HeartBeater32::new(),
            traffic_monitor,
            multi_src_port,
            obfs_padder,
            relay_router,
            inflight_gate,
            drop_window,
            ecmp_selector,
            active_qos_port: None,
            port_swapped_once: false,
            current_fec_tier: FecTierKind::Disabled,
            current_fec_parity: 0,
            fec_recovered_packets: 0,
            fec_encoded_blocks: 0,
            fec_confidence_upper_loss_pct: 0.0,
            last_raw_loss_pct: 0.0,
            last_residual_loss_pct: 0.0,
            last_rtt_ms: 0,
            last_jitter_ms: 0,
            obfs_padded_packets: 0,
            src_port_rotations: 0,
            path_switches: 0,
            selected_relay_url: None,
            selected_relay_score: None,
        }
    }

    /// 运行期热切换配置开关，立即作用于所有子算法引擎。
    pub fn reconfigure(&mut self, config: UuEngineConfig) {
        self.alr.reconfigure(
            config.effective_alr_fast_probe(),
            config.alr_probe_max_bitrate_kbps,
        );
        self.relative_judge.reconfigure(
            config.effective_relative_path_switch(),
            config.switch_cooldown_secs,
            config.score_hysteresis_margin,
        );
        self.traffic_monitor
            .reconfigure(config.effective_qos_shaping_detector());
        self.multi_src_port
            .reconfigure(config.effective_qos_multi_src_port());
        self.obfs_padder.reconfigure(
            config.effective_qos_first_packet_obfs(),
            config.obfs_pad_min_bytes,
            config.obfs_pad_max_bytes,
        );
        self.relay_router = relay_scorer::MultiRelayScoreRouter::new(
            config.effective_multi_relay_score_router(),
            config.score_hysteresis_margin,
        );
        self.inflight_gate
            .reconfigure(config.effective_media_enterprise_guard());
        self.drop_window.reconfigure(
            config.effective_drop_window_avoidance(),
            config.effective_mtu_bytes(),
        );
        self.ecmp_selector
            .reconfigure(config.effective_ecmp_multipath_select());
        self.config = config;
    }

    pub const fn config(&self) -> &UuEngineConfig {
        &self.config
    }

    /// 更新当前链路上的活跃 FEC 档位与累计纠错包数（自动按 95% 置信上界平滑评估冗余与残余丢包）。
    pub fn update_fec_state(
        &mut self,
        path: TransportPathKind,
        loss_pct: f32,
        is_keyframe: bool,
        newly_recovered: u64,
    ) -> (FecTierKind, usize) {
        let (tier, parity, upper_pct) = fec::select_confidence_fec_policy(
            self.config.effective_adaptive_rs_fec(),
            path,
            0,
            0,
            loss_pct,
            8,
            0.001,
            is_keyframe,
        );
        self.current_fec_tier = tier;
        self.current_fec_parity = parity;
        self.fec_confidence_upper_loss_pct = upper_pct;
        self.last_raw_loss_pct = loss_pct.clamp(0.0, 100.0);
        self.last_residual_loss_pct =
            fec::estimate_residual_loss_pct(self.last_raw_loss_pct, tier, 8, parity);
        self.fec_recovered_packets = self.fec_recovered_packets.saturating_add(newly_recovered);
        (tier, parity)
    }

    /// 写入实时 RTT 与抖动样本以刷新链路综合体验评分。
    pub fn observe_link_latency(&mut self, rtt_ms: u32, jitter_ms: u32, raw_loss_pct: f32) {
        self.last_rtt_ms = rtt_ms;
        self.last_jitter_ms = jitter_ms;
        self.last_raw_loss_pct = raw_loss_pct.clamp(0.0, 100.0);
        self.last_residual_loss_pct = fec::estimate_residual_loss_pct(
            self.last_raw_loss_pct,
            self.current_fec_tier,
            8,
            self.current_fec_parity,
        );
    }

    /// 记录 L1 端口探测器的活跃端口与是否已发生一次性热替换。
    pub fn record_qos_port_state(&mut self, port: u16, swapped_once: bool) {
        self.active_qos_port = Some(port);
        self.port_swapped_once = swapped_once;
    }

    /// 记录一次 RS-FEC/XOR/IDR 编码块数。
    pub fn record_fec_encoded_block(&mut self) {
        self.fec_encoded_blocks = self.fec_encoded_blocks.saturating_add(1);
    }

    /// 记录一次首包混淆填充报文数。
    pub fn record_obfs_padded_packet(&mut self) {
        self.obfs_padded_packets = self.obfs_padded_packets.saturating_add(1);
    }

    /// 记录一次 L2 多源端口轮换。
    pub fn record_src_port_rotation(&mut self) {
        self.src_port_rotations = self.src_port_rotations.saturating_add(1);
    }

    /// 记录一次相对判据触发的链路切换。
    pub fn record_path_switch(&mut self) {
        self.path_switches = self.path_switches.saturating_add(1);
    }

    /// 记录多中继 1000 分评分路由选出的最优中继节点与分数。
    pub fn record_selected_relay(&mut self, url: String, score: u16) {
        self.selected_relay_url = Some(url);
        self.selected_relay_score = Some(score);
    }

    /// 生成面向 HUD 与网络诊断面板的实时遥测快照。
    pub fn telemetry_snapshot(&self) -> UuEngineTelemetry {
        let link_mode = self.config.effective_link_mode();
        let fake_tcp_active = self.config.is_faketcp_active();
        let conflicts = if fake_tcp_active {
            self.config.conflict_report().suppressed.len().min(255) as u8
        } else {
            0
        };
        let (ecmp_active_paths, ecmp_avoided_paths) = self.ecmp_selector.role_counts();
        let ecmp_paths = self.ecmp_selector.snapshot();
        let (dw_lo, dw_hi) = self.drop_window.detected_window().unwrap_or((0, 0));
        let (experience_score, _) = compute_link_experience_score(
            self.last_residual_loss_pct,
            self.last_rtt_ms,
            self.last_jitter_ms,
        );
        UuEngineTelemetry {
            enabled: self.config.is_uu_link_active(),
            link_mode,
            active_count: self.config.active_algorithm_count(),
            alr_frozen: self.alr.is_frozen(),
            alr_fast_probing: self.alr.is_fast_probing(),
            shaping_verdict: self.traffic_monitor.last_verdict(),
            active_qos_port: self.active_qos_port,
            port_swapped_once: self.port_swapped_once,
            fec_tier: if self.config.effective_adaptive_rs_fec() {
                self.current_fec_tier
            } else {
                FecTierKind::Disabled
            },
            fec_recovered_packets: self.fec_recovered_packets,
            fec_encoded_blocks: self.fec_encoded_blocks,
            obfs_padded_packets: self.obfs_padded_packets,
            src_port_rotations: self.src_port_rotations,
            path_switches: self.path_switches,
            selected_relay_url: self.selected_relay_url.clone(),
            selected_relay_score: self.selected_relay_score,
            media_dropped_inflight_frames: self.inflight_gate.dropped_frames(),
            fake_tcp_active,
            fake_tcp_sni: fake_tcp_active.then(|| {
                let s = self.config.fake_tcp.sni.trim();
                if s.is_empty() {
                    "www.microsoft.com".to_owned()
                } else {
                    s.to_owned()
                }
            }),
            fake_tcp_mtu: if fake_tcp_active {
                self.config.effective_mtu_bytes()
            } else {
                0
            },
            fake_tcp_suppressed_conflicts: conflicts,
            experience_score,
            raw_loss_pct_x10: (self.last_raw_loss_pct * 10.0).round().clamp(0.0, 1000.0) as u16,
            residual_loss_pct_x10: (self.last_residual_loss_pct * 10.0)
                .round()
                .clamp(0.0, 1000.0) as u16,
            fec_confidence_upper_loss_x10: (self.fec_confidence_upper_loss_pct * 10.0)
                .round()
                .clamp(0.0, 1000.0) as u16,
            drop_window_lo: dw_lo,
            drop_window_hi: dw_hi,
            drop_window_dodged_packets: self.drop_window.dodged_packets(),
            effective_pmtu_bytes: self.drop_window.effective_pmtu_bytes(),
            ecmp_active_paths,
            ecmp_avoided_paths,
            ecmp_paths,
        }
    }
}
