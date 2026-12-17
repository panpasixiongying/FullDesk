//! `[U5]` UU 旁路流量限速感知器（区分“真实网络拥塞”与“运营商整形/令牌桶锁速”）。
//!
//! 原理：
//! - 维护上行/下行两套独立滑动上下文；
//! - 若 RTT 上升且丢包上升 → 真实链路拥塞（`NetworkCongestion`，交给 ABR 降码率）；
//! - 若 RTT 平稳（或 `max >> min` 锯齿）但吞吐被长期压在某一低平台（远低于目标码率）→ 疑似运营商限速/整形
//!   （`IspTrafficShaping`，应提示或触发 L1 换端口/切中继，而非盲目压低画质）。

use std::collections::VecDeque;

use nndesk_domain::TrafficShapingVerdict;

/// 单个方向的流量监测样本。
#[derive(Clone, Copy, Debug)]
pub struct TrafficWindowSample {
    pub target_bitrate_kbps: u32,
    pub actual_bitrate_kbps: u32,
    pub rtt_min_ms: f32,
    pub rtt_max_ms: f32,
    pub rtt_mean_ms: f32,
    pub loss_pct: f32,
}

#[derive(Clone, Debug, Default)]
struct DirectionContext {
    samples: VecDeque<TrafficWindowSample>,
    total_bytes: u64,
}

impl DirectionContext {
    fn push(&mut self, sample: TrafficWindowSample, max_records: usize, window_ms: u64) {
        let bytes = (u64::from(sample.actual_bitrate_kbps) * window_ms) / 8;
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        if self.samples.len() >= max_records {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    fn evaluate(&self, baseline_rtt_ms: f32) -> TrafficShapingVerdict {
        if self.samples.len() < 4 {
            return TrafficShapingVerdict::Healthy;
        }

        let n = self.samples.len() as f32;
        let avg_loss = self.samples.iter().map(|s| s.loss_pct).sum::<f32>() / n;
        let avg_rtt = self.samples.iter().map(|s| s.rtt_mean_ms).sum::<f32>() / n;
        let max_rtt_spread = self
            .samples
            .iter()
            .map(|s| (s.rtt_max_ms - s.rtt_min_ms).max(0.0))
            .fold(0.0f32, f32::max);

        // 检查吞吐是否被长期压平在一个远低于目标的窄带平台内。
        let under_target_count = self
            .samples
            .iter()
            .filter(|s| {
                s.target_bitrate_kbps >= 4_000
                    && s.actual_bitrate_kbps > 300
                    && (s.actual_bitrate_kbps as f32) < (s.target_bitrate_kbps as f32) * 0.65
            })
            .count();

        let bw_min = self
            .samples
            .iter()
            .map(|s| s.actual_bitrate_kbps)
            .min()
            .unwrap_or(0);
        let bw_max = self
            .samples
            .iter()
            .map(|s| s.actual_bitrate_kbps)
            .max()
            .unwrap_or(0);
        let bw_flat_ceiling = bw_max > 0 && ((bw_max - bw_min) as f32) / (bw_max as f32) <= 0.12;

        // RTT 明显抬头 + 丢包：真实网络拥塞。
        if avg_rtt > baseline_rtt_ms + 40.0 && avg_loss >= 2.0 {
            return TrafficShapingVerdict::NetworkCongestion;
        }

        // RTT 平稳但吞吐被锁死在窄平台，或呈典型令牌桶锯齿抖动：疑似运营商限速。
        let rtt_relatively_flat = avg_rtt <= baseline_rtt_ms + 25.0;
        if under_target_count >= self.samples.len() - 1
            && ((rtt_relatively_flat && bw_flat_ceiling) || max_rtt_spread >= 55.0)
        {
            return TrafficShapingVerdict::IspTrafficShaping;
        }

        TrafficShapingVerdict::Healthy
    }
}

/// 上/下行双上下文旁路限速感知器。
#[derive(Clone, Debug)]
pub struct TrafficShapingDetector {
    enabled: bool,
    max_records: usize,
    uplink: DirectionContext,
    downlink: DirectionContext,
    baseline_rtt_ms: Option<f32>,
    last_verdict: TrafficShapingVerdict,
}

impl TrafficShapingDetector {
    pub fn new(enabled: bool, max_records: usize) -> Self {
        Self {
            enabled,
            max_records: max_records.clamp(4, 32),
            uplink: DirectionContext::default(),
            downlink: DirectionContext::default(),
            baseline_rtt_ms: None,
            last_verdict: TrafficShapingVerdict::Healthy,
        }
    }

    pub fn reconfigure(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.last_verdict = TrafficShapingVerdict::Healthy;
        }
    }

    /// 链路切换时清空旧路径基线 RTT 与滑动样本，避免 LAN 2ms 基线污染 WAN 观测。
    pub fn reset(&mut self) {
        self.uplink.samples.clear();
        self.downlink.samples.clear();
        self.baseline_rtt_ms = None;
        self.last_verdict = TrafficShapingVerdict::Healthy;
    }

    pub const fn last_verdict(&self) -> TrafficShapingVerdict {
        self.last_verdict
    }

    pub const fn uplink_total_bytes(&self) -> u64 {
        self.uplink.total_bytes
    }

    pub const fn downlink_total_bytes(&self) -> u64 {
        self.downlink.total_bytes
    }

    /// 喂入一次上行或下行窗口样本并返回最新归因裁决。
    pub fn observe(
        &mut self,
        is_uplink: bool,
        sample: TrafficWindowSample,
        window_ms: u64,
    ) -> TrafficShapingVerdict {
        if !self.enabled {
            self.last_verdict = TrafficShapingVerdict::Healthy;
            return self.last_verdict;
        }

        if sample.rtt_min_ms > 0.0 {
            self.baseline_rtt_ms = Some(
                self.baseline_rtt_ms
                    .map_or(sample.rtt_min_ms, |prev| prev.min(sample.rtt_min_ms)),
            );
        }

        if is_uplink {
            self.uplink.push(sample, self.max_records, window_ms);
        } else {
            self.downlink.push(sample, self.max_records, window_ms);
        }

        let base = self.baseline_rtt_ms.unwrap_or(sample.rtt_mean_ms);
        let up = self.uplink.evaluate(base);
        let down = self.downlink.evaluate(base);

        self.last_verdict = match (up, down) {
            (TrafficShapingVerdict::IspTrafficShaping, _)
            | (_, TrafficShapingVerdict::IspTrafficShaping) => {
                TrafficShapingVerdict::IspTrafficShaping
            }
            (TrafficShapingVerdict::NetworkCongestion, _)
            | (_, TrafficShapingVerdict::NetworkCongestion) => {
                TrafficShapingVerdict::NetworkCongestion
            }
            _ => TrafficShapingVerdict::Healthy,
        };
        self.last_verdict
    }
}
