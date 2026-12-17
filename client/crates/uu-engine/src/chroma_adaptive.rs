//! `[U11]` 4:4:4 文本锐利 / 4:2:0 游戏高帧率动态自适应色彩仲裁器。
//!
//! 借鉴 Parsec / Sunshine 与专业远程创作实践：
//! - 当画面长时间处于静态/小面积脏区（代码、表格、UI、设计稿）且带宽充裕、硬件支持 4:4:4 时，
//!   自动切入 `ChromaSubsampling::Yuv444`，消除红/蓝细字彩边发虚；
//! - 当画面大面积高速运动（3D 游戏、全屏视频播放）或帧率/编码耗时承压时，
//!   自动切回 `ChromaSubsampling::Yuv420` 保障 60/120/144fps 流畅度；
//! - 内置迟滞防抖冷却（默认 6 秒），避免频繁重建编码器引发卡顿。

use nndesk_domain::ChromaSubsampling;

/// 单帧画面动态特征观测样本。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameMotionSample {
    /// 脏区面积占全屏比例（`0.0..=1.0`）。
    pub dirty_area_ratio: f32,
    /// 当前实际帧率。
    pub current_fps: f32,
    /// 当前单帧编码耗时（毫秒）。
    pub encode_ms: f32,
    /// 链路是否处于丢包/拥塞告警。
    pub congested: bool,
    /// 编码端与解码端是否均具备 4:4:4 能力。
    pub peer_supports_444: bool,
}

/// 4:4:4 ↔ 4:2:0 动态自适应色彩仲裁状态机。
#[derive(Clone, Debug)]
pub struct AdaptiveChromaArbiter {
    enabled: bool,
    current: ChromaSubsampling,
    cooldown_secs: u64,
    last_switch_secs: Option<u64>,
    calm_streak: u8,
    motion_streak: u8,
}

impl AdaptiveChromaArbiter {
    pub fn new(enabled: bool, initial: ChromaSubsampling, cooldown_secs: u64) -> Self {
        Self {
            enabled,
            current: initial,
            cooldown_secs: cooldown_secs.max(2),
            last_switch_secs: None,
            calm_streak: 0,
            motion_streak: 0,
        }
    }

    pub const fn current(&self) -> ChromaSubsampling {
        self.current
    }

    pub fn reconfigure(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// 当编码器热重配失败时将仲裁器状态回滚至原色度采样，并保留冷却时间戳防止高频重试抖动。
    pub fn rollback_to(&mut self, prev: ChromaSubsampling) {
        self.current = prev;
        self.calm_streak = 0;
        self.motion_streak = 0;
    }

    /// 喂入 1 秒粒度的画面动态统计，返回是否建议切换色彩采样（`Some(new_chroma)` 表示应平滑切换）。
    pub fn observe(
        &mut self,
        now_secs: u64,
        sample: FrameMotionSample,
    ) -> Option<ChromaSubsampling> {
        if !self.enabled {
            return None;
        }
        if !sample.peer_supports_444 {
            if self.current != ChromaSubsampling::Yuv420 {
                self.current = ChromaSubsampling::Yuv420;
                self.last_switch_secs = Some(now_secs);
                return Some(ChromaSubsampling::Yuv420);
            }
            return None;
        }

        let in_cooldown = self
            .last_switch_secs
            .is_some_and(|prev| now_secs.saturating_sub(prev) < self.cooldown_secs);

        let is_high_motion =
            sample.dirty_area_ratio >= 0.45 || sample.encode_ms >= 14.0 || sample.congested;
        let is_calm_text =
            sample.dirty_area_ratio <= 0.12 && sample.encode_ms <= 8.0 && !sample.congested;

        if is_high_motion {
            self.motion_streak = self.motion_streak.saturating_add(1);
            self.calm_streak = 0;
        } else if is_calm_text {
            self.calm_streak = self.calm_streak.saturating_add(1);
            self.motion_streak = 0;
        } else {
            self.calm_streak = 0;
            self.motion_streak = 0;
        }

        if in_cooldown {
            return None;
        }

        // 高动态连续 2 秒立即降回 4:2:0 保高帧率；静态文字连续 4 秒升至 4:4:4 提锐度。
        if self.current == ChromaSubsampling::Yuv444 && self.motion_streak >= 2 {
            self.current = ChromaSubsampling::Yuv420;
            self.last_switch_secs = Some(now_secs);
            self.motion_streak = 0;
            return Some(ChromaSubsampling::Yuv420);
        }
        if self.current == ChromaSubsampling::Yuv420 && self.calm_streak >= 4 {
            self.current = ChromaSubsampling::Yuv444;
            self.last_switch_secs = Some(now_secs);
            self.calm_streak = 0;
            return Some(ChromaSubsampling::Yuv444);
        }
        None
    }
}
