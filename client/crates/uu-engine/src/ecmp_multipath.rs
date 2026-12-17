//! `[N12]` ECMP 多源端口并行探测与上下行独立择优调度器（纯 Rust 洁净室实现）。
//!
//! 原理说明：
//! - 运营商骨干网路由器按 5 元组哈希（含本地源端口）把流量分摊到多条 ECMP 并行物理链路上，
//!   同一时间不同本地源端口的丢包率与延迟可能相差数倍；
//! - 本调度器维护最多 4 个并行源端口槽位，实时统计各路径滑动丢包率与平滑 RTT，
//!   自动将最优路径标为 `Primary`（★主用）、近优路径标为 `Active`（★并发），
//!   高丢包或明显劣化路径标为 `Avoided`（已避开，仅保留低频心跳以感知恢复）。
//!
//! @author kongweiguang

use nndesk_domain::{EcmpPathRole, EcmpPathStatus};

/// 默认并行的 ECMP 源端口槽位数量。
pub const DEFAULT_ECMP_SLOT_COUNT: usize = 4;

#[derive(Clone, Debug)]
struct EcmpSlotState {
    slot_id: u8,
    local_port: u16,
    ewma_rtt_ms: f32,
    ewma_loss_pct: f32,
    sent_packets: u64,
    acked_packets: u64,
    role: EcmpPathRole,
    has_sample: bool,
}

impl EcmpSlotState {
    const fn new(slot_id: u8) -> Self {
        Self {
            slot_id,
            local_port: 0,
            ewma_rtt_ms: 0.0,
            ewma_loss_pct: 0.0,
            sent_packets: 0,
            acked_packets: 0,
            role: EcmpPathRole::Standby,
            has_sample: false,
        }
    }

    fn penalty_score(&self) -> f32 {
        // 残余丢包优先级显著高于绝对延迟：每 1% 丢包约等价 +18ms 体验惩罚。
        self.ewma_loss_pct * 18.0 + self.ewma_rtt_ms * 0.45
    }
}

/// `[N12]` ECMP 多源端口并行择优调度器。
#[derive(Clone, Debug)]
pub struct EcmpMultipathSelector {
    enabled: bool,
    slots: Vec<EcmpSlotState>,
    rr_cursor: usize,
}

impl EcmpMultipathSelector {
    pub fn new(enabled: bool, slot_count: usize) -> Self {
        let count = slot_count.clamp(1, 8);
        let slots = (0..count)
            .map(|i| EcmpSlotState::new((i + 1) as u8))
            .collect();
        Self {
            enabled,
            slots,
            rr_cursor: 0,
        }
    }

    pub fn reconfigure(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// 写入单条槽位的实时实测窗口样本（例如一次多端口探针或运行期心跳反馈），并自动重新分配角色。
    pub fn record_slot_metrics(
        &mut self,
        slot_index: usize,
        local_port: u16,
        rtt_ms: f32,
        loss_pct: f32,
        sent_delta: u64,
        acked_delta: u64,
    ) {
        let Some(slot) = self.slots.get_mut(slot_index) else {
            return;
        };
        slot.local_port = local_port;
        slot.sent_packets = slot.sent_packets.saturating_add(sent_delta);
        slot.acked_packets = slot.acked_packets.saturating_add(acked_delta);
        let clamped_rtt = rtt_ms.clamp(0.0, 5_000.0);
        let clamped_loss = loss_pct.clamp(0.0, 100.0);
        if !slot.has_sample {
            slot.ewma_rtt_ms = clamped_rtt;
            slot.ewma_loss_pct = clamped_loss;
            slot.has_sample = true;
        } else {
            slot.ewma_rtt_ms = slot.ewma_rtt_ms * 0.65 + clamped_rtt * 0.35;
            slot.ewma_loss_pct = slot.ewma_loss_pct * 0.65 + clamped_loss * 0.35;
        }
        self.rebalance_roles();
    }

    /// 按各槽位实时丢包率与延迟自动划分 `Primary` / `Active` / `Standby` / `Avoided`。
    pub fn rebalance_roles(&mut self) {
        let best_idx = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.has_sample)
            .min_by(|(_, a), (_, b)| {
                a.penalty_score()
                    .partial_cmp(&b.penalty_score())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i);

        let Some(best_idx) = best_idx else {
            return;
        };
        let best_loss = self.slots[best_idx].ewma_loss_pct;
        let best_rtt = self.slots[best_idx].ewma_rtt_ms;

        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if !slot.has_sample {
                slot.role = EcmpPathRole::Standby;
                continue;
            }
            if idx == best_idx {
                slot.role = EcmpPathRole::Primary;
                continue;
            }
            let loss_diff = (slot.ewma_loss_pct - best_loss).max(0.0);
            let rtt_diff = (slot.ewma_rtt_ms - best_rtt).max(0.0);
            if slot.ewma_loss_pct >= 8.0
                || (loss_diff >= 4.0 && slot.ewma_loss_pct >= best_loss * 2.2)
                || rtt_diff >= 65.0
            {
                slot.role = EcmpPathRole::Avoided;
            } else if loss_diff <= 2.5 && rtt_diff <= 22.0 {
                slot.role = EcmpPathRole::Active;
            } else {
                slot.role = EcmpPathRole::Standby;
            }
        }
    }

    /// 为下一个待发数据包挑选活跃发送槽位（严格避开 `Avoided` 烂路由）。
    pub fn select_next_tx_slot(&mut self) -> Option<usize> {
        if !self.enabled {
            return Some(0);
        }
        let eligible: Vec<usize> = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| matches!(s.role, EcmpPathRole::Primary | EcmpPathRole::Active))
            .map(|(i, _)| i)
            .collect();
        if eligible.is_empty() {
            return Some(0);
        }
        let picked = eligible[self.rr_cursor % eligible.len()];
        self.rr_cursor = self.rr_cursor.wrapping_add(1);
        Some(picked)
    }

    /// 返回 `(当前并发活跃路径数, 已主动避开的高丢包路径数)`。
    pub fn role_counts(&self) -> (u8, u8) {
        let mut active = 0u8;
        let mut avoided = 0u8;
        for s in &self.slots {
            if !s.has_sample {
                continue;
            }
            match s.role {
                EcmpPathRole::Primary | EcmpPathRole::Active => {
                    active = active.saturating_add(1);
                }
                EcmpPathRole::Avoided => {
                    avoided = avoided.saturating_add(1);
                }
                EcmpPathRole::Standby => {}
            }
        }
        (active, avoided)
    }

    /// 导出全部已采样路径的健康快照（供 UI 绘制 4 路并行进度条）。
    pub fn snapshot(&self) -> Vec<EcmpPathStatus> {
        self.slots
            .iter()
            .filter(|s| s.has_sample)
            .map(|s| EcmpPathStatus {
                slot_id: s.slot_id,
                local_port: s.local_port,
                rtt_ms: s.ewma_rtt_ms.round().clamp(0.0, f32::from(u16::MAX)) as u16,
                loss_pct_x10: (s.ewma_loss_pct * 10.0)
                    .round()
                    .clamp(0.0, 1000.0) as u16,
                role: s.role,
                sent_packets: s.sent_packets,
                acked_packets: s.acked_packets,
            })
            .collect()
    }
}
