//! 录制与时间轴重剪共用的镜头运动。以整幅画面的宽、高为每轴单位。
//!
//! @author kongweiguang

use super::{AutoZoomCamera, ClampedViewport, ZoomTimelineSegment, clamp_viewport_inside_region};

/// 指针在取景框中部移动时保持构图，越过缓冲区后只跟随超出的距离。
const FOLLOW_RADIUS: f64 = 0.18;
/// 快速拖动时为光标留出边距。到达屏幕边缘时优先保证取景框不越界。
const CURSOR_INSET: f64 = 0.06;

#[derive(Clone, Copy, Debug)]
pub(super) struct Spring {
    pub(super) value: f64,
    velocity: f64,
}

impl Spring {
    /// 为倍率或输出画面偏移量创建静止的初始状态。
    pub(super) fn new(value: f64) -> Self {
        Self { value, velocity: 0.0 }
    }

    /// 解析积分临界阻尼弹簧。目标反向或突然缩短时剔除会导致回摆、越过终点的旧速度。
    fn advance(&mut self, goal: f64, dt: f64) -> f64 {
        const OMEGA: f64 = 11.0;
        let delta = self.value - goal;
        let limit = -OMEGA * delta;
        let velocity = self.velocity.clamp(limit.min(0.0), limit.max(0.0));
        let decay = (-OMEGA * dt).exp();
        let transient = (velocity - limit) * dt;
        self.value = goal + (delta + transient) * decay;
        self.velocity = (velocity - OMEGA * transient) * decay;
        if (self.value - goal).abs() < 1e-7 {
            self.value = goal;
            self.velocity = 0.0;
        }
        self.value
    }

    /// 在输出坐标中同步推进偏移与倍率，使静止点击点沿直线入镜。快速跨屏时仅补足指针可见所需的位移。
    fn pan(&mut self, focus: f64, cursor: Option<f64>, goal_zoom: f64, zoom: f64, dt: f64) -> f64 {
        let goal = (focus * goal_zoom - 0.5).clamp(0.0, goal_zoom - 1.0);
        let mut offset = self.advance(goal, dt);
        if let Some(position) = cursor {
            let screen = position * zoom;
            offset = offset.clamp(screen - 1.0 + CURSOR_INSET, screen - CURSOR_INSET);
        }
        self.value = offset.clamp(0.0, zoom - 1.0);
        (self.value + 0.5) / zoom
    }
}

/// 按目标取景框的尺寸设置各轴缓冲区。指针折返时，先穿过缓冲区才会把镜头拉回。
fn follow_axis(focus: f64, cursor: f64, zoom: f64) -> f64 {
    let half = 0.5 / zoom;
    let radius = FOLLOW_RADIUS / zoom;
    focus.clamp(cursor - radius, cursor + radius).clamp(half, 1.0 - half)
}

impl AutoZoomCamera {
    /// 推进实时镜头，即使录制窗口外有鼠标活动也保持当前合法构图。
    pub fn step(
        &mut self,
        dt_secs: f64,
        now_ms: u64,
        cursor_local_x: f64,
        cursor_local_y: f64,
    ) -> ClampedViewport {
        self.ripples.retain(|r| now_ms.saturating_sub(r.started_ms) <= 420);
        let goal_zoom = if self.live_status(now_ms).is_following {
            self.target_zoom_scale
        } else {
            self.close_active_segment(self.focus_until_ms);
            1.0
        };
        let cursor = self.local_cursor(cursor_local_x, cursor_local_y);
        self.advance_motion(dt_secs, goal_zoom, cursor)
    }

    /// 仅按用户指定的时间轴焦点和倍率推进，支持没有鼠标轨迹的旧脚本。
    pub fn step_with_script(
        &mut self,
        dt_secs: f64,
        now_ms: u64,
        segments: &[ZoomTimelineSegment],
    ) -> ClampedViewport {
        self.advance_script(dt_secs, now_ms, segments, None)
    }

    /// 全景原片保留了相对于录制区域的指针坐标。内置跟鼠片段可借此重建轨迹，自定焦点仍按脚本执行。
    pub fn step_with_script_and_cursor(
        &mut self,
        dt_secs: f64,
        now_ms: u64,
        segments: &[ZoomTimelineSegment],
        cursor_local_x: f64,
        cursor_local_y: f64,
    ) -> ClampedViewport {
        let cursor = self.local_cursor(cursor_local_x, cursor_local_y);
        self.advance_script(dt_secs, now_ms, segments, cursor)
    }

    /// 只在进入片段时读取初始构图。Alt+Z 的首帧与焦点不符时，优先尊重手动指定的位置。
    fn advance_script(
        &mut self,
        dt_secs: f64,
        now_ms: u64,
        segments: &[ZoomTimelineSegment],
        cursor: Option<(f64, f64)>,
    ) -> ClampedViewport {
        let active = segments.iter().rev().find(|segment| {
            segment.enabled && now_ms >= segment.start_ms && now_ms <= segment.end_ms
        });
        let goal_zoom = if let Some(segment) = active {
            let key = (segment.id, segment.start_ms);
            let focus = (
                f64::from(segment.focus_x_norm.min(10_000)) / 10_000.0,
                f64::from(segment.focus_y_norm.min(10_000)) / 10_000.0,
            );
            if self.script_segment != Some(key) {
                self.script_segment = Some(key);
                self.focus = focus;
                self.script_follow_cursor = segment.trigger_source == "点击聚焦"
                    || (segment.trigger_source == "Alt+Z 手动锁定" && cursor.is_some_and(|(x, y)| {
                        // 全景原片的宽高向下对齐到偶数，另有万分比焦点量化误差。
                        (x - focus.0).abs() * f64::from(self.region_w) <= 1.5
                            && (y - focus.1).abs() * f64::from(self.region_h) <= 1.5
                    }));
            }
            f64::from(segment.zoom_x100.clamp(100, 250)) / 100.0
        } else {
            self.script_segment = None;
            1.0
        };
        self.advance_motion(dt_secs, goal_zoom, cursor.filter(|_| self.script_follow_cursor))
    }

    /// 同一时间步长驱动三个自由度。归一化投影为 screen = source × zoom − pan，最后统一钳制采样窗口。
    fn advance_motion(&mut self, dt_secs: f64, goal_zoom: f64, cursor: Option<(f64, f64)>) -> ClampedViewport {
        let dt = if dt_secs.is_finite() { dt_secs.clamp(0.001, 0.1) } else { 1.0 / 30.0 };
        if let Some((x, y)) = cursor {
            self.focus.0 = follow_axis(self.focus.0, x, goal_zoom);
            self.focus.1 = follow_axis(self.focus.1, y, goal_zoom);
        }
        let zoom = self.zoom.advance(goal_zoom, dt);
        let x = self.pan_x.pan(self.focus.0, cursor.map(|p| p.0), goal_zoom, zoom, dt);
        let y = self.pan_y.pan(self.focus.1, cursor.map(|p| p.1), goal_zoom, zoom, dt);
        clamp_viewport_inside_region(
            self.region_w,
            self.region_h,
            x * f64::from(self.region_w),
            y * f64::from(self.region_h),
            zoom,
        )
    }
}
