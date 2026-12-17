//! `[U2]` UU 运行期相对判据、32 包发/收交替 `HeartBeater` 与防抖决策引擎。
//!
//! 核心思想：
//! - **相对优于绝对**：不是“丢包 > X% 就盲目切路”，而是对比“当前活跃链路 vs 影子对照通道”，
//!   仅当本链路明显劣于影子对照（或触及 200ms 绝对兜底）才发起切换，避免全网波动时反复瞎跳；
//! - **统一防抖纪律**：5 分以内视作同档不切（`score_hysteresis_margin`），切换最短冷却可配置；
//! - **三项不更差才替换**：双路均连通时，新链路必须在 RTT、丢包、抖动三项均不劣于当前链路才替换。

use std::time::{Duration, Instant};

/// UU 32 包心跳窗口大小。
pub const HEARTBEAT_WINDOW_PACKETS: u32 = 32;

/// 绝对高延迟兜底门槛（毫秒）。
pub const ABSOLUTE_RTT_FALLBACK_MS: f32 = 200.0;

/// 相对丢包与延迟劣势触发阈值。
pub const RELATIVE_LOSS_DELTA_PKTS: u32 = 2;
pub const RELATIVE_BURST_THRESHOLD: u32 = 4;
pub const RELATIVE_RTT_DELTA_MS: f32 = 50.0;

/// 32 包发/收交替状态机阶段。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HeartBeatPhase {
    Sending,
    Receiving,
}

/// 单轮 32 包心跳状态机评估结果。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HeartBeatSignal {
    /// 链路平稳。
    Stable,
    /// 丢包等于 2：进入轻量突发重探模式。
    BurstProbe,
    /// 检测到需要与影子对照比较的劣化（记录 `primary_loss` 与 `shadow_loss`）。
    CompareWithShadow { lost_pkts: u32, burst_count: u32 },
    /// 单轮发送窗口丢包率超过 20% 或连续突发超标：建议发起切路评估。
    RequestSwitch { loss_pct: u32 },
}

/// UU `HeartBeater` 32 包发/收交替心跳状态机。
#[derive(Clone, Debug)]
pub struct HeartBeater32 {
    phase: HeartBeatPhase,
    window_sent: u32,
    window_lost: u32,
    burst_count: u32,
    last_settled_sent: u32,
    total_sent: u32,
}

impl Default for HeartBeater32 {
    fn default() -> Self {
        Self::new()
    }
}

impl HeartBeater32 {
    pub const fn new() -> Self {
        Self {
            phase: HeartBeatPhase::Sending,
            window_sent: 0,
            window_lost: 0,
            burst_count: 0,
            last_settled_sent: 0,
            total_sent: 0,
        }
    }

    pub const fn phase(&self) -> HeartBeatPhase {
        self.phase
    }

    /// 喂入一次发送窗口观测（32 包结算），返回当前信号并按需切换到接收阶段。
    pub fn observe_send_probe(&mut self, lost: bool) -> HeartBeatSignal {
        self.total_sent = self.total_sent.saturating_add(1);
        self.window_sent = self.window_sent.saturating_add(1);
        if lost {
            self.window_lost = self.window_lost.saturating_add(1);
        }

        if self.window_sent < HEARTBEAT_WINDOW_PACKETS {
            return HeartBeatSignal::Stable;
        }

        let loss_pct = self.window_lost.saturating_mul(100) / HEARTBEAT_WINDOW_PACKETS;
        self.window_sent = 0;
        self.window_lost = 0;

        if loss_pct > 20 {
            self.burst_count = self.burst_count.saturating_add(1);
            HeartBeatSignal::RequestSwitch { loss_pct }
        } else {
            self.phase = HeartBeatPhase::Receiving;
            self.last_settled_sent = self.total_sent;
            HeartBeatSignal::Stable
        }
    }

    /// 接收阶段结算增量丢包（对照 UU `loss > 2 && burst > 4` / `loss == 2` 分支）。
    pub fn settle_receive_round(
        &mut self,
        received_acks: u32,
        expected_probes: u32,
    ) -> HeartBeatSignal {
        let delta_sent = self
            .total_sent
            .saturating_sub(self.last_settled_sent)
            .max(expected_probes);
        let lost = delta_sent.saturating_sub(received_acks);
        self.last_settled_sent = self.total_sent;
        self.phase = HeartBeatPhase::Sending;

        if lost > RELATIVE_LOSS_DELTA_PKTS {
            self.burst_count = self.burst_count.saturating_add(1);
            if self.burst_count > RELATIVE_BURST_THRESHOLD {
                let burst = self.burst_count;
                self.burst_count = 0;
                return HeartBeatSignal::CompareWithShadow {
                    lost_pkts: lost,
                    burst_count: burst,
                };
            }
            return HeartBeatSignal::CompareWithShadow {
                lost_pkts: lost,
                burst_count: self.burst_count,
            };
        }

        if lost == RELATIVE_LOSS_DELTA_PKTS {
            return HeartBeatSignal::BurstProbe;
        }

        self.burst_count = 0;
        HeartBeatSignal::Stable
    }
}

/// 路径质量三维观测指标（用于双路择优与相对切换）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathQualityMetrics {
    pub rtt_ms: f32,
    pub loss_pct: f32,
    pub jitter_ms: f32,
    /// 可选综合评分（0~1000）。
    pub score: i32,
}

/// 相对切换判据最终裁决。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SwitchVerdict {
    /// 保持当前路径（同档容差、冷却期、或双路同差不瞎跳）。
    HoldCurrent,
    /// 允许切换至影子/候选路径。
    SwitchToCandidate,
}

/// UU 运行期相对判据与防抖裁决器。
#[derive(Clone, Debug)]
pub struct RelativeSwitchJudge {
    enabled: bool,
    cooldown: Duration,
    hysteresis_margin: i32,
    last_switch_at: Option<Instant>,
}

impl RelativeSwitchJudge {
    pub fn new(enabled: bool, cooldown_secs: u32, hysteresis_margin: u16) -> Self {
        Self {
            enabled,
            cooldown: Duration::from_secs(u64::from(cooldown_secs.max(1))),
            hysteresis_margin: i32::from(hysteresis_margin),
            last_switch_at: None,
        }
    }

    pub fn reconfigure(&mut self, enabled: bool, cooldown_secs: u32, hysteresis_margin: u16) {
        self.enabled = enabled;
        self.cooldown = Duration::from_secs(u64::from(cooldown_secs.max(1)));
        self.hysteresis_margin = i32::from(hysteresis_margin);
    }

    /// 评估是否应从 `current` 切换至 `shadow_candidate`。
    ///
    /// 规则：
    /// 1. 开关关闭时直接放行（交由上层原生逻辑）；
    /// 2. 冷却期内拒绝切换，防乒乓震荡；
    /// 3. 分差在 `hysteresis_margin`（默认 5 分）以内视作同档不动；
    /// 4. 必须满足相对劣势（`current` 明显比 `shadow` 差，或触发 `avg_rtt > 200ms` 兜底且 `shadow` 显著更优），
    ///    若两者同样糟糕则绝不瞎跳。
    pub fn evaluate_switch(
        &mut self,
        now: Instant,
        current: PathQualityMetrics,
        shadow: PathQualityMetrics,
        burst_count: u32,
    ) -> SwitchVerdict {
        if !self.enabled {
            return SwitchVerdict::HoldCurrent;
        }

        if let Some(prev) = self.last_switch_at
            && now.saturating_duration_since(prev) < self.cooldown
        {
            return SwitchVerdict::HoldCurrent;
        }

        // 同档容差（默认 5 分内不动作）。
        if shadow.score - current.score <= self.hysteresis_margin
            && current.rtt_ms <= ABSOLUTE_RTT_FALLBACK_MS
        {
            return SwitchVerdict::HoldCurrent;
        }

        let loss_significantly_worse =
            (current.loss_pct - shadow.loss_pct) > 2.0 && burst_count > RELATIVE_BURST_THRESHOLD;
        let rtt_significantly_worse = (current.rtt_ms - shadow.rtt_ms) > RELATIVE_RTT_DELTA_MS;
        let absolute_rtt_fallback =
            current.rtt_ms > ABSOLUTE_RTT_FALLBACK_MS && shadow.rtt_ms + 20.0 < current.rtt_ms;

        if loss_significantly_worse || rtt_significantly_worse || absolute_rtt_fallback {
            self.last_switch_at = Some(now);
            SwitchVerdict::SwitchToCandidate
        } else {
            SwitchVerdict::HoldCurrent
        }
    }

    /// UU 双路并发择优原则：候选路径必须在 RTT、丢包、抖动**三项均不更差**且至少一项更优时才替换当前路。
    pub fn is_candidate_non_worse_upgrade(
        current: PathQualityMetrics,
        candidate: PathQualityMetrics,
    ) -> bool {
        if candidate.rtt_ms < 0.0 || candidate.loss_pct < 0.0 || candidate.jitter_ms < 0.0 {
            return false;
        }
        let non_worse = candidate.rtt_ms <= current.rtt_ms
            && candidate.loss_pct <= current.loss_pct
            && candidate.jitter_ms <= current.jitter_ms;
        let strictly_better = candidate.rtt_ms < current.rtt_ms
            || candidate.loss_pct < current.loss_pct
            || candidate.jitter_ms < current.jitter_ms;
        non_worse && strictly_better
    }
}
