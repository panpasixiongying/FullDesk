//! 远程会话「灵感工坊」舞台特效与画布光学滤镜引擎（Stage FX & Visual Lens）：
//! - **聚光灯演示（Spotlight）**：四象限无阻断柔暗遮罩 + 发光聚焦框，实时跟随指针高亮讲解区域；
//! - **霓虹激光笔拖尾（Laser Pointer）**：三色电光尾迹，900ms 自动渐隐消散、无需清屏；
//! - **点击波纹涟漪（Click Pulse）**：左/右/中键分色扩散脉冲环，录屏与远程教学一眼看清点按动作；
//! - **实时按键弹幕 HUD（Keystroke Overlay）**：画布底部磨砂胶囊实时展示快捷键组合（默认开启隐私护栏，仅显示组合键/功能键，防泄露密码明文）；
//! - **画布光学滤镜（Visual Lens）**：原彩 / 深夜暖光护眼 / 极客暗黑调暗 / 高对比可读 / 水墨专注 5 档零损耗切换；
//! - **像素坐标放大镜准星（Pixel Loupe）**：实时叠加精确远端物理坐标 `(X, Y)` 与缩放倍率读数。

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use gpui_kit::{
    AnyElement, Context, FontWeight, Hsla, Keystroke, MouseButton, SharedString, div, prelude::*,
    px,
};

use crate::{
    session::{
        RemoteSessionView,
        video_canvas::{ScaleMode, ViewportGeometry},
    },
    theme::ThemeTokens,
};

/// 激光笔单点拖尾留存时长。
pub const LASER_TRAIL_TTL: Duration = Duration::from_millis(900);
/// 激光笔最大采样点数（含高速扫动自动微插值点，形成丝滑连贯霓虹光带且内存严格 O(1)）。
pub const MAX_LASER_TRAIL_POINTS: usize = 44;
/// 点击波纹扩散总时长。
pub const CLICK_RIPPLE_TTL: Duration = Duration::from_millis(420);
/// 实时按键胶囊展示总时长。
pub const KEYSTROKE_HUD_TTL: Duration = Duration::from_millis(1850);
/// 动画帧步进间隔（约 60fps，仅在存在活跃拖尾/波纹/弹幕时运行，空闲 0 CPU）。
pub const STAGE_FX_FRAME_INTERVAL: Duration = Duration::from_millis(16);

/// 聚光灯聚焦窗口半径档位。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SpotlightRadius {
    Compact,
    #[default]
    Medium,
    Wide,
}

impl SpotlightRadius {
    pub const fn half_width_px(self) -> f32 {
        match self {
            Self::Compact => 120.0,
            Self::Medium => 185.0,
            Self::Wide => 260.0,
        }
    }

    pub const fn half_height_px(self) -> f32 {
        match self {
            Self::Compact => 84.0,
            Self::Medium => 126.0,
            Self::Wide => 176.0,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Compact => "小窗",
            Self::Medium => "中窗",
            Self::Wide => "宽窗",
        }
    }

    pub const fn cycle(self) -> Self {
        match self {
            Self::Compact => Self::Medium,
            Self::Medium => Self::Wide,
            Self::Wide => Self::Compact,
        }
    }
}

/// 激光笔霓虹配色。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LaserColor {
    #[default]
    ElectricCyan,
    SolarGold,
    LavaOrange,
}

impl LaserColor {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ElectricCyan => "电光青",
            Self::SolarGold => "流光金",
            Self::LavaOrange => "熔岩橙",
        }
    }

    pub const fn cycle(self) -> Self {
        match self {
            Self::ElectricCyan => Self::SolarGold,
            Self::SolarGold => Self::LavaOrange,
            Self::LavaOrange => Self::ElectricCyan,
        }
    }

    pub fn hsla(self, alpha: f32) -> Hsla {
        match self {
            Self::ElectricCyan => Hsla {
                h: 0.53,
                s: 1.0,
                l: 0.56,
                a: alpha,
            },
            Self::SolarGold => Hsla {
                h: 0.12,
                s: 1.0,
                l: 0.58,
                a: alpha,
            },
            Self::LavaOrange => Hsla {
                h: 0.03,
                s: 0.96,
                l: 0.58,
                a: alpha,
            },
        }
    }
}

/// 画布光学滤镜模式（零解码开销叠加，适配深夜值班与高对比读代码）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VisualLensMode {
    #[default]
    Standard,
    NightWarm,
    DarkDim,
    HighContrast,
    InkFocus,
}

impl VisualLensMode {
    pub const ALL: [Self; 5] = [
        Self::Standard,
        Self::NightWarm,
        Self::DarkDim,
        Self::HighContrast,
        Self::InkFocus,
    ];

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Standard => "原彩",
            Self::NightWarm => "暖光护眼",
            Self::DarkDim => "暗黑调暗",
            Self::HighContrast => "高对比",
            Self::InkFocus => "水墨专注",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Standard => "原始色彩输出（零叠加）",
            Self::NightWarm => "过滤冷蓝光，深夜远控更护眼",
            Self::DarkDim => "柔和压暗纯白远端窗口，防刺眼",
            Self::HighContrast => "四周轻暗角聚焦，突出中心代码区",
            Self::InkFocus => "冷灰低饱和专注滤镜，减少视觉干扰",
        }
    }
}

/// 触发点击波纹的鼠标按键分类。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClickButtonKind {
    Left,
    Right,
    Middle,
}

impl ClickButtonKind {
    pub fn from_gpui(button: MouseButton) -> Option<Self> {
        match button {
            MouseButton::Left => Some(Self::Left),
            MouseButton::Right => Some(Self::Right),
            MouseButton::Middle => Some(Self::Middle),
            _ => None,
        }
    }

    pub fn ring_color(self, alpha: f32) -> Hsla {
        match self {
            Self::Left => Hsla {
                h: 0.58,
                s: 0.96,
                l: 0.58,
                a: alpha,
            },
            Self::Right => Hsla {
                h: 0.03,
                s: 0.95,
                l: 0.60,
                a: alpha,
            },
            Self::Middle => Hsla {
                h: 0.12,
                s: 0.98,
                l: 0.58,
                a: alpha,
            },
        }
    }

    pub const fn tag(self) -> &'static str {
        match self {
            Self::Left => "L",
            Self::Right => "R",
            Self::Middle => "M",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LaserPoint {
    pub x: f32,
    pub y: f32,
    pub at: Instant,
}

#[derive(Clone, Copy, Debug)]
pub struct ClickRipple {
    pub x: f32,
    pub y: f32,
    pub button: ClickButtonKind,
    pub at: Instant,
}

#[derive(Clone, Debug)]
pub struct KeystrokeBadge {
    pub label: String,
    pub at: Instant,
}

/// 会话级舞台特效与光学滤镜状态机（纯状态与数学逻辑可脱离窗口直接单测）。
#[derive(Clone, Debug)]
pub struct StageFxState {
    pub spotlight_enabled: bool,
    pub spotlight_radius: SpotlightRadius,
    pub laser_enabled: bool,
    pub laser_color: LaserColor,
    pub click_ripples_enabled: bool,
    pub keystroke_hud_enabled: bool,
    /// 默认仅展示含修饰键的组合快捷键与导航/功能键，避免远端输入密码或聊天明文时出现在录屏弹幕中。
    pub keystroke_shortcuts_only: bool,
    pub visual_lens: VisualLensMode,
    pub pixel_loupe_enabled: bool,
    pub laser_trail: VecDeque<LaserPoint>,
    pub ripples: Vec<ClickRipple>,
    pub keystrokes: VecDeque<KeystrokeBadge>,
    pub(crate) animating: bool,
}

impl Default for StageFxState {
    fn default() -> Self {
        Self {
            spotlight_enabled: false,
            spotlight_radius: SpotlightRadius::Medium,
            laser_enabled: false,
            laser_color: LaserColor::ElectricCyan,
            click_ripples_enabled: false,
            keystroke_hud_enabled: false,
            keystroke_shortcuts_only: true,
            visual_lens: VisualLensMode::Standard,
            pixel_loupe_enabled: false,
            laser_trail: VecDeque::with_capacity(MAX_LASER_TRAIL_POINTS),
            ripples: Vec::new(),
            keystrokes: VecDeque::with_capacity(4),
            animating: false,
        }
    }
}

impl StageFxState {
    /// 判断当前是否开启了任意一项演示特效、放大镜或光学滤镜。
    pub fn has_any_active(&self) -> bool {
        self.spotlight_enabled
            || self.laser_enabled
            || self.click_ripples_enabled
            || self.keystroke_hud_enabled
            || self.pixel_loupe_enabled
            || self.visual_lens != VisualLensMode::Standard
    }

    /// 判断当前是否存在尚未消散的瞬态动效（用于控制 60fps 动画协程按需启停）。
    pub fn has_live_animations(&self) -> bool {
        !self.laser_trail.is_empty() || !self.ripples.is_empty() || !self.keystrokes.is_empty()
    }

    /// 鼠标移动时更新激光笔拖尾（高速扫动自动线性微插值，形成无断层丝滑霓虹光带）并返回是否需要重绘特效层。
    pub fn on_pointer_move(&mut self, x: f32, y: f32, now: Instant) -> bool {
        let mut needs_redraw = self.spotlight_enabled || self.pixel_loupe_enabled;
        if self.laser_enabled {
            let prev = self.laser_trail.back().copied();
            let dist_sq = prev
                .map(|last| {
                    let dx = x - last.x;
                    let dy = y - last.y;
                    dx * dx + dy * dy
                })
                .unwrap_or(f32::INFINITY);
            if dist_sq >= 36.0 {
                if let Some(last) = prev
                    && dist_sq > 196.0
                {
                    let dist = dist_sq.sqrt();
                    let steps = ((dist / 12.0).floor() as usize).clamp(1, 3);
                    for s in 1..=steps {
                        let t = (s as f32) / ((steps + 1) as f32);
                        if self.laser_trail.len() >= MAX_LASER_TRAIL_POINTS {
                            self.laser_trail.pop_front();
                        }
                        self.laser_trail.push_back(LaserPoint {
                            x: last.x + (x - last.x) * t,
                            y: last.y + (y - last.y) * t,
                            at: now,
                        });
                    }
                }
                if self.laser_trail.len() >= MAX_LASER_TRAIL_POINTS {
                    self.laser_trail.pop_front();
                }
                self.laser_trail.push_back(LaserPoint { x, y, at: now });
            }
            needs_redraw = true;
        }
        needs_redraw
    }

    /// 鼠标按下时记录一次分色点击脉冲波纹。
    pub fn on_mouse_click(
        &mut self,
        x: f32,
        y: f32,
        button: ClickButtonKind,
        now: Instant,
    ) -> bool {
        if !self.click_ripples_enabled {
            return false;
        }
        if self.ripples.len() >= 12 {
            self.ripples.remove(0);
        }
        self.ripples.push(ClickRipple { x, y, button, at: now });
        true
    }

    /// 键盘按下时生成合规脱敏的按键弹幕胶囊。
    pub fn on_keystroke(&mut self, keystroke: &Keystroke, now: Instant) -> bool {
        if !self.keystroke_hud_enabled {
            return false;
        }
        let Some(label) = format_keystroke_badge(keystroke, self.keystroke_shortcuts_only) else {
            return false;
        };
        if self.keystrokes.len() >= 4 {
            self.keystrokes.pop_front();
        }
        self.keystrokes.push_back(KeystrokeBadge { label, at: now });
        true
    }

    /// 清理已过期的拖尾、波纹与按键胶囊；返回是否仍有存活动画需要继续下一帧。
    pub fn prune_expired(&mut self, now: Instant) -> bool {
        while let Some(front) = self.laser_trail.front() {
            if now.saturating_duration_since(front.at) >= LASER_TRAIL_TTL {
                self.laser_trail.pop_front();
            } else {
                break;
            }
        }
        self.ripples
            .retain(|r| now.saturating_duration_since(r.at) < CLICK_RIPPLE_TTL);
        while let Some(front) = self.keystrokes.front() {
            if now.saturating_duration_since(front.at) >= KEYSTROKE_HUD_TTL {
                self.keystrokes.pop_front();
            } else {
                break;
            }
        }
        self.has_live_animations()
    }

    /// 一键关闭全部特效与滤镜并清空暂态缓冲。
    pub fn reset_all(&mut self) {
        self.spotlight_enabled = false;
        self.laser_enabled = false;
        self.click_ripples_enabled = false;
        self.keystroke_hud_enabled = false;
        self.pixel_loupe_enabled = false;
        self.visual_lens = VisualLensMode::Standard;
        self.laser_trail.clear();
        self.ripples.clear();
        self.keystrokes.clear();
    }
}

/// 将单次按键格式化为易读胶囊文本；当 `shortcuts_only == true` 时自动过滤普通字母/数字打字，
/// 防止远程输入密码或敏感文本时暴露在演示弹幕中。
pub fn format_keystroke_badge(keystroke: &Keystroke, shortcuts_only: bool) -> Option<String> {
    let raw = keystroke.key.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "control" | "ctrl" | "shift" | "alt" | "meta" | "super" | "platform" | "os"
    ) {
        return None;
    }

    let m = keystroke.modifiers;
    let has_combo_mod = m.control || m.alt || m.platform;
    let pretty_key = match lower.as_str() {
        "escape" | "esc" => "Esc",
        "enter" | "return" => "Enter",
        "tab" => "Tab",
        "backspace" => "Backspace",
        "delete" => "Del",
        "space" | " " => "Space",
        "up" | "arrowup" => "↑",
        "down" | "arrowdown" => "↓",
        "left" | "arrowleft" => "←",
        "right" | "arrowright" => "→",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PgUp",
        "pagedown" => "PgDn",
        _ => "",
    };
    let is_function_key = lower.starts_with('f')
        && lower.len() <= 3
        && lower[1..].chars().all(|c| c.is_ascii_digit());
    let is_special = !pretty_key.is_empty() || is_function_key;

    if shortcuts_only && !has_combo_mod && !is_special {
        return None;
    }

    let mut parts: Vec<String> = Vec::with_capacity(5);
    if m.control {
        parts.push("Ctrl".to_owned());
    }
    if m.alt {
        parts.push("Alt".to_owned());
    }
    if m.platform {
        parts.push("Win".to_owned());
    }
    if m.shift {
        parts.push("Shift".to_owned());
    }
    if !pretty_key.is_empty() {
        parts.push(pretty_key.to_owned());
    } else if is_function_key {
        parts.push(lower.to_ascii_uppercase());
    } else {
        parts.push(raw.to_ascii_uppercase());
    }
    Some(parts.join(" + "))
}

impl RemoteSessionView {
    /// 按需启动 60fps 舞台特效动画刷新协程（激光笔/波纹/弹幕归零后自动退出，空闲 0 唤醒）。
    pub(crate) fn ensure_stage_fx_animation(&mut self, cx: &mut Context<Self>) {
        if self.stage_fx.animating || !self.stage_fx.has_live_animations() {
            return;
        }
        self.stage_fx.animating = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(STAGE_FX_FRAME_INTERVAL)
                    .await;
                let mut keep_going = false;
                let res = this.update(cx, |view, cx| {
                    keep_going = view.stage_fx.prune_expired(Instant::now());
                    if !keep_going {
                        view.stage_fx.animating = false;
                    }
                    cx.notify();
                });
                if res.is_err() || !keep_going {
                    break;
                }
            }
        })
        .detach();
    }
}

/// 渲染零遮挡的舞台特效与画布滤镜叠加层（置于视频画布之上、白板与顶栏浮层之下）。
pub(crate) fn render_stage_fx_overlay(
    view: &RemoteSessionView,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> Option<AnyElement> {
    let fx = &view.stage_fx;
    if !fx.has_any_active() && !fx.has_live_animations() {
        return None;
    }
    let bounds = view.canvas_bounds?;
    let vw = f32::from(bounds.size.width).max(1.0);
    let vh = f32::from(bounds.size.height).max(1.0);
    let now = Instant::now();

    let mut root = div().absolute().inset_0().overflow_hidden();

    // 1. 画布光学滤镜（零阻断纯色/轻暗角叠加）。
    match fx.visual_lens {
        VisualLensMode::Standard => {}
        VisualLensMode::NightWarm => {
            root = root.child(div().absolute().inset_0().bg(Hsla {
                h: 0.09,
                s: 0.92,
                l: 0.50,
                a: 0.14,
            }));
        }
        VisualLensMode::DarkDim => {
            root = root.child(div().absolute().inset_0().bg(Hsla {
                h: 0.62,
                s: 0.25,
                l: 0.04,
                a: 0.24,
            }));
        }
        VisualLensMode::HighContrast => {
            let edge = Hsla {
                h: 0.60,
                s: 0.30,
                l: 0.03,
                a: 0.28,
            };
            root = root
                .child(div().absolute().top_0().left_0().right_0().h(px(28.0)).bg(edge))
                .child(div().absolute().bottom_0().left_0().right_0().h(px(28.0)).bg(edge))
                .child(div().absolute().top(px(28.0)).bottom(px(28.0)).left_0().w(px(28.0)).bg(edge))
                .child(div().absolute().top(px(28.0)).bottom(px(28.0)).right_0().w(px(28.0)).bg(edge));
        }
        VisualLensMode::InkFocus => {
            root = root.child(div().absolute().inset_0().bg(Hsla {
                h: 0.58,
                s: 0.08,
                l: 0.42,
                a: 0.20,
            }));
        }
    }

    // 2. 聚光灯演示模式（四象限柔和暗幕 + 发光聚焦框）。
    if fx.spotlight_enabled
        && let Some((mx, my)) = view.local_pointer_canvas
    {
        let hw = fx.spotlight_radius.half_width_px();
        let hh = fx.spotlight_radius.half_height_px();
        let x0 = (mx - hw).clamp(0.0, vw);
        let y0 = (my - hh).clamp(0.0, vh);
        let x1 = (mx + hw).clamp(x0, vw);
        let y1 = (my + hh).clamp(y0, vh);
        let shade = Hsla {
            h: 0.62,
            s: 0.35,
            l: 0.04,
            a: 0.58,
        };
        let glow_border = fx.laser_color.hsla(0.85);
        let outer_halo = fx.laser_color.hsla(0.26);
        let box_w = (x1 - x0).max(2.0);
        let box_h = (y1 - y0).max(2.0);
        let tick = 18.0_f32.min(box_w * 0.25).min(box_h * 0.25);

        root = root
            .child(div().absolute().top_0().left_0().w(px(vw)).h(px(y0)).bg(shade))
            .child(
                div()
                    .absolute()
                    .top(px(y1))
                    .left_0()
                    .w(px(vw))
                    .h(px((vh - y1).max(0.0)))
                    .bg(shade),
            )
            .child(
                div()
                    .absolute()
                    .top(px(y0))
                    .left_0()
                    .w(px(x0))
                    .h(px((y1 - y0).max(0.0)))
                    .bg(shade),
            )
            .child(
                div()
                    .absolute()
                    .top(px(y0))
                    .left(px(x1))
                    .w(px((vw - x1).max(0.0)))
                    .h(px((y1 - y0).max(0.0)))
                    .bg(shade),
            )
            // 外环柔光边框 + FullDesk 标志性四角光学取景器 L 形角标
            .child(
                div()
                    .absolute()
                    .left(px((x0 - 3.0).max(0.0)))
                    .top(px((y0 - 3.0).max(0.0)))
                    .w(px(box_w + 6.0))
                    .h(px(box_h + 6.0))
                    .rounded(px(12.0))
                    .border_2()
                    .border_color(outer_halo),
            )
            .child(
                div()
                    .absolute()
                    .left(px(x0))
                    .top(px(y0))
                    .w(px(box_w))
                    .h(px(box_h))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(glow_border),
            )
            .child(div().absolute().left(px(x0)).top(px(y0)).w(px(tick)).h(px(3.0)).bg(glow_border))
            .child(div().absolute().left(px(x0)).top(px(y0)).w(px(3.0)).h(px(tick)).bg(glow_border))
            .child(div().absolute().left(px((x1 - tick).max(0.0))).top(px(y0)).w(px(tick)).h(px(3.0)).bg(glow_border))
            .child(div().absolute().left(px((x1 - 3.0).max(0.0))).top(px(y0)).w(px(3.0)).h(px(tick)).bg(glow_border))
            .child(div().absolute().left(px(x0)).top(px((y1 - 3.0).max(0.0))).w(px(tick)).h(px(3.0)).bg(glow_border))
            .child(div().absolute().left(px(x0)).top(px((y1 - tick).max(0.0))).w(px(3.0)).h(px(tick)).bg(glow_border))
            .child(div().absolute().left(px((x1 - tick).max(0.0))).top(px((y1 - 3.0).max(0.0))).w(px(tick)).h(px(3.0)).bg(glow_border))
            .child(div().absolute().left(px((x1 - 3.0).max(0.0))).top(px((y1 - tick).max(0.0))).w(px(3.0)).h(px(tick)).bg(glow_border));
    }

    // 3. 霓虹激光笔拖尾。
    if !fx.laser_trail.is_empty() {
        let ttl_secs = LASER_TRAIL_TTL.as_secs_f32();
        for pt in &fx.laser_trail {
            let age = now.saturating_duration_since(pt.at).as_secs_f32();
            let life = (1.0 - age / ttl_secs).clamp(0.0, 1.0);
            if life <= 0.02 {
                continue;
            }
            let core_d = 4.0 + 9.0 * life;
            let halo_d = 12.0 + 18.0 * life;
            let halo_alpha = 0.28 * life * life;
            let core_alpha = 0.92 * life;
            root = root
                .child(
                    div()
                        .absolute()
                        .left(px(pt.x - halo_d * 0.5))
                        .top(px(pt.y - halo_d * 0.5))
                        .w(px(halo_d))
                        .h(px(halo_d))
                        .rounded(px(halo_d * 0.5))
                        .bg(fx.laser_color.hsla(halo_alpha)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(pt.x - core_d * 0.5))
                        .top(px(pt.y - core_d * 0.5))
                        .w(px(core_d))
                        .h(px(core_d))
                        .rounded(px(core_d * 0.5))
                        .bg(fx.laser_color.hsla(core_alpha)),
                );
        }
    }

    // 4. 点击脉冲波纹涟漪。
    if !fx.ripples.is_empty() {
        let ttl_secs = CLICK_RIPPLE_TTL.as_secs_f32();
        for ripple in &fx.ripples {
            let age = now.saturating_duration_since(ripple.at).as_secs_f32();
            let p = (age / ttl_secs).clamp(0.0, 1.0);
            if p >= 1.0 {
                continue;
            }
            let ease = 1.0 - (1.0 - p).powi(3);
            let outer_d = 14.0 + 44.0 * ease;
            let inner_d = 8.0 + 22.0 * ease;
            let alpha = (1.0 - p).powi(2);
            root = root
                .child(
                    div()
                        .absolute()
                        .left(px(ripple.x - outer_d * 0.5))
                        .top(px(ripple.y - outer_d * 0.5))
                        .w(px(outer_d))
                        .h(px(outer_d))
                        .rounded(px(outer_d * 0.5))
                        .border_2()
                        .border_color(ripple.button.ring_color(alpha * 0.9)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(ripple.x - inner_d * 0.5))
                        .top(px(ripple.y - inner_d * 0.5))
                        .w(px(inner_d))
                        .h(px(inner_d))
                        .rounded(px(inner_d * 0.5))
                        .bg(ripple.button.ring_color(alpha * 0.24)),
                );
            if p < 0.55 {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(ripple.x + 14.0))
                        .top(px((ripple.y - 20.0).max(4.0)))
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(ripple.button.ring_color(alpha * 0.85))
                        .text_size(px(10.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(Hsla::white())
                        .child(ripple.button.tag()),
                );
            }
        }
    }

    // 5. 像素坐标放大镜准星 HUD。
    if fx.pixel_loupe_enabled
        && let Some((mx, my)) = view.local_pointer_canvas
    {
        let res = view.effective_resolution();
        let geom = ViewportGeometry::new_with_scale_factor(
            vw,
            vh,
            res.0,
            res.1,
            view.scale_mode,
            view.window_scale_factor,
        );
        let geom = if view.scale_mode == ScaleMode::NativeOneToOne {
            geom.with_native_scroll(view.native_scroll)
        } else {
            geom
        };
        let (ix, iy, img_w, img_h) = geom.image_bounds();
        let coord_text = if img_w > 0.0
            && img_h > 0.0
            && mx >= ix
            && mx <= ix + img_w
            && my >= iy
            && my <= iy + img_h
        {
            let rx = (((mx - ix) / img_w).clamp(0.0, 1.0) * (res.0.saturating_sub(1) as f32))
                .round() as u32;
            let ry = (((my - iy) / img_h).clamp(0.0, 1.0) * (res.1.saturating_sub(1) as f32))
                .round() as u32;
            let zoom_pct = if res.0 > 0 {
                ((img_w * view.window_scale_factor) / (res.0 as f32) * 100.0).round() as u32
            } else {
                100
            };
            format!("X:{rx}  Y:{ry} · {}×{} · {zoom_pct}%", res.0, res.1)
        } else {
            format!("画布外 · {}×{}", res.0, res.1)
        };
        let reticle = Hsla {
            h: 0.53,
            s: 1.0,
            l: 0.62,
            a: 0.85,
        };
        let pill_x = if mx + 220.0 < vw {
            mx + 18.0
        } else {
            (mx - 216.0).max(8.0)
        };
        let pill_y = if my + 48.0 < vh {
            my + 18.0
        } else {
            (my - 38.0).max(8.0)
        };
        root = root
            .child(
                div()
                    .absolute()
                    .left(px((mx - 22.0).max(0.0)))
                    .top(px(my))
                    .w(px(16.0))
                    .h(px(1.0))
                    .bg(reticle),
            )
            .child(
                div()
                    .absolute()
                    .left(px(mx + 6.0))
                    .top(px(my))
                    .w(px(16.0))
                    .h(px(1.0))
                    .bg(reticle),
            )
            .child(
                div()
                    .absolute()
                    .left(px(mx))
                    .top(px((my - 22.0).max(0.0)))
                    .w(px(1.0))
                    .h(px(16.0))
                    .bg(reticle),
            )
            .child(
                div()
                    .absolute()
                    .left(px(mx))
                    .top(px(my + 6.0))
                    .w(px(1.0))
                    .h(px(16.0))
                    .bg(reticle),
            )
            .child(
                div()
                    .absolute()
                    .left(px(pill_x))
                    .top(px(pill_y))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(7.0))
                    .bg(Hsla {
                        h: 0.62,
                        s: 0.30,
                        l: 0.08,
                        a: 0.88,
                    })
                    .border_1()
                    .border_color(reticle)
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(Hsla::white())
                    .child(SharedString::from(coord_text)),
            );
    }

    // 6. 实时按键弹幕胶囊 HUD（画布底部居中）。
    if fx.keystroke_hud_enabled && !fx.keystrokes.is_empty() {
        let ttl_secs = KEYSTROKE_HUD_TTL.as_secs_f32();
        let mut strip = div()
            .absolute()
            .bottom(px(58.0))
            .left_0()
            .right_0()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.0));
        for badge in &fx.keystrokes {
            let age = now.saturating_duration_since(badge.at).as_secs_f32();
            let remain = (1.0 - age / ttl_secs).clamp(0.0, 1.0);
            let alpha = (remain * 2.2).min(1.0);
            strip = strip.child(
                div()
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(9.0))
                    .bg(Hsla {
                        h: 0.62,
                        s: 0.28,
                        l: 0.10,
                        a: 0.86 * alpha,
                    })
                    .border_1()
                    .border_color(Hsla {
                        h: 0.54,
                        s: 0.88,
                        l: 0.62,
                        a: 0.72 * alpha,
                    })
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Hsla {
                        h: 0.0,
                        s: 0.0,
                        l: 1.0,
                        a: alpha,
                    })
                    .child(SharedString::from(badge.label.clone())),
            );
        }
        root = root.child(strip);
    }

    // 7. 激活特效迷你悬浮调控条（仅开启特效时出现于右上角，支持一键换色/调聚光灯尺寸/关闭全部）。
    if fx.has_any_active() {
        let mut pill = div()
            .id("stage-fx-active-pill")
            .absolute()
            .top(px(10.0))
            .right(px(12.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(9.0))
            .py(px(4.0))
            .rounded(px(999.0))
            .bg(Hsla {
                h: 0.62,
                s: 0.28,
                l: 0.10,
                a: 0.82,
            })
            .border_1()
            .border_color(theme.border_strong)
            .text_size(px(11.0))
            .text_color(Hsla::white())
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(fx.laser_color.hsla(1.0))
                    .child("✦ 演示特效"),
            );

        if fx.spotlight_enabled {
            let size_label = format!("聚光:{}", fx.spotlight_radius.label());
            pill = pill.child(
                div()
                    .id("stage-fx-pill-spotlight-size")
                    .cursor_pointer()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(5.0))
                    .bg(Hsla {
                        h: 0.0,
                        s: 0.0,
                        l: 1.0,
                        a: 0.12,
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            view.stage_fx.spotlight_radius = view.stage_fx.spotlight_radius.cycle();
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .child(SharedString::from(size_label)),
            );
        }

        if fx.laser_enabled {
            let color_label = format!("激光:{}", fx.laser_color.label());
            pill = pill.child(
                div()
                    .id("stage-fx-pill-laser-color")
                    .cursor_pointer()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(5.0))
                    .bg(fx.laser_color.hsla(0.24))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            view.stage_fx.laser_color = view.stage_fx.laser_color.cycle();
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .child(SharedString::from(color_label)),
            );
        }

        if fx.keystroke_hud_enabled {
            let mode_label = if fx.keystroke_shortcuts_only {
                "弹幕:仅快捷键"
            } else {
                "弹幕:全按键"
            };
            pill = pill.child(
                div()
                    .id("stage-fx-pill-keystroke-privacy")
                    .cursor_pointer()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(5.0))
                    .bg(Hsla {
                        h: 0.0,
                        s: 0.0,
                        l: 1.0,
                        a: 0.12,
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            view.stage_fx.keystroke_shortcuts_only =
                                !view.stage_fx.keystroke_shortcuts_only;
                            view.show_banner_note(
                                if view.stage_fx.keystroke_shortcuts_only {
                                    "按键弹幕已切为「隐私脱敏（仅快捷键）」"
                                } else {
                                    "按键弹幕已切为「全按键显示（适合录代码/终端教学）」"
                                },
                                cx,
                            );
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .child(mode_label),
            );
        }

        if fx.visual_lens != VisualLensMode::Standard {
            pill = pill.child(
                div()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(5.0))
                    .bg(Hsla {
                        h: 0.09,
                        s: 0.85,
                        l: 0.55,
                        a: 0.22,
                    })
                    .child(fx.visual_lens.short_label()),
            );
        }

        pill = pill.child(
            div()
                .id("stage-fx-pill-clear-all")
                .cursor_pointer()
                .px(px(6.0))
                .py(px(1.0))
                .rounded(px(5.0))
                .bg(Hsla {
                    h: 0.0,
                    s: 0.78,
                    l: 0.56,
                    a: 0.26,
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        view.stage_fx.reset_all();
                        view.show_banner_note("已关闭全部演示特效与滤镜", cx);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .child("✕ 关闭"),
        );

        root = root.child(pill);
    }

    Some(root.into_any_element())
}
