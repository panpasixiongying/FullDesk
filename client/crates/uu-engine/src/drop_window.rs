//! `[N11]` UDP 包长黑洞自动扫描 + 动态 PMTU 钳制 + 密文内 Pad-Up 绕行器（纯 Rust 洁净室实现）。
//!
//! 原理说明：
//! - 部分运营商/中间盒的防反射放大过滤规则会静默丢弃特定长度区间（如 320~560 字节）的 UDP 报文；
//! - 本模块通过多长度探针（含 128B 基准金丝雀包防随机丢包误判）自动区分「中段包长黑洞」与「尾部超 PMTU 丢包」；
//! - 命中黑洞区间时，仅对落入区间内的报文添加 4 字节可逆封装头并向上填充至黑洞上沿之外（同时严守 PMTU 上限），
//!   未命中区间或关闭开关时 100% 零拷贝零字节开销直通。
//!
//! @author kongweiguang

use nndesk_domain::{DropWindowState, PacketSizeBucketProbe, PacketSizeProbeStatus};

/// 标准多长度 UDP 扫描桶（线缆 UDP 载荷字节数）。
pub const DEFAULT_PROBE_SIZES: [u16; 12] = [
    128, 256, 320, 384, 448, 512, 576, 768, 1_024, 1_200, 1_360, 1_420,
];

/// `[N11]` 密文内 Pad-Up 绕行封装头魔数（4 字节：`b"NW" + orig_len_u16_be`）。
pub const DROP_WINDOW_PAD_MAGIC: [u8; 2] = *b"NW";
pub const DROP_WINDOW_PAD_HEADER_LEN: usize = 4;

/// 单个包长探测桶的内部累积器。
#[derive(Clone, Debug)]
struct BucketAccumulator {
    size_bytes: u16,
    sent: u16,
    received: u16,
    rtt_sum_ms: u32,
}

impl BucketAccumulator {
    const fn new(size_bytes: u16) -> Self {
        Self {
            size_bytes,
            sent: 0,
            received: 0,
            rtt_sum_ms: 0,
        }
    }

    fn pass_ratio(&self) -> f32 {
        if self.sent == 0 {
            1.0
        } else {
            f32::from(self.received) / f32::from(self.sent)
        }
    }

    fn avg_rtt_ms(&self) -> Option<u16> {
        if self.received == 0 {
            None
        } else {
            Some((self.rtt_sum_ms / u32::from(self.received)).min(u32::from(u16::MAX)) as u16)
        }
    }
}

/// `[N11]` UDP 包长黑洞与动态 PMTU 校准器。
#[derive(Clone, Debug)]
pub struct DropWindowCalibrator {
    enabled: bool,
    ceiling_mtu: u16,
    buckets: Vec<BucketAccumulator>,
    detected_window: Option<(u16, u16)>,
    effective_pmtu_bytes: u16,
    dodged_packets: u64,
    probed: bool,
}

impl DropWindowCalibrator {
    pub fn new(enabled: bool, ceiling_mtu: u16) -> Self {
        let clamped_mtu = ceiling_mtu.clamp(576, 1_472);
        Self {
            enabled,
            ceiling_mtu: clamped_mtu,
            buckets: DEFAULT_PROBE_SIZES
                .iter()
                .copied()
                .map(BucketAccumulator::new)
                .collect(),
            detected_window: None,
            effective_pmtu_bytes: clamped_mtu,
            dodged_packets: 0,
            probed: false,
        }
    }

    pub fn reconfigure(&mut self, enabled: bool, ceiling_mtu: u16) {
        self.enabled = enabled;
        self.ceiling_mtu = ceiling_mtu.clamp(576, 1_472);
        self.effective_pmtu_bytes = self.effective_pmtu_bytes.min(self.ceiling_mtu);
    }

    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub const fn detected_window(&self) -> Option<(u16, u16)> {
        self.detected_window
    }

    pub const fn effective_pmtu_bytes(&self) -> u16 {
        self.effective_pmtu_bytes
    }

    pub const fn dodged_packets(&self) -> u64 {
        self.dodged_packets
    }

    /// 重置全部桶计数，准备新一轮包长体检。
    pub fn reset_probes(&mut self) {
        for b in &mut self.buckets {
            b.sent = 0;
            b.received = 0;
            b.rtt_sum_ms = 0;
        }
        self.detected_window = None;
        self.effective_pmtu_bytes = self.ceiling_mtu;
        self.probed = false;
    }

    /// 注入单次指定包长的探针结果（`rtt_ms = Some(v)` 表示回包成功，`None` 表示超时未达）。
    pub fn record_probe(&mut self, size_bytes: u16, rtt_ms: Option<u16>) {
        if let Some(bucket) = self.buckets.iter_mut().find(|b| b.size_bytes == size_bytes) {
            bucket.sent = bucket.sent.saturating_add(1);
            if let Some(rtt) = rtt_ms {
                bucket.received = bucket.received.saturating_add(1);
                bucket.rtt_sum_ms = bucket.rtt_sum_ms.saturating_add(u32::from(rtt));
            }
        } else {
            let mut acc = BucketAccumulator::new(size_bytes);
            acc.sent = 1;
            if let Some(rtt) = rtt_ms {
                acc.received = 1;
                acc.rtt_sum_ms = u32::from(rtt);
            }
            self.buckets.push(acc);
            self.buckets.sort_by_key(|b| b.size_bytes);
        }
        self.recompute();
    }

    /// 根据各包长桶与金丝雀基准包的通过率，区分「中段包长黑洞」与「尾部 PMTU 上限」。
    pub fn recompute(&mut self) {
        let probed_any = self.buckets.iter().any(|b| b.sent > 0);
        if !probed_any {
            self.probed = false;
            return;
        }
        self.probed = true;

        // 1. 校验最小基准金丝雀包（128B）是否畅通，防止全链路高丢包误判为包长黑洞。
        let canary_pass = self
            .buckets
            .iter()
            .find(|b| b.sent > 0)
            .map(BucketAccumulator::pass_ratio)
            .unwrap_or(0.0);
        if canary_pass < 0.70 {
            self.detected_window = None;
            return;
        }

        // 2. 从大到小寻找最大畅通包长作为真实 PMTU。
        let highest_pass_idx = self
            .buckets
            .iter()
            .enumerate()
            .rev()
            .find(|(_, b)| b.sent > 0 && b.pass_ratio() >= 0.60)
            .map(|(i, _)| i);

        if let Some(hi_idx) = highest_pass_idx {
            let highest_pass_size = self.buckets[hi_idx].size_bytes;
            let has_larger_failed = self.buckets[hi_idx + 1..]
                .iter()
                .any(|b| b.sent > 0 && b.pass_ratio() <= 0.25);
            self.effective_pmtu_bytes = if has_larger_failed {
                highest_pass_size.min(self.ceiling_mtu)
            } else {
                self.ceiling_mtu
            };

            // 3. 在有效 PMTU 以内扫描是否存在被拦截的中段连续区间（黑洞窗口）。
            let mut best_run: Option<(u16, u16, usize)> = None;
            let mut run_start: Option<u16> = None;
            let mut run_end: u16 = 0;
            let mut run_count: usize = 0;

            for b in &self.buckets[..=hi_idx] {
                if b.sent == 0 {
                    continue;
                }
                if b.pass_ratio() <= 0.25 {
                    if run_start.is_none() {
                        run_start = Some(b.size_bytes);
                        run_count = 0;
                    }
                    run_end = b.size_bytes;
                    run_count += 1;
                } else if let Some(s) = run_start.take() {
                    if best_run.is_none_or(|(_, _, prev_cnt)| run_count > prev_cnt) {
                        best_run = Some((s, run_end, run_count));
                    }
                    run_count = 0;
                }
            }
            if let Some(s) = run_start
                && best_run.is_none_or(|(_, _, prev_cnt)| run_count > prev_cnt)
            {
                best_run = Some((s, run_end, run_count));
            }
            self.detected_window = best_run.map(|(lo, hi, _)| (lo, hi));
        } else {
            self.detected_window = None;
        }
    }

    /// 计算给定原始长度的报文是否需要向上填充绕过黑洞；若无需绕行返回 `None`。
    pub fn target_wire_length_for(&self, payload_len: usize) -> Option<usize> {
        if !self.enabled {
            return None;
        }
        let (lo, hi) = self.detected_window?;
        let len_u16 = u16::try_from(payload_len).ok()?;
        if len_u16 < lo || len_u16 > hi {
            return None;
        }
        let safe_target = hi.saturating_add(16).max(lo.saturating_add(32));
        if safe_target > self.effective_pmtu_bytes {
            return None;
        }
        let min_with_header = payload_len.saturating_add(DROP_WINDOW_PAD_HEADER_LEN);
        let final_len = usize::from(safe_target).max(min_with_header);
        (final_len <= usize::from(self.effective_pmtu_bytes)).then_some(final_len)
    }

    /// 发送侧：若报文落入已识别的包长黑洞窗口，则在密文内添加可逆 4 字节头并向上填充绕行。
    ///
    /// 返回 `(最终线缆字节, 是否触发了黑洞绕行)`；未命中时零开销原样返回。
    pub fn pad_datagram_if_needed(&mut self, payload: &[u8]) -> (Vec<u8>, bool) {
        let Some(target_len) = self.target_wire_length_for(payload.len()) else {
            return (payload.to_vec(), false);
        };
        let Ok(orig_len) = u16::try_from(payload.len()) else {
            return (payload.to_vec(), false);
        };
        let mut out = Vec::with_capacity(target_len);
        out.extend_from_slice(&DROP_WINDOW_PAD_MAGIC);
        out.extend_from_slice(&orig_len.to_be_bytes());
        out.extend_from_slice(payload);
        let pad_len = target_len.saturating_sub(out.len());
        // 确定性混合填充字节，进入外层 AEAD 加密后呈现均匀随机分布。
        for i in 0..pad_len {
            let b = ((i as u8).wrapping_mul(73) ^ (orig_len as u8) ^ 0xA5).wrapping_add(19);
            out.push(b);
        }
        self.dodged_packets = self.dodged_packets.saturating_add(1);
        (out, true)
    }

    /// 接收侧：自动剥离 `[N11]` 绕行填充头并还原精确载荷；普通报文原样透传。
    pub fn unpad_datagram_if_needed(packet: &[u8]) -> Vec<u8> {
        if packet.len() < DROP_WINDOW_PAD_HEADER_LEN || packet[0..2] != DROP_WINDOW_PAD_MAGIC {
            return packet.to_vec();
        }
        let orig_len = u16::from_be_bytes([packet[2], packet[3]]) as usize;
        if packet.len() < DROP_WINDOW_PAD_HEADER_LEN + orig_len {
            return packet.to_vec();
        }
        packet[DROP_WINDOW_PAD_HEADER_LEN..DROP_WINDOW_PAD_HEADER_LEN + orig_len].to_vec()
    }

    /// 导出供 UI 渲染包长黑洞扫描条的不可变快照。
    pub fn snapshot(&self) -> DropWindowState {
        let buckets = self
            .buckets
            .iter()
            .filter(|b| b.sent > 0)
            .map(|b| {
                let status = if b.size_bytes > self.effective_pmtu_bytes && b.pass_ratio() <= 0.25 {
                    PacketSizeProbeStatus::OverMtu
                } else if b.pass_ratio() <= 0.25 {
                    PacketSizeProbeStatus::Dropped
                } else {
                    PacketSizeProbeStatus::Passed
                };
                PacketSizeBucketProbe {
                    size_bytes: b.size_bytes,
                    sent: b.sent,
                    received: b.received,
                    rtt_ms: b.avg_rtt_ms(),
                    status,
                }
            })
            .collect();
        DropWindowState {
            probed: self.probed,
            detected_window: self.detected_window,
            effective_pmtu_bytes: self.effective_pmtu_bytes,
            dodged_packets: self.dodged_packets,
            buckets,
        }
    }
}
