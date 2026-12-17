//! 远程会话快捷键速查浮层（Cheat Sheet）与演示/专注倒计时胶囊（Demo Countdown Timer）：
//! - 速查浮层按「会话操控 / 窗口多屏 / 灵感工坊特效」三栏展示全部本机适配快捷键，按 `Esc` 或点击遮罩秒收起；
//! - 演示倒计时胶囊支持 `5 分钟 / 15 分钟 / 25 分钟` 快速计时，最后 60 秒自动切换琥珀金提醒，到点柔光提示不打断远控。

use std::time::{Duration, Instant};

use gpui_kit::{
    AnyElement, Context, FontWeight, Hsla, MouseButton, SharedString, div, prelude::*, px,
};
use nndesk_domain::DeviceOs;

use crate::{
    session::{
        RemoteSessionView,
        input_bridge::{LocalShortcutAction, current_local_os, format_shortcut_for_os},
    },
    theme::ThemeTokens,
};

/// 演示/专注倒计时纯状态机（支持脱离窗口独立单测）。
#[derive(Clone, Debug, Default)]
pub struct DemoTimerState {
    pub deadline: Option<Instant>,
    pub total_secs: u64,
    pub(crate) ticking: bool,
}

impl DemoTimerState {
    /// 启动指定分钟数的倒计时。
    pub fn start_minutes(&mut self, minutes: u64, now: Instant) {
        let secs = minutes.max(1).saturating_mul(60);
        self.total_secs = secs;
        self.deadline = Some(now + Duration::from_secs(secs));
    }

    /// 延长指定分钟数。
    pub fn extend_minutes(&mut self, minutes: u64, now: Instant) {
        let add = Duration::from_secs(minutes.max(1).saturating_mul(60));
        let base = self
            .deadline
            .filter(|&dl| dl > now)
            .unwrap_or(now);
        self.deadline = Some(base + add);
        self.total_secs = self.total_secs.saturating_add(add.as_secs());
    }

    /// 停止并清空倒计时。
    pub fn stop(&mut self) {
        self.deadline = None;
        self.total_secs = 0;
        self.ticking = false;
    }

    /// 判断倒计时是否处于开启态（包含已到点待关闭状态）。
    pub fn is_active(&self) -> bool {
        self.deadline.is_some()
    }

    /// 计算剩余秒数（未开启返回 `None`，已到点返回 `Some(0)`）。
    pub fn remaining_secs(&self, now: Instant) -> Option<u64> {
        let dl = self.deadline?;
        Some(dl.saturating_duration_since(now).as_secs())
    }

    /// 是否进入最后 60 秒琥珀金提醒阶段。
    pub fn is_urgent(&self, now: Instant) -> bool {
        matches!(self.remaining_secs(now), Some(1..=60))
    }

    /// 是否已计时结束。
    pub fn is_expired(&self, now: Instant) -> bool {
        self.remaining_secs(now) == Some(0)
    }

    /// 格式化为 `MM:SS` 可读标签。
    pub fn format_mm_ss(&self, now: Instant) -> Option<String> {
        let rem = self.remaining_secs(now)?;
        let mins = rem / 60;
        let secs = rem % 60;
        Some(format!("{mins:02}:{secs:02}"))
    }
}

/// 生成按当前操作系统适配的快捷键速查分组数据（便于测试与 UI 共用）。
pub fn build_shortcut_cheatsheet_groups(
    os: DeviceOs,
) -> Vec<(&'static str, Vec<(&'static str, &'static str)>)> {
    let f = |a: LocalShortcutAction| format_shortcut_for_os(a, os);
    vec![
        (
            "会话与核心操控",
            vec![
                ("灵感工坊命令面板", f(LocalShortcutAction::ToggleCommandPalette)),
                ("快捷宏工坊与连招录制", f(LocalShortcutAction::ToggleMacroDeck)),
                ("打开 / 关闭控制中心", f(LocalShortcutAction::ToggleControlCenter)),
                ("打开远程持久化终端", f(LocalShortcutAction::OpenRemoteTerminal)),
                ("显示 / 隐藏性能监控浮窗", f(LocalShortcutAction::ToggleTelemetryHud)),
                ("锁定 / 解锁游戏相对鼠标", f(LocalShortcutAction::ToggleCursorMode)),
                ("切换只读观看模式", f(LocalShortcutAction::ToggleViewOnly)),
                ("安全发送 Ctrl+Alt+Del", f(LocalShortcutAction::SendCtrlAltDel)),
            ],
        ),
        (
            "窗口与多显示器",
            vec![
                ("切换独占全屏", f(LocalShortcutAction::ToggleFullscreen)),
                ("快速退出全屏", "双击 Esc"),
                ("显隐全屏顶部提示条", f(LocalShortcutAction::ToggleHideFullscreenStrip)),
                ("切换紧凑小窗悬浮", f(LocalShortcutAction::ToggleMiniWindow)),
                ("切换上一个远端显示器", f(LocalShortcutAction::PrevDisplay)),
                ("切换下一个远端显示器", f(LocalShortcutAction::NextDisplay)),
            ],
        ),
        (
            "灵感工坊 · 演示特效",
            vec![
                ("聚光灯演示模式", f(LocalShortcutAction::ToggleSpotlight)),
                ("霓虹激光笔拖尾", f(LocalShortcutAction::ToggleLaserPointer)),
                ("点击波纹 / 按键弹幕 / 像素准星", "命令面板或控制中心"),
                ("画布护眼 / 暗黑 / 高对比滤镜", "命令面板或控制中心"),
                ("演示倒计时 / 一键全套演示", "命令面板检索「演示 / 倒计时」"),
            ],
        ),
    ]
}

impl RemoteSessionView {
    /// 启动演示倒计时并开启 1 秒节拍刷新协程。
    pub(crate) fn start_demo_timer(&mut self, minutes: u64, cx: &mut Context<Self>) {
        self.demo_timer.start_minutes(minutes, Instant::now());
        self.show_banner_note(format!("已启动 {minutes} 分钟演示/专注倒计时"), cx);
        self.ensure_demo_timer_ticker(cx);
        cx.notify();
    }

    fn ensure_demo_timer_ticker(&mut self, cx: &mut Context<Self>) {
        if self.demo_timer.ticking || !self.demo_timer.is_active() {
            return;
        }
        self.demo_timer.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let mut keep = false;
                let res = this.update(cx, |view, cx| {
                    let now = Instant::now();
                    if view.demo_timer.is_active() {
                        keep = !view.demo_timer.is_expired(now);
                        if !keep {
                            view.demo_timer.ticking = false;
                        }
                        cx.notify();
                    } else {
                        view.demo_timer.ticking = false;
                    }
                });
                if res.is_err() || !keep {
                    break;
                }
            }
        })
        .detach();
    }
}

/// 渲染左上角极简演示倒计时悬浮胶囊（未启动时返回 `None`，零开销）。
pub(crate) fn render_demo_timer_pill(
    view: &RemoteSessionView,
    _theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> Option<AnyElement> {
    let now = Instant::now();
    let text = view.demo_timer.format_mm_ss(now)?;
    let expired = view.demo_timer.is_expired(now);
    let urgent = view.demo_timer.is_urgent(now);

    let accent = if expired {
        Hsla {
            h: 0.38,
            s: 0.85,
            l: 0.56,
            a: 1.0,
        }
    } else if urgent {
        Hsla {
            h: 0.10,
            s: 0.96,
            l: 0.58,
            a: 1.0,
        }
    } else {
        Hsla {
            h: 0.53,
            s: 0.95,
            l: 0.62,
            a: 1.0,
        }
    };

    let label = if expired {
        "⏱ 时间到 · 00:00".to_owned()
    } else {
        format!("⏱ {text}")
    };

    Some(
        div()
            .id("demo-timer-pill")
            .absolute()
            .top(px(10.0))
            .left(px(12.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(4.0))
            .rounded(px(999.0))
            .bg(Hsla {
                h: 0.62,
                s: 0.28,
                l: 0.10,
                a: 0.84,
            })
            .border_1()
            .border_color(accent)
            .text_size(px(11.0))
            .text_color(Hsla::white())
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_color(accent)
                    .child(SharedString::from(label)),
            )
            .child(
                div()
                    .id("demo-timer-add-5")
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
                            view.demo_timer.extend_minutes(5, Instant::now());
                            view.ensure_demo_timer_ticker(cx);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .child("+5分"),
            )
            .child(
                div()
                    .id("demo-timer-close")
                    .cursor_pointer()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(5.0))
                    .bg(Hsla {
                        h: 0.0,
                        s: 0.72,
                        l: 0.56,
                        a: 0.25,
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            view.demo_timer.stop();
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .child("✕"),
            )
            .into_any_element(),
    )
}

/// 渲染居中毛玻璃快捷键速查浮层。
pub(crate) fn render_shortcut_cheatsheet(
    _view: &RemoteSessionView,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    let groups = build_shortcut_cheatsheet_groups(current_local_os());
    let mut body = div().flex().flex_col().gap(px(12.0)).p(px(14.0));

    for (title, rows) in groups {
        let mut section = div()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.accent)
                    .child(title),
            );
        for (desc, key_label) in rows {
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .bg(theme.surface_subtle)
                    .child(
                        div()
                            .text_size(theme.text_xs)
                            .text_color(theme.foreground)
                            .child(desc),
                    )
                    .child(
                        div()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(px(10.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted)
                            .child(key_label),
                    ),
            );
        }
        body = body.child(section);
    }

    div()
        .id("shortcut-cheatsheet-backdrop")
        .absolute()
        .inset_0()
        .bg(Hsla {
            h: 0.62,
            s: 0.30,
            l: 0.04,
            a: 0.45,
        })
        .flex()
        .items_center()
        .justify_center()
        .px(px(16.0))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, _, window, cx| {
                view.shortcut_cheatsheet_open = false;
                view.restore_canvas_capture_state(window, cx);
                cx.stop_propagation();
            }),
        )
        .child(
            div()
                .id("shortcut-cheatsheet-card")
                .w(px(540.0))
                .max_w_full()
                .max_h(px(560.0))
                .overflow_y_scroll()
                .rounded(px(14.0))
                .bg(theme.popup_surface)
                .border_1()
                .border_color(theme.border_strong)
                .shadow_lg()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(14.0))
                        .py(px(10.0))
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_size(theme.text_sm)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("FullDesk 远控快捷键速查表"),
                        )
                        .child(
                            div()
                                .id("shortcut-cheatsheet-close")
                                .cursor_pointer()
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded(px(6.0))
                                .bg(theme.surface_subtle)
                                .text_size(px(11.0))
                                .text_color(theme.muted)
                                .hover(|s| s.bg(theme.hover).text_color(theme.foreground))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|view, _, window, cx| {
                                        view.shortcut_cheatsheet_open = false;
                                        view.restore_canvas_capture_state(window, cx);
                                        cx.stop_propagation();
                                    }),
                                )
                                .child("Esc 关闭"),
                        ),
                )
                .child(body),
        )
        .into_any_element()
}
