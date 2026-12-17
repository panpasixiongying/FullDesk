//! `[U1]` UU ALR（Application Limited Region）严格样本冻结 + 2x 有界快探测控制器。
//!
//! 解决痛点：桌面静止一段时间后突然快速滚动或切换全屏画面时，传统带宽估计器因静帧期低发送速率
//! 把可用带宽估值拉低，导致前 1~3 秒画面糊屏。
//!
//! 核心算法：
//! 1. **ALR 严格样本门禁**：当本采样周期发送帧均为静态/保活帧（或发送码率远低于目标配额）时，
//!    判定处于 ALR 状态，冻结对带宽估计器与降档路径的污染样本，保留静帧前最后健康码率记忆；
//! 2. **2x 有界快探测**：离开 ALR 进入高动态运动时，以严格有界系数（默认 `2.0x`，绝不用 `10x` 避免触发 ISP QoS）
//!    快速拉升至静帧前健康码率与配置上限（1080p=80Mbps / 4K=150Mbps）的较小值。

/// 单次快探测允许的最大放大倍率（严格遵循 UU 2x 铁律，防突发触发运营商 QoS）。
pub const UU_MAX_PROBE_MULTIPLIER: f32 = 2.0;

/// 单次 ALR 评估输出动作。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AlrProbeAction {
    /// 开关关闭或常规运动态：完全交还原生 ABR 逻辑。
    PassThrough,
    /// 当前处于应用受限（静态画面）区：丢弃本轮 BWE/降档污染样本，冻结在记忆安全码率。
    FreezeSample { held_bitrate_kbps: f32 },
    /// 刚刚从静帧唤醒进入动态：建议一步有界快探测目标码率（严格 `<= 2x` 且 `<= max_cap`）。
    FastWakeupProbe { target_bitrate_kbps: f32 },
}

/// ALR 严格样本门禁与唤醒 2x 快探测状态机。
#[derive(Clone, Debug)]
pub struct AlrFastProbeController {
    enabled: bool,
    max_probe_bitrate_kbps: f32,
    in_alr: bool,
    alr_ticks: u32,
    last_healthy_active_bitrate_kbps: Option<f32>,
    wakeup_probe_ticks_remaining: u8,
}

impl AlrFastProbeController {
    /// 创建 ALR 控制器。
    pub fn new(enabled: bool, max_probe_bitrate_kbps: u32) -> Self {
        Self {
            enabled,
            max_probe_bitrate_kbps: max_probe_bitrate_kbps.max(1_000) as f32,
            in_alr: false,
            alr_ticks: 0,
            last_healthy_active_bitrate_kbps: None,
            wakeup_probe_ticks_remaining: 0,
        }
    }

    /// 运行期热更新开关与码率上限。
    pub fn reconfigure(&mut self, enabled: bool, max_probe_bitrate_kbps: u32) {
        self.enabled = enabled;
        self.max_probe_bitrate_kbps = max_probe_bitrate_kbps.max(1_000) as f32;
        if !enabled {
            self.reset();
        }
    }

    /// 链路切换或会话重置时清空记忆状态。
    pub fn reset(&mut self) {
        self.in_alr = false;
        self.alr_ticks = 0;
        self.last_healthy_active_bitrate_kbps = None;
        self.wakeup_probe_ticks_remaining = 0;
    }

    /// 当前是否处于 ALR 静帧样本冻结态。
    pub const fn is_frozen(&self) -> bool {
        self.enabled && self.in_alr
    }

    /// 当前是否处于唤醒 2x 快探测态。
    pub const fn is_fast_probing(&self) -> bool {
        self.enabled && self.wakeup_probe_ticks_remaining > 0
    }

    /// 评估当前采样周期：
    /// - `is_app_limited`：本窗口仅发送静态/保活帧，或发送队列远未吃满目标码率；
    /// - `is_congested`：底层是否出现真实硬拥塞（重度丢包或明显排队延迟）；硬拥塞永远优先解除 ALR；
    /// - `current_bitrate_kbps`：ABR 当前目标码率；
    /// - `path_cap_kbps`：当前路径允许的码率上限。
    pub fn evaluate(
        &mut self,
        is_app_limited: bool,
        is_congested: bool,
        current_bitrate_kbps: f32,
        path_cap_kbps: f32,
    ) -> AlrProbeAction {
        if !self.enabled {
            return AlrProbeAction::PassThrough;
        }

        let safe_current = current_bitrate_kbps.max(256.0);
        let effective_ceiling = path_cap_kbps.min(self.max_probe_bitrate_kbps).max(256.0);

        if is_congested {
            self.in_alr = false;
            self.alr_ticks = 0;
            self.wakeup_probe_ticks_remaining = 0;
            return AlrProbeAction::PassThrough;
        }

        if is_app_limited {
            if !self.in_alr {
                self.last_healthy_active_bitrate_kbps = Some(safe_current.min(effective_ceiling));
                self.in_alr = true;
            }
            self.alr_ticks = self.alr_ticks.saturating_add(1);
            self.wakeup_probe_ticks_remaining = 0;
            let held = self
                .last_healthy_active_bitrate_kbps
                .unwrap_or(safe_current)
                .min(effective_ceiling);
            return AlrProbeAction::FreezeSample {
                held_bitrate_kbps: held,
            };
        }

        // 从 ALR 唤醒进入活跃运动画面：启动有界 2x 快探测（最多持续 3 拍）。
        if self.in_alr {
            self.in_alr = false;
            let was_sustained_idle = self.alr_ticks >= 2;
            self.alr_ticks = 0;
            if was_sustained_idle {
                self.wakeup_probe_ticks_remaining = 3;
            }
        }

        if self.wakeup_probe_ticks_remaining > 0 {
            self.wakeup_probe_ticks_remaining -= 1;
            let desired = self
                .last_healthy_active_bitrate_kbps
                .unwrap_or(safe_current)
                .max(safe_current)
                .min(effective_ceiling);
            let bounded = (safe_current * UU_MAX_PROBE_MULTIPLIER)
                .min(desired)
                .min(effective_ceiling);
            if bounded > safe_current + 1.0 {
                return AlrProbeAction::FastWakeupProbe {
                    target_bitrate_kbps: bounded,
                };
            }
            self.wakeup_probe_ticks_remaining = 0;
        }

        self.last_healthy_active_bitrate_kbps = Some(safe_current.min(effective_ceiling));
        AlrProbeAction::PassThrough
    }
}
