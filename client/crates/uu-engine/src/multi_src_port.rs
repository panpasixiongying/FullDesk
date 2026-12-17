//! `[U4]` UU L2 多源端口轮转发送调度器（对抗 ISP 五元组/单源端口令牌桶限速）。

/// 多源端口轮转池调度器。
#[derive(Clone, Debug)]
pub struct MultiSrcPortRotator {
    enabled: bool,
    pool_size: usize,
    seq: u64,
    symmetric_nat_detected: bool,
}

impl MultiSrcPortRotator {
    pub fn new(enabled: bool, pool_size: usize) -> Self {
        Self {
            enabled,
            pool_size: pool_size.clamp(1, 32),
            seq: 0,
            symmetric_nat_detected: false,
        }
    }

    /// 标记是否探测到严格对称 NAT：对称 NAT 下自动安全退回单源端口（0），避免映射失效。
    pub fn set_symmetric_nat(&mut self, detected: bool) {
        self.symmetric_nat_detected = detected;
    }

    pub fn reconfigure(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// 返回下一发包应选用的本地源端口池下标。
    pub fn next_slot_index(&mut self) -> usize {
        if !self.enabled || self.symmetric_nat_detected || self.pool_size <= 1 {
            return 0;
        }
        let idx = (self.seq as usize) % self.pool_size;
        self.seq = self.seq.wrapping_add(1);
        idx
    }
}
