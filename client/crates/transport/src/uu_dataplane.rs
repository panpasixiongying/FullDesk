//! 可切换的 UU 传输层真实数据面管线（`LinkAlgorithmMode::Classic` vs `LinkAlgorithmMode::UuEnhanced`）。
//!
//! 核心承诺（绝不覆盖 nnDesk 原生链路算法）：
//! - 当用户选择 `LinkAlgorithmMode::Classic`（或关闭总开关）时，所有发送/接收/路径决策接口均为
//!   100% 零改动直通（Classic Passthrough），保持与原生 nnDesk 完全一致的线缆行为；
//! - 当用户选择 `LinkAlgorithmMode::UuEnhanced` 时，按子开关实时接入：
//!   - `[U2]` 相对延迟切线 + 5 分容差冷却防抖；
//!   - `[U4]` L2 多源端口轮转（含对称 NAT 自动安全退避）；
//!   - `[U5]` 旁路限速感知（区分拥塞与运营商整形）；
//!   - `[U6]` L3 首包随机长度填充混淆（向后兼容旧包透传）；
//!   - `[U8]` 四级自适应 RS-FEC（LAN 零冗余旁路，公网实时分片编码与丢包恢复）。

use std::{
    collections::{BTreeMap, VecDeque},
    time::Instant,
};

use nndesk_domain::{
    FecTierKind, LinkAlgorithmMode, TrafficShapingVerdict, TransportPathKind, UuEngineConfig,
    UuEngineTelemetry,
};
use nndesk_uu_engine::{
    UuSessionRuntime,
    fec::AdaptiveFecCodec,
    obfs_pad::FirstPacketObfsPadder,
    relative_judge::{PathQualityMetrics, SwitchVerdict},
    traffic_monitor::TrafficWindowSample,
};

/// UU 线缆 RS-FEC 分片头魔数与定长头大小（12 字节）。
pub const UU_FEC_MAGIC: [u8; 2] = *b"UF";
pub const UU_FEC_HEADER_LEN: usize = 12;
const MAX_TRACKED_FEC_BLOCKS: usize = 64;
const DEFAULT_FIRST_PACKETS_TO_OBFS: u32 = 4;

/// 链路数据面周期评估返回的可执行动作，由外层传输器按需触发。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UuLinkAction {
    /// 处于经典原生模式：不介入原版链路控制。
    ClassicPassthrough,
    /// 维持当前路径与端口。
    KeepCurrent,
    /// `[U2]` 相对判据确认候选路径显著更优，建议切换路径。
    SwitchToCandidatePath { reason: &'static str },
    /// `[U4]` 检测到运营商限速且非对称 NAT，建议轮转发送源端口槽位。
    RotateSourcePort { slot_index: usize },
    /// `[U5]` 检测到运营商限速，建议切往备用中继或触发 L1 换口。
    TriggerQosPortOrRelaySwap,
}

/// 单个正在组装恢复中的 FEC 块状态。
#[derive(Clone, Debug)]
struct PendingFecBlock {
    tier: FecTierKind,
    data_shards: usize,
    parity_shards: usize,
    shards: Vec<Option<Vec<u8>>>,
    delivered_data: Vec<bool>,
    orig_lens: Vec<Option<usize>>,
}

/// 独立的四级自适应 RS-FEC 线缆收发编解码器（支持不等长视频/数据包的真实恢复）。
#[derive(Clone, Debug)]
pub struct UuFecWireCodec {
    next_block_id: u32,
    rx_blocks: BTreeMap<u32, PendingFecBlock>,
    rx_order: VecDeque<u32>,
}

impl Default for UuFecWireCodec {
    fn default() -> Self {
        Self::new()
    }
}

impl UuFecWireCodec {
    pub fn new() -> Self {
        Self {
            next_block_id: 1,
            rx_blocks: BTreeMap::new(),
            rx_order: VecDeque::new(),
        }
    }

    /// 将一组数据报文按指定 `tier` 编码为带 12 字节头的线缆分片序列（先数据片、后校验片）。
    ///
    /// - 当 `tier` 为 `Disabled` / `BypassLan` / `Direct` 时直接原样返回，零额外字节开销；
    /// - 否则自动在每片头部前加 2 字节原始长度 + 零填充对齐分片长度，确保恢复后还原精确字节长度。
    pub fn encode_block(
        &mut self,
        tier: FecTierKind,
        parity_count: usize,
        payloads: &[Vec<u8>],
    ) -> Vec<Vec<u8>> {
        if payloads.is_empty()
            || matches!(
                tier,
                FecTierKind::Disabled | FecTierKind::BypassLan | FecTierKind::Direct
            )
        {
            return payloads.to_vec();
        }
        let k = payloads.len();
        if k > 200 || parity_count == 0 || k + parity_count > 250 {
            return payloads.to_vec();
        }
        // 每个数据片编码为 `[orig_len_u16_be][payload][zero_pad...]`，保证 RS/XOR 恢复时也恢复精确长度。
        let max_inner = payloads
            .iter()
            .map(|p| p.len().min(u16::MAX as usize))
            .max()
            .unwrap_or(0);
        if max_inner == 0 {
            return payloads.to_vec();
        }
        let shard_len = 2 + max_inner;
        let mut padded_data = Vec::with_capacity(k);
        for p in payloads {
            let clamped = p.len().min(u16::MAX as usize);
            let mut buf = vec![0u8; shard_len];
            buf[0..2].copy_from_slice(&(clamped as u16).to_be_bytes());
            buf[2..2 + clamped].copy_from_slice(&p[..clamped]);
            padded_data.push(buf);
        }

        let parities = match AdaptiveFecCodec::encode(tier, &padded_data, parity_count) {
            Ok(p) if !p.is_empty() => p,
            _ => return payloads.to_vec(),
        };
        let actual_m = parities.len();
        // 头部 k/m/idx 均为 u8，实际分片总数必须落在 1..=255 之内，
        // 否则不同 tier 的实际校验片数（如 DupKeyframe 的 k 片）会造成 idx 截断。
        if k + actual_m > 255 {
            return payloads.to_vec();
        }
        let block_id = self.next_block_id;
        self.next_block_id = self.next_block_id.wrapping_add(1).max(1);

        let mut wire_packets = Vec::with_capacity(k + actual_m);
        for (idx, shard) in padded_data.into_iter().chain(parities).enumerate() {
            let orig_len = if idx < k {
                payloads[idx].len().min(u16::MAX as usize) as u16
            } else {
                0
            };
            let mut pkt = Vec::with_capacity(UU_FEC_HEADER_LEN + shard.len());
            pkt.extend_from_slice(&UU_FEC_MAGIC);
            pkt.push(tier_to_u8(tier));
            pkt.push(k as u8);
            pkt.push(actual_m as u8);
            pkt.push(idx as u8);
            pkt.extend_from_slice(&orig_len.to_be_bytes());
            pkt.extend_from_slice(&block_id.to_be_bytes());
            pkt.extend_from_slice(&shard);
            wire_packets.push(pkt);
        }
        wire_packets
    }

    /// 喂入单个接收到的线缆分片，返回立即可交付的原始数据报文列表及本次 FEC 新恢复的数据包数。
    ///
    /// 非 `UF` 魔数的普通 nnDesk 报文直接原样透传（100% 兼容经典原生模式）。
    pub fn decode_packet(&mut self, packet: &[u8]) -> (Vec<Vec<u8>>, u64) {
        if packet.len() <= UU_FEC_HEADER_LEN || packet[0..2] != UU_FEC_MAGIC {
            return (vec![packet.to_vec()], 0);
        }
        let Some(tier) = u8_to_tier(packet[2]) else {
            return (vec![packet.to_vec()], 0);
        };
        let k = packet[3] as usize;
        let m = packet[4] as usize;
        let idx = packet[5] as usize;
        let header_orig_len = u16::from_be_bytes([packet[6], packet[7]]) as usize;
        let block_id = u32::from_be_bytes([packet[8], packet[9], packet[10], packet[11]]);
        let shard_body = &packet[UU_FEC_HEADER_LEN..];
        if k == 0 || m == 0 || idx >= k + m || shard_body.len() < 2 {
            return (Vec::new(), 0);
        }

        if !self.rx_blocks.contains_key(&block_id) {
            if self.rx_order.len() >= MAX_TRACKED_FEC_BLOCKS
                && let Some(evicted) = self.rx_order.pop_front()
            {
                self.rx_blocks.remove(&evicted);
            }
            self.rx_order.push_back(block_id);
            self.rx_blocks.insert(
                block_id,
                PendingFecBlock {
                    tier,
                    data_shards: k,
                    parity_shards: m,
                    shards: vec![None; k + m],
                    delivered_data: vec![false; k],
                    orig_lens: vec![None; k],
                },
            );
        }

        let Some(block) = self.rx_blocks.get_mut(&block_id) else {
            return (Vec::new(), 0);
        };
        if block.data_shards != k || block.parity_shards != m || idx >= block.shards.len() {
            return (Vec::new(), 0);
        }

        let mut out = Vec::new();
        let mut recovered_count = 0u64;

        if block.shards[idx].is_none() {
            block.shards[idx] = Some(shard_body.to_vec());
            if idx < k {
                let payload_len = header_orig_len.min(shard_body.len().saturating_sub(2));
                block.orig_lens[idx] = Some(payload_len);
                if !block.delivered_data[idx] {
                    block.delivered_data[idx] = true;
                    out.push(shard_body[2..2 + payload_len].to_vec());
                }
            }
        }

        let has_missing_data = (0..k).any(|i| !block.delivered_data[i]);
        let available = block.shards.iter().filter(|s| s.is_some()).count();
        if has_missing_data
            && available >= k
            && let Ok(rec) = AdaptiveFecCodec::decode(block.tier, k, &mut block.shards)
            && rec > 0
        {
            recovered_count = rec as u64;
            for i in 0..k {
                if !block.delivered_data[i]
                    && let Some(ref shard) = block.shards[i]
                    && shard.len() >= 2
                {
                    let len = u16::from_be_bytes([shard[0], shard[1]]) as usize;
                    let clamped = len.min(shard.len().saturating_sub(2));
                    block.delivered_data[i] = true;
                    out.push(shard[2..2 + clamped].to_vec());
                }
            }
        }

        if block.delivered_data.iter().all(|&d| d) {
            self.rx_blocks.remove(&block_id);
        }
        (out, recovered_count)
    }
}

fn tier_to_u8(tier: FecTierKind) -> u8 {
    match tier {
        FecTierKind::Disabled => 0,
        FecTierKind::BypassLan => 1,
        FecTierKind::Direct => 2,
        FecTierKind::DupKeyframe => 3,
        FecTierKind::Xor => 4,
        FecTierKind::RsGf256 => 5,
    }
}

fn u8_to_tier(v: u8) -> Option<FecTierKind> {
    match v {
        3 => Some(FecTierKind::DupKeyframe),
        4 => Some(FecTierKind::Xor),
        5 => Some(FecTierKind::RsGf256),
        _ => None,
    }
}

/// 挂接在单会话传输通道上的可切换 UU 增强数据面控制器。
///
/// 当 `LinkAlgorithmMode::Classic` 生效时所有读写完全透传，不改写 nnDesk 原生行为。
#[derive(Clone, Debug)]
pub struct UuLinkDataPlane {
    runtime: UuSessionRuntime,
    fec_wire: UuFecWireCodec,
    sent_datagram_count: u32,
    symmetric_nat: bool,
}

impl UuLinkDataPlane {
    pub fn new(config: UuEngineConfig) -> Self {
        Self {
            runtime: UuSessionRuntime::new(config),
            fec_wire: UuFecWireCodec::new(),
            sent_datagram_count: 0,
            symmetric_nat: false,
        }
    }

    /// 运行期热切换配置或链路算法模式（`Classic` ↔ `UuEnhanced`），立即生效。
    pub fn reconfigure(&mut self, config: UuEngineConfig) {
        self.runtime.reconfigure(config);
    }

    pub fn config(&self) -> &UuEngineConfig {
        self.runtime.config()
    }

    pub fn effective_mode(&self) -> LinkAlgorithmMode {
        self.runtime.config().effective_link_mode()
    }

    pub fn set_symmetric_nat(&mut self, detected: bool) {
        self.symmetric_nat = detected;
        self.runtime.multi_src_port.set_symmetric_nat(detected);
    }

    /// `[N6]` + `[N11]` 发送侧混淆与包长黑洞绕行：
    /// - 处于首 `N` 包且开启 `[N6]` 时加首包随机长度填充；
    /// - 开启 `[N11]` 且命中已识别包长黑洞区间时在密文内向上 Pad-Up 绕开黑洞；
    /// - 经典原生模式下 100% 零开销直通。
    pub fn wrap_outbound_datagram(&mut self, payload: &[u8]) -> Vec<u8> {
        self.sent_datagram_count = self.sent_datagram_count.saturating_add(1);
        let mut buf = if self.runtime.config().effective_qos_first_packet_obfs()
            && self.sent_datagram_count <= DEFAULT_FIRST_PACKETS_TO_OBFS
        {
            let wrapped = self.runtime.obfs_padder.wrap_first_packet(payload);
            if wrapped.len() > payload.len() {
                self.runtime.record_obfs_padded_packet();
            }
            wrapped
        } else {
            payload.to_vec()
        };
        if self.runtime.config().effective_drop_window_avoidance() {
            let (padded, dodged) = self.runtime.drop_window.pad_datagram_if_needed(&buf);
            if dodged {
                buf = padded;
            }
        }
        buf
    }

    /// `[N6]` + `[N11]` 接收侧解封装：自动剥离黑洞 Pad-Up 封装与首包混淆头，普通旧包/经典包零改动透传。
    pub fn unwrap_inbound_datagram<'a>(&self, frame: &'a [u8]) -> &'a [u8] {
        // 先剥离 [N11] 4 字节 NW 绕行头（若存在），再剥离 [N6] UP 首包填充头
        let after_nw = if frame.len() >= nndesk_uu_engine::drop_window::DROP_WINDOW_PAD_HEADER_LEN
            && frame[0..2] == nndesk_uu_engine::drop_window::DROP_WINDOW_PAD_MAGIC
        {
            let orig_len = u16::from_be_bytes([frame[2], frame[3]]) as usize;
            let start = nndesk_uu_engine::drop_window::DROP_WINDOW_PAD_HEADER_LEN;
            if frame.len() >= start + orig_len {
                &frame[start..start + orig_len]
            } else {
                frame
            }
        } else {
            frame
        };
        FirstPacketObfsPadder::unwrap_first_packet(after_nw)
    }

    /// 注入实时 RTT / 抖动 / 物理丢包率，驱动 NN 引擎链路战绩评分与残余丢包估算。
    pub fn observe_link_latency(&mut self, rtt_ms: u32, jitter_ms: u32, raw_loss_pct: f32) {
        self.runtime
            .observe_link_latency(rtt_ms, jitter_ms, raw_loss_pct);
    }

    /// `[U8]` 发送侧四级自适应 RS-FEC 编码：经典模式或 LAN 路径自动直通，公网弱网生成冗余校验片。
    pub fn encode_media_group(
        &mut self,
        path: TransportPathKind,
        loss_pct: f32,
        is_keyframe: bool,
        payloads: &[Vec<u8>],
    ) -> Vec<Vec<u8>> {
        if self.effective_mode() == LinkAlgorithmMode::Classic {
            return payloads.to_vec();
        }
        let (tier, parity) = self
            .runtime
            .update_fec_state(path, loss_pct, is_keyframe, 0);
        if parity == 0
            || matches!(
                tier,
                FecTierKind::Disabled | FecTierKind::BypassLan | FecTierKind::Direct
            )
        {
            return payloads.to_vec();
        }
        let out = self.fec_wire.encode_block(tier, parity, payloads);
        if out.len() > payloads.len() {
            self.runtime.record_fec_encoded_block();
        }
        out
    }

    /// `[U8]` 接收侧分片解码与丢包恢复：经典包直通，弱网丢包时现场恢复缺失数据片并更新遥测。
    pub fn decode_media_packet(
        &mut self,
        path: TransportPathKind,
        loss_pct: f32,
        packet: &[u8],
    ) -> Vec<Vec<u8>> {
        let (delivered, recovered) = self.fec_wire.decode_packet(packet);
        if recovered > 0 {
            let _ = self
                .runtime
                .update_fec_state(path, loss_pct, false, recovered);
        }
        delivered
    }

    /// `[U2]` + `[U4]` + `[U5]` 周期链路质量评估：仅在 `UuEnhanced` 模式下产出切线/换源口/抗限速动作。
    pub fn evaluate_link_step(
        &mut self,
        now: Instant,
        primary: PathQualityMetrics,
        candidate: Option<PathQualityMetrics>,
        target_bitrate_kbps: u32,
        actual_bitrate_kbps: u32,
        burst_loss_count: u32,
    ) -> UuLinkAction {
        self.evaluate_link_step_for_path(
            TransportPathKind::Relay,
            now,
            primary,
            candidate,
            target_bitrate_kbps,
            actual_bitrate_kbps,
            burst_loss_count,
        )
    }

    /// 携带真实链路类型（`DirectLan` / `DirectWan` / `Relay`）的周期链路评估：
    /// 局域网直连（`DirectLan`）不存在运营商限速整形，自动跳过 `[U5]` 限速归因避免静屏低码率误判触发换口/切线。
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_link_step_for_path(
        &mut self,
        path_kind: TransportPathKind,
        now: Instant,
        primary: PathQualityMetrics,
        candidate: Option<PathQualityMetrics>,
        target_bitrate_kbps: u32,
        actual_bitrate_kbps: u32,
        burst_loss_count: u32,
    ) -> UuLinkAction {
        if self.effective_mode() == LinkAlgorithmMode::Classic {
            return UuLinkAction::ClassicPassthrough;
        }

        // 1) `[U5]` 旁路限速感知（仅公网/中继生效；DirectLan 跳过避免低运动量桌面误报 ISP 限速）
        if path_kind != TransportPathKind::DirectLan {
            let sample = TrafficWindowSample {
                target_bitrate_kbps,
                actual_bitrate_kbps,
                rtt_min_ms: (primary.rtt_ms - primary.jitter_ms).max(1.0),
                rtt_max_ms: primary.rtt_ms + primary.jitter_ms,
                rtt_mean_ms: primary.rtt_ms,
                loss_pct: primary.loss_pct,
            };
            let verdict = self.runtime.traffic_monitor.observe(true, sample, 1_000);
            if verdict == TrafficShapingVerdict::IspTrafficShaping {
                if self.runtime.config().effective_qos_multi_src_port() && !self.symmetric_nat {
                    let slot = self.runtime.multi_src_port.next_slot_index();
                    self.runtime.record_src_port_rotation();
                    return UuLinkAction::RotateSourcePort { slot_index: slot };
                }
                return UuLinkAction::TriggerQosPortOrRelaySwap;
            }
        }

        // 2) `[U2]` 相对延迟判据 + 5 分容差 + 冷却防抖
        if let Some(cand) = candidate
            && self
                .runtime
                .relative_judge
                .evaluate_switch(now, primary, cand, burst_loss_count)
                == SwitchVerdict::SwitchToCandidate
        {
            self.runtime.record_path_switch();
            return UuLinkAction::SwitchToCandidatePath {
                reason: "uu_relative_judge_candidate_better",
            };
        }

        UuLinkAction::KeepCurrent
    }

    /// 记录由 `uu_relay_probe` 选出的最优中继与 QoS 端口。
    pub fn record_probe_selection(
        &mut self,
        relay_url: Option<String>,
        relay_score: Option<u16>,
        active_qos_port: Option<u16>,
        port_swapped_once: bool,
    ) {
        if let (Some(url), Some(score)) = (relay_url, relay_score) {
            self.runtime.record_selected_relay(url, score);
        }
        if let Some(port) = active_qos_port {
            self.runtime.record_qos_port_state(port, port_swapped_once);
        }
    }

    pub fn telemetry_snapshot(&self) -> UuEngineTelemetry {
        self.runtime.telemetry_snapshot()
    }

    /// 向共享数据面运行时注入下行观测样本，保证 HUD/遥测与真实数据面使用同一份状态。
    pub fn observe_downlink_traffic(&mut self, sample: TrafficWindowSample, window_ms: u64) {
        self.runtime
            .traffic_monitor
            .observe(false, sample, window_ms);
    }
}
