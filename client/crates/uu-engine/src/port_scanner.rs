//! `[U3]` UU L1 运营商 UDP QoS 端口摊薄探测器与“每连接一次性热替换”状态机。
//!
//! 严格还原 `QOS_COUNTERMEASURES.md` 四项核心工程设计：
//! 1. **恒速节流公式**：`interval_ms = max(50, floor(3.75 * candidate_count))`，限制发包速率防触发 ISP 令牌桶；
//! 2. **12 字节零内存探测包**：报文内嵌发送时刻（毫秒），回包原样带回，无需维护本地 in-flight 表；
//! 3. **时钟回拨保护 + 存活标记 + 三态统计**：`rtt < 0` 直接丢弃；每个 `(target, port)` 槽维护 `alive` 标记与 `min/max/mean`；
//! 4. **一次性择优钉死（`SWAP_ONCE_PER_CONN`）**：每条连接生命周期内仅允许热替换一次最优端口，避免反复换五元组引起抖动。

use std::collections::BTreeMap;

/// 探测包类型标识（12 字节格式第 4 字节）。
pub const PROBE_PACKET_TYPE: u8 = 0x03;

/// 12 字节标准探测包长度。
pub const PROBE_PACKET_LEN: usize = 12;

/// 恒速探测最小间隔（毫秒）。
pub const MIN_PROBE_INTERVAL_MS: u64 = 50;

/// 编码 12 字节无状态探测包：`[0..4]=sent_ms(u32 LE), [4]=type(3), [5]=flags, [6..8]=seq(u16 LE), [8..12]=channel_id(u32 LE)`。
pub fn encode_probe_packet(sent_ms: u32, seq: u16, channel_id: u32) -> [u8; PROBE_PACKET_LEN] {
    let mut buf = [0u8; PROBE_PACKET_LEN];
    buf[0..4].copy_from_slice(&sent_ms.to_le_bytes());
    buf[4] = PROBE_PACKET_TYPE;
    buf[5] = 0;
    buf[6..8].copy_from_slice(&seq.to_le_bytes());
    buf[8..12].copy_from_slice(&channel_id.to_le_bytes());
    buf
}

/// 解码 12 字节探测应答包；校验长度与类型字段，返回 `(sent_ms, seq, channel_id)`。
pub fn decode_probe_packet(buf: &[u8]) -> Option<(u32, u16, u32)> {
    if buf.len() != PROBE_PACKET_LEN || buf[4] != PROBE_PACKET_TYPE {
        return None;
    }
    let sent_ms = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let seq = u16::from_le_bytes([buf[6], buf[7]]);
    let channel_id = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
    Some((sent_ms, seq, channel_id))
}

/// UU 恒速探测间隔公式：`interval_ms = max(50, floor(3.75 * candidate_count))`。
pub fn compute_probe_interval_ms(candidate_count: usize) -> u64 {
    let scaled = ((candidate_count as u64).saturating_mul(15)) / 4; // 3.75 * n
    scaled.max(MIN_PROBE_INTERVAL_MS)
}

/// 单个候选端口的实时探测统计槽。
#[derive(Clone, Debug, PartialEq)]
pub struct PortProbeSlot {
    pub port: u16,
    pub alive: bool,
    pub samples: u32,
    pub rtt_min_ms: f32,
    pub rtt_max_ms: f32,
    pub rtt_sum_ms: f64,
}

impl PortProbeSlot {
    pub const fn new(port: u16) -> Self {
        Self {
            port,
            alive: false,
            samples: 0,
            rtt_min_ms: f32::MAX,
            rtt_max_ms: 0.0,
            rtt_sum_ms: 0.0,
        }
    }

    /// 记录一次回包样本；若 `now_ms < sent_ms`（时钟回拨/休眠唤醒）直接丢弃不污染统计。
    pub fn record_reply(&mut self, sent_ms: u32, now_ms: u32) -> Option<f32> {
        if now_ms < sent_ms {
            return None;
        }
        let rtt = (now_ms - sent_ms) as f32;
        self.alive = true;
        self.samples = self.samples.saturating_add(1);
        if rtt < self.rtt_min_ms {
            self.rtt_min_ms = rtt;
        }
        if rtt > self.rtt_max_ms {
            self.rtt_max_ms = rtt;
        }
        self.rtt_sum_ms += f64::from(rtt);
        Some(rtt)
    }

    /// 返回当前窗口平均 RTT（无样本返回 `None`）。
    pub fn rtt_mean_ms(&self) -> Option<f32> {
        if self.samples == 0 {
            None
        } else {
            Some((self.rtt_sum_ms / f64::from(self.samples)) as f32)
        }
    }

    /// 检测是否存在典型令牌桶整形抖动（`max` 显著高于 `min`）。
    pub fn has_shaping_jitter(&self) -> bool {
        self.alive && self.samples >= 3 && (self.rtt_max_ms - self.rtt_min_ms) >= 45.0
    }
}

/// L1 多端口探测与一次性热替换状态机。
#[derive(Clone, Debug)]
pub struct UdpPortScanner {
    enabled: bool,
    swapped_once: bool,
    active_port: u16,
    slots: BTreeMap<u16, PortProbeSlot>,
    next_seq: u16,
}

impl UdpPortScanner {
    pub fn new(enabled: bool, initial_port: u16, candidate_ports: &[u16]) -> Self {
        let mut slots = BTreeMap::new();
        slots.insert(initial_port, PortProbeSlot::new(initial_port));
        for &port in candidate_ports {
            slots
                .entry(port)
                .or_insert_with(|| PortProbeSlot::new(port));
        }
        Self {
            enabled,
            swapped_once: false,
            active_port: initial_port,
            slots,
            next_seq: 1,
        }
    }

    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub const fn swapped_once(&self) -> bool {
        self.swapped_once
    }

    pub const fn active_port(&self) -> u16 {
        self.active_port
    }

    /// 计算当前候选集合下的恒速发包间隔（毫秒）。
    pub fn probe_interval_ms(&self) -> u64 {
        compute_probe_interval_ms(self.slots.len())
    }

    /// 为指定候选端口生成下一枚探测包。
    pub fn build_probe_for_port(&mut self, port: u16, now_ms: u32) -> [u8; PROBE_PACKET_LEN] {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        encode_probe_packet(now_ms, seq, u32::from(port))
    }

    /// 处理收到的探测回包，按报文内嵌时间戳更新对应端口槽。
    pub fn on_probe_reply(&mut self, port: u16, buf: &[u8], now_ms: u32) -> Option<f32> {
        if !self.enabled {
            return None;
        }
        let (sent_ms, _seq, _channel_id) = decode_probe_packet(buf)?;
        self.slots
            .get_mut(&port)
            .and_then(|slot| slot.record_reply(sent_ms, now_ms))
    }

    /// 读取全部候选端口统计快照（供诊断面板展示）。
    pub fn slot_snapshot(&self) -> Vec<PortProbeSlot> {
        self.slots.values().cloned().collect()
    }

    /// 尝试执行**每连接仅一次**的最优端口热替换：
    /// - 若开关关闭或已经替换过，返回 `None`；
    /// - 仅在存在 `alive && samples >= min_samples` 且综合时延显著优于当前端口（至少快 `min_gain_ms`）时才替换并钉死。
    pub fn try_commit_once_swap(&mut self, min_samples: u32, min_gain_ms: f32) -> Option<u16> {
        if !self.enabled || self.swapped_once {
            return None;
        }

        let current_mean = self
            .slots
            .get(&self.active_port)
            .filter(|s| s.alive && s.samples >= min_samples)
            .and_then(PortProbeSlot::rtt_mean_ms);

        let best = self
            .slots
            .values()
            .filter(|s| s.alive && s.samples >= min_samples)
            .filter_map(|s| {
                let mean = s.rtt_mean_ms()?;
                // 令牌桶高抖动端口施加额外惩罚，避免挑中不稳定端口。
                let penalty = if s.has_shaping_jitter() { 25.0 } else { 0.0 };
                Some((s.port, mean + penalty, mean))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))?;

        if best.0 == self.active_port {
            return None;
        }

        let should_swap = match current_mean {
            Some(cur) => cur - best.2 >= min_gain_ms,
            // 当前默认端口已无响应，而候选端口存活，立即切过去救活链路。
            None => true,
        };

        if should_swap {
            self.active_port = best.0;
            self.swapped_once = true;
            Some(best.0)
        } else {
            None
        }
    }
}
