//! `[U7]` UU 多中继 1000 分总路径路由评分 + 5 分同档 29.3% 概率分摊 + `Pending` 探测待定阶段。
//!
//! 精确对齐 `UU-ACCEL-FULL-40.md` §C3/C4/C6/C8 实证规则：
//! 1. **总路径分数预算模型（满分 1000）**：
//!    - `s_rtt  = max(0, w_rtt - trunc(2.0 * client_to_relay_ms + relay_to_host_ms))`（`w_rtt = 700`，封顶不产生负分，首跳双倍扣分）；
//!    - `s_lose = 0`（出厂丢包权重为 0，避免短窗口丢包噪声干扰初始选路）；
//!    - `s_load = w_load * load_factor`（`w_load = 100`，负载 `<= 80%` 免罚，`> 80%` 线性扣分）；
//!    - `s_mode = w_mode * mode_factor`（`w_mode = 200`，优选专线/优质节点加权）；
//!    - 全程使用整数截断 `(int)` 而非四舍五入；
//! 2. **超时线路直接淘汰**：RTT 超过 `timeout_ms` 直接视为不可用，不带入评分比较；
//! 3. **5 分同档概率分摊**：与最优节点分差 `<= margin`（默认 5）时，按约 29.3% 概率接受次优节点防单点拥塞；
//! 4. **首连 `Pending` 占位状态**：所有候选尚未回包时返回 `Pending`，避免刚建链前 2 秒乱选。

/// 默认超时门槛（毫秒）：超过即直接淘汰。
pub const DEFAULT_RELAY_TIMEOUT_MS: u32 = 1_500;

/// 默认权重配置：严格求和为 1000（若自定义权重和不等于 1000 自动静默重置为出厂默认值）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RelayScoreWeights {
    pub w_rtt: i32,
    pub w_loss: i32,
    pub w_load: i32,
    pub w_mode: i32,
    pub w_node: i32,
}

impl Default for RelayScoreWeights {
    fn default() -> Self {
        Self {
            w_rtt: 700,
            w_loss: 0,
            w_load: 100,
            w_mode: 200,
            w_node: 0,
        }
    }
}

impl RelayScoreWeights {
    pub const fn normalized(self) -> Self {
        if self.w_rtt + self.w_loss + self.w_load + self.w_mode + self.w_node == 1_000 {
            self
        } else {
            Self {
                w_rtt: 700,
                w_loss: 0,
                w_load: 100,
                w_mode: 200,
                w_node: 0,
            }
        }
    }
}

/// 单个中继候选节点的两跳探测与负载信息。
#[derive(Clone, Debug, PartialEq)]
pub struct RelayCandidate {
    pub id: String,
    pub url: String,
    /// 客户端到中继首跳 RTT（毫秒）；`None` 表示尚未回包。
    pub client_to_relay_ms: Option<u32>,
    /// 中继到被控端第二跳 RTT（毫秒）；未知时可填 0。
    pub relay_to_host_ms: u32,
    /// 节点当前负载百分比（0..=100）。
    pub load_pct: u8,
    /// 线路模式加权系数（0.0..=1.0，普通节点 0.8，优质专线 1.0）。
    pub mode_factor: f32,
    /// 短窗口丢包率（0..=100，出厂 `w_loss=0` 不参与初始打分）。
    pub loss_pct: u8,
}

/// 已打分的候选节点结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScoredRelay {
    pub id: String,
    pub url: String,
    pub score: i32,
    pub total_rtt_ms: u32,
}

/// 多中继路由选择结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelaySelection {
    /// 首连探测待定（UU 返回码 4：等待至少一个候选回包后再决策）。
    Pending,
    /// 无可用节点（全部超时或列表为空）。
    Unavailable,
    /// 已选定目标中继节点。
    Selected(ScoredRelay),
}

/// UU 1000 分总路径路由器。
#[derive(Clone, Debug)]
pub struct MultiRelayScoreRouter {
    enabled: bool,
    weights: RelayScoreWeights,
    timeout_ms: u32,
    hysteresis_margin: i32,
}

impl MultiRelayScoreRouter {
    pub fn new(enabled: bool, hysteresis_margin: u16) -> Self {
        Self {
            enabled,
            weights: RelayScoreWeights::default(),
            timeout_ms: DEFAULT_RELAY_TIMEOUT_MS,
            hysteresis_margin: i32::from(hysteresis_margin),
        }
    }

    pub fn with_weights(mut self, weights: RelayScoreWeights) -> Self {
        self.weights = weights.normalized();
        self
    }

    pub fn with_timeout_ms(mut self, timeout_ms: u32) -> Self {
        self.timeout_ms = timeout_ms.max(100);
        self
    }

    /// 按 UU 1000 分预算模型对单个候选节点打分；超时或未回包返回 `None`。
    pub fn score_candidate(&self, c: &RelayCandidate) -> Option<ScoredRelay> {
        let first_hop = c.client_to_relay_ms?;
        let total_rtt = first_hop.saturating_add(c.relay_to_host_ms);
        if first_hop >= self.timeout_ms || total_rtt >= self.timeout_ms {
            return None;
        }

        let w = self.weights;
        // 首跳双倍权重扣分（rtt_weight = 2.0），分数预算封顶不产生负分。
        let weighted_rtt = (2.0 * f64::from(first_hop) + f64::from(c.relay_to_host_ms)) as i32;
        let s_rtt = (w.w_rtt - weighted_rtt).max(0);

        let s_lose = (i32::from(100u8.saturating_sub(c.loss_pct)) * w.w_loss) / 100;

        // 80% 负载以内免罚，80%~100% 线性衰减至 0，使用整数截断。
        let load_factor = if c.load_pct <= 80 {
            1.0f64
        } else {
            f64::from(100u8.saturating_sub(c.load_pct)) / 20.0
        };
        let s_load = (f64::from(w.w_load) * load_factor) as i32;

        let mode_clamped = f64::from(c.mode_factor.clamp(0.0, 1.0));
        let s_mode = (f64::from(w.w_mode) * mode_clamped) as i32;

        let score = s_rtt + s_lose + s_load + s_mode;
        Some(ScoredRelay {
            id: c.id.clone(),
            url: c.url.clone(),
            score,
            total_rtt_ms: total_rtt,
        })
    }

    /// 从候选列表中择优：
    /// - 开关关闭时直接返回第一个已回包节点（原样透传）；
    /// - 全部未回包返回 `Pending`；全部超时返回 `Unavailable`；
    /// - `roll_0_to_255` 用于 5 分同档概率分摊（`roll > 180` ≈ 29.3% 概率选次优，保证测试可完全确定性复现）。
    pub fn select(&self, candidates: &[RelayCandidate], roll_0_to_255: u8) -> RelaySelection {
        if candidates.is_empty() {
            return RelaySelection::Unavailable;
        }
        let any_replied = candidates.iter().any(|c| c.client_to_relay_ms.is_some());
        if !any_replied {
            return RelaySelection::Pending;
        }

        if !self.enabled {
            return candidates
                .iter()
                .find_map(|c| self.score_candidate(c))
                .map_or(RelaySelection::Unavailable, RelaySelection::Selected);
        }

        let mut scored: Vec<ScoredRelay> = candidates
            .iter()
            .filter_map(|c| self.score_candidate(c))
            .collect();
        if scored.is_empty() {
            return RelaySelection::Unavailable;
        }

        scored.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.total_rtt_ms.cmp(&b.total_rtt_ms))
        });

        // 5 分同档内以约 29.3%（roll > 180）概率接受次优节点，防多用户挤爆单一机房。
        if scored.len() >= 2
            && scored[0].score - scored[1].score <= self.hysteresis_margin
            && roll_0_to_255 > 180
        {
            return RelaySelection::Selected(scored.swap_remove(1));
        }

        RelaySelection::Selected(scored.swap_remove(0))
    }
}
