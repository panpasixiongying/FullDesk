//! Plane 1 `FrameAck` 接收端帧确认背压闭环追踪器与主控端限频发射器。
//!
//! 被控端通过 [`FrameAckBackpressureTracker`] 结合高刷游戏（`>= 90fps`）与办公（`<= 60fps`）
//! 双模式阈值输出分级流控动作，并换算等效接收端滞留时长喂入 [`crate::VideoDisplayBackpressureHub`]；
//! 主控端通过 [`ViewerFrameAckEmitter`] 按 `16ms` 常规 / `8ms` 紧急限频回传 `FrameAck`。
//!
//! @author kongweiguang

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use nndesk_protocol::DatagramPacket;

/// 触发高刷游戏紧凑背压阈值的目标帧率分界线（`target_fps >= 90`）。
pub const HIGH_REFRESH_TARGET_FPS_THRESHOLD: u32 = 90;

/// 高刷游戏模式（`>= 90fps`）阈值：轻度队列 2 / 在途 4，重度队列 4 / 在途 6，降码率 0.78。
pub const GAME_MILD_DECODE_QUEUE_DEPTH: u16 = 2;
pub const GAME_MILD_IN_FLIGHT_FRAMES: u64 = 4;
pub const GAME_SEVERE_DECODE_QUEUE_DEPTH: u16 = 4;
pub const GAME_SEVERE_IN_FLIGHT_FRAMES: u64 = 6;
pub const GAME_SEVERE_BITRATE_FACTOR: f32 = 0.78;

/// 办公/标准模式（`<= 60fps`）阈值：轻度队列 3 / 在途 5，重度队列 6 / 在途 8，降码率 0.80。
pub const OFFICE_MILD_DECODE_QUEUE_DEPTH: u16 = 3;
pub const OFFICE_MILD_IN_FLIGHT_FRAMES: u64 = 5;
pub const OFFICE_SEVERE_DECODE_QUEUE_DEPTH: u16 = 6;
pub const OFFICE_SEVERE_IN_FLIGHT_FRAMES: u64 = 8;
pub const OFFICE_SEVERE_BITRATE_FACTOR: f32 = 0.80;

/// 等效接收端滞留映射边界（健康上限 < 25ms，轻/重度下限 > 25ms）。
const HEALTHY_SYNTHETIC_LAG_CAP: Duration = Duration::from_millis(15);
const MILD_SYNTHETIC_LAG_FLOOR: Duration = Duration::from_millis(35);
const SEVERE_SYNTHETIC_LAG_FLOOR: Duration = Duration::from_millis(80);

/// 主控端 `FrameAck` 限频参数：常规 `16ms`、紧急（队列 `>= 2` 或丢帧）`8ms`。
pub const VIEWER_FRAME_ACK_NORMAL_INTERVAL: Duration = Duration::from_millis(16);
pub const VIEWER_FRAME_ACK_URGENT_INTERVAL: Duration = Duration::from_millis(8);
pub const VIEWER_FRAME_ACK_URGENT_QUEUE_DEPTH: u16 = 2;

/// 单次接收到的主控端 `FrameAck` 观测样本。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameAckObservation {
    pub display_id: u16,
    pub last_rendered_frame_seq: u64,
    pub decode_queue_depth: u16,
    pub render_time_us: u32,
    pub dropped_since_last_ack: u16,
    pub observed_at: Instant,
}

/// 接收端帧确认背压严重度分级。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub enum FrameAckPressureLevel {
    #[default]
    Healthy,
    Mild,
    Severe,
}

/// 被控端针对当前接收端背压状态应采取的闭环流控动作。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum FrameAckAction {
    /// 接收端解码与上屏健康，维持正常采集与发送节奏。
    #[default]
    Healthy,
    /// 办公/标准模式轻度背压：合并脏区并平滑跳过非关键冗余帧，避免抖动。
    CoalesceDirtyAndSkip,
    /// 高刷游戏模式轻度背压：优先丢弃最旧未发帧，严守最低交互延迟。
    DropOldestLowLatency,
    /// 重度背压：按建议倍率下调编码码率以快速排空接收端解码积压。
    ThrottleBitrate { factor: f32 },
}

/// 单次 `FrameAck` 评估后的综合决策快照。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameAckDecision {
    pub accepted: bool,
    pub in_flight_frames: u64,
    pub level: FrameAckPressureLevel,
    pub action: FrameAckAction,
    pub estimated_viewer_lag: Duration,
}

#[derive(Clone, Copy, Debug, Default)]
struct DisplayAckState {
    last_sent_frame_seq: u64,
    last_rendered_frame_seq: Option<u64>,
    decode_queue_depth: u16,
    render_time_us: u32,
    dropped_since_last_ack: u16,
    last_observed_at: Option<Instant>,
    in_flight_frames: u64,
    level: FrameAckPressureLevel,
    action: FrameAckAction,
    estimated_viewer_lag: Duration,
}

/// 按 `display_id` 隔离的被控端 `FrameAck` 背压闭环追踪器。
#[derive(Clone, Debug, Default)]
pub struct FrameAckBackpressureTracker {
    displays: HashMap<u16, DisplayAckState>,
}

impl FrameAckBackpressureTracker {
    /// 创建空白的多屏 `FrameAck` 背压追踪器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 单调记录指定屏幕最近已发送出的视频帧序号（忽略回退序号）。
    pub fn record_frame_sent(&mut self, display_id: u16, frame_seq: u64) {
        let entry = self.displays.entry(display_id).or_default();
        if frame_seq > entry.last_sent_frame_seq {
            entry.last_sent_frame_seq = frame_seq;
            if let Some(rendered) = entry.last_rendered_frame_seq {
                entry.in_flight_frames = entry.last_sent_frame_seq.saturating_sub(rendered);
            }
        }
    }

    /// 处理主控端回传的 `FrameAck`，单调忽略旧帧号并按游戏/办公双模式阈值返回综合决策。
    pub fn on_frame_ack(
        &mut self,
        obs: FrameAckObservation,
        target_fps: u32,
    ) -> FrameAckDecision {
        let entry = self.displays.entry(obs.display_id).or_default();
        if entry
            .last_rendered_frame_seq
            .is_some_and(|prev| obs.last_rendered_frame_seq < prev)
        {
            return FrameAckDecision {
                accepted: false,
                in_flight_frames: entry.in_flight_frames,
                level: entry.level,
                action: entry.action,
                estimated_viewer_lag: entry.estimated_viewer_lag,
            };
        }

        entry.last_rendered_frame_seq = Some(obs.last_rendered_frame_seq);
        entry.decode_queue_depth = obs.decode_queue_depth;
        entry.render_time_us = obs.render_time_us;
        entry.dropped_since_last_ack = obs.dropped_since_last_ack;
        entry.last_observed_at = Some(obs.observed_at);

        let in_flight = entry
            .last_sent_frame_seq
            .saturating_sub(obs.last_rendered_frame_seq);
        let (level, action) = classify_pressure(obs.decode_queue_depth, in_flight, target_fps);
        let estimated_viewer_lag = compute_synthetic_viewer_lag(
            level,
            obs.decode_queue_depth,
            in_flight,
            obs.render_time_us,
            target_fps,
        );
        entry.in_flight_frames = in_flight;
        entry.level = level;
        entry.action = action;
        entry.estimated_viewer_lag = estimated_viewer_lag;

        FrameAckDecision {
            accepted: true,
            in_flight_frames: in_flight,
            level,
            action,
            estimated_viewer_lag,
        }
    }

    /// 返回指定屏幕当前等效合成的接收端滞留时长（未观测过的屏幕返回 `Duration::ZERO`）。
    pub fn estimated_viewer_lag(&self, display_id: u16) -> Duration {
        self.displays.get(&display_id).map_or(Duration::ZERO, |s| s.estimated_viewer_lag)
    }

    /// 返回指定屏幕当前背压严重度分级（未观测过默认为 `Healthy`）。
    pub fn pressure_level(&self, display_id: u16) -> FrameAckPressureLevel {
        self.displays.get(&display_id).map_or(FrameAckPressureLevel::Healthy, |s| s.level)
    }

    /// 返回指定屏幕最近一次评估得到的流控动作（未观测过默认为 `Healthy`）。
    pub fn last_action(&self, display_id: u16) -> FrameAckAction {
        self.displays.get(&display_id).map_or(FrameAckAction::Healthy, |s| s.action)
    }

    /// 返回指定屏幕最近已确认上屏的帧号快照。
    pub fn last_rendered_frame_seq(&self, display_id: u16) -> Option<u64> {
        self.displays.get(&display_id).and_then(|s| s.last_rendered_frame_seq)
    }

    /// 返回指定屏幕最近估算的在途未上屏帧数。
    pub fn in_flight_frames(&self, display_id: u16) -> u64 {
        self.displays.get(&display_id).map_or(0, |s| s.in_flight_frames)
    }

    /// 清除指定屏幕的追踪状态（切屏、重连或解码重建时调用）。
    pub fn reset_display(&mut self, display_id: u16) {
        self.displays.remove(&display_id);
    }
}

/// 按高刷游戏（`>= 90fps`）与办公标准（`< 90fps`）双模式阈值判定背压等级与建议流控动作。
fn classify_pressure(
    decode_queue_depth: u16,
    in_flight_frames: u64,
    target_fps: u32,
) -> (FrameAckPressureLevel, FrameAckAction) {
    let (mild_q, mild_if, severe_q, severe_if, mild_action, severe_factor) =
        if target_fps >= HIGH_REFRESH_TARGET_FPS_THRESHOLD {
            (
                GAME_MILD_DECODE_QUEUE_DEPTH,
                GAME_MILD_IN_FLIGHT_FRAMES,
                GAME_SEVERE_DECODE_QUEUE_DEPTH,
                GAME_SEVERE_IN_FLIGHT_FRAMES,
                FrameAckAction::DropOldestLowLatency,
                GAME_SEVERE_BITRATE_FACTOR,
            )
        } else {
            (
                OFFICE_MILD_DECODE_QUEUE_DEPTH,
                OFFICE_MILD_IN_FLIGHT_FRAMES,
                OFFICE_SEVERE_DECODE_QUEUE_DEPTH,
                OFFICE_SEVERE_IN_FLIGHT_FRAMES,
                FrameAckAction::CoalesceDirtyAndSkip,
                OFFICE_SEVERE_BITRATE_FACTOR,
            )
        };
    if decode_queue_depth >= severe_q || in_flight_frames >= severe_if {
        (
            FrameAckPressureLevel::Severe,
            FrameAckAction::ThrottleBitrate { factor: severe_factor },
        )
    } else if decode_queue_depth >= mild_q || in_flight_frames >= mild_if {
        (FrameAckPressureLevel::Mild, mild_action)
    } else {
        (FrameAckPressureLevel::Healthy, FrameAckAction::Healthy)
    }
}

/// 将接收端解码队列深度、在途帧数与渲染耗时换算为等效合成滞留时长，供 `VideoDisplayBackpressureHub` 统一融合。
fn compute_synthetic_viewer_lag(
    level: FrameAckPressureLevel,
    decode_queue_depth: u16,
    in_flight_frames: u64,
    render_time_us: u32,
    target_fps: u32,
) -> Duration {
    let frame_period_us = 1_000_000 / u64::from(target_fps.clamp(15, 360));
    let backlog_frames = u64::from(decode_queue_depth).max(in_flight_frames);
    let physical = Duration::from_micros(
        backlog_frames
            .saturating_mul(frame_period_us)
            .saturating_add(u64::from(render_time_us)),
    );
    match level {
        FrameAckPressureLevel::Healthy if decode_queue_depth == 0 && in_flight_frames <= 1 => {
            Duration::ZERO
        }
        FrameAckPressureLevel::Healthy => physical.min(HEALTHY_SYNTHETIC_LAG_CAP),
        FrameAckPressureLevel::Mild => physical.max(MILD_SYNTHETIC_LAG_FLOOR),
        FrameAckPressureLevel::Severe => physical.max(SEVERE_SYNTHETIC_LAG_FLOOR),
    }
}

/// 主控端 `FrameAck` 限频发射辅助器：
/// - 常规状态最多每 `16ms` 回包一次（且仅在新帧渲染或刚从积压恢复健康时触发，避免静屏空转）；
/// - 紧急状态（`decode_queue_depth >= 2` 或 `dropped_delta > 0`）缩短冷却至 `8ms`，即时通知被控端降压。
#[derive(Clone, Debug, Default)]
pub struct ViewerFrameAckEmitter {
    last_emitted_at: Option<Instant>,
    last_acked_seq: u64,
    last_was_pressured: bool,
}

impl ViewerFrameAckEmitter {
    /// 创建初始未发送状态的主控端 `FrameAck` 限频发射器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 返回最近一次对外汇报是否处于解码背压态（供接收循环在无新帧到来时按短定时器补发排空恢复包）。
    pub const fn is_pressured(&self) -> bool {
        self.last_was_pressured
    }

    /// 判定当前时刻是否应当发送一次 `FrameAck`；返回 `true` 时同步推进内部限频时间戳与已确认帧号。
    pub fn should_emit(
        &mut self,
        now: Instant,
        rendered_seq: u64,
        decode_queue_depth: u16,
        dropped_delta: u16,
    ) -> bool {
        let urgent =
            decode_queue_depth >= VIEWER_FRAME_ACK_URGENT_QUEUE_DEPTH || dropped_delta > 0;
        let has_new_frame = rendered_seq > self.last_acked_seq;
        let recovering = self.last_was_pressured && !urgent;

        if !urgent && !has_new_frame && !recovering {
            return false;
        }

        let min_interval = if urgent { VIEWER_FRAME_ACK_URGENT_INTERVAL } else { VIEWER_FRAME_ACK_NORMAL_INTERVAL };
        if !self.last_emitted_at.is_none_or(|prev| now.saturating_duration_since(prev) >= min_interval) {
            return false;
        }

        self.last_emitted_at = Some(now);
        self.last_acked_seq = self.last_acked_seq.max(rendered_seq);
        self.last_was_pressured = urgent;
        true
    }

    /// 按限频门控尝试构造一条 `DatagramPacket::FrameAck`；未到发送时机时返回 `None`。
    pub fn try_build_packet(
        &mut self,
        now: Instant,
        display_id: u16,
        rendered_seq: u64,
        decode_queue_depth: u16,
        render_time_us: u32,
        dropped_delta: u16,
    ) -> Option<DatagramPacket> {
        if !self.should_emit(now, rendered_seq, decode_queue_depth, dropped_delta) {
            return None;
        }
        Some(DatagramPacket::FrameAck {
            display_id,
            last_rendered_frame_seq: self.last_acked_seq,
            decode_queue_depth,
            render_time_us,
            dropped_since_last_ack: dropped_delta,
        })
    }

    /// 重置发射器内部时间与帧号基线（切屏或解码器热重建后调用）。
    pub fn reset(&mut self) {
        self.last_emitted_at = None;
        self.last_acked_seq = 0;
        self.last_was_pressured = false;
    }
}
