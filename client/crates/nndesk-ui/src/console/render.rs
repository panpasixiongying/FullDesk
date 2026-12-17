//! 主控制台根视图 `Render` 实现：组装标题栏、固定侧栏、主内容区、文件/端口抽屉、模态框与底部轻提示。
//!
//! 拆离自 `console/mod.rs` 以保持单文件 `<500` 行高内聚。
//!
//! @author kongweiguang

use gpui_kit::{Context, IntoElement, KeyDownEvent, Render, Window, div, prelude::*, px};

use crate::{
    console::{
        ConsoleNav, MainConsoleView, NoticeKind, account_view, ai_agent_panel, ai_mcp_bar,
        controlled_view, device_detail, file_drawer, modals, quick_assist, screen_wall,
        settings_drivers_actions, settings_view, sidebar, titlebar, transport_center,
        tutorial_studio, update_panel,
    },
    theme::ThemeTokens,
};

impl Render for MainConsoleView {
    /// 组装无框极简标题栏、固定侧栏、主内容区、右侧文件传输抽屉、确认弹层与底部轻提示。
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.pending_root_focus {
            self.pending_root_focus = false;
            let target = self
                .app_return_focus
                .take()
                .unwrap_or_else(|| self.focus_handle.clone());
            window.focus(&target, cx);
        }
        if self.settings_ui_sync_dirty {
            self.settings_ui_sync_dirty = false;
            self.sync_settings_ui_with_window(window, cx);
        }
        if self.driver_selects_dirty {
            self.driver_selects_dirty = false;
            settings_drivers_actions::sync_driver_select_states(self, window, cx);
        }
        if self.pending_driver_silent_refresh {
            self.pending_driver_silent_refresh = false;
            settings_drivers_actions::trigger_silent_refresh_peripheral_drivers(self, window, cx);
        }
        let theme = ThemeTokens::current(window, cx);
        let start_theme =
            super::connection_surface::for_viewport(theme, window.viewport_size().height);
        let main_pane = match self.active_nav {
            ConsoleNav::Device(id) => device_detail::render_device_detail(self, id, start_theme, cx),
            ConsoleNav::BeingControlled => controlled_view::render(self, start_theme, cx),
            ConsoleNav::QuickAssist => quick_assist::render(self, start_theme, cx),
            ConsoleNav::ScreenWall => screen_wall::render(self, theme, cx),
            ConsoleNav::TransportCenter => transport_center::render(self, theme, cx),
            ConsoleNav::TutorialStudio => tutorial_studio::render(self, theme, cx),
            ConsoleNav::Account => account_view::render(self, theme, cx),
            ConsoleNav::Settings => settings_view::render(self, theme, cx),
        };

        div()
            .id("nndesk-console-window")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.foreground)
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                view.app_keys(event, window, cx);
            }))
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.to_ascii_lowercase();
                if key == "k" && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform) {
                    view.ai_agent_panel_open = !view.ai_agent_panel_open;
                    if view.ai_agent_panel_open && view.bridge.ai_agent_snapshot().phase.is_active() {
                        ai_agent_panel::ensure_ai_agent_poller(view, cx);
                    }
                    cx.notify();
                    cx.stop_propagation();
                    window.prevent_default();
                    return;
                }
                if matches!(key.as_str(), "escape" | "esc") {
                    if matches!(
                        view.active_modal,
                        Some(modals::ConsoleModal::QuickAppPicker { .. })
                    ) {
                        return;
                    }
                    let mut handled = false;
                    if view.ai_agent_panel_open {
                        if view.bridge.ai_agent_snapshot().phase.is_active() {
                            let _ = view.bridge.ai_agent_stop();
                        } else {
                            view.ai_agent_panel_open = false;
                        }
                        cx.notify();
                        handled = true;
                    } else if view.active_modal.is_some() {
                        view.close_modal(cx);
                        handled = true;
                    } else if view.confirming_cancel_transfer.take().is_some() {
                        cx.notify();
                        handled = true;
                    } else if view.file_drawer_open {
                        view.close_file_drawer(cx);
                        handled = true;
                    } else if view.device_menu_open || view.more_actions_open {
                        view.device_menu_open = false;
                        view.more_actions_open = false;
                        cx.notify();
                        handled = true;
                    } else if view.update_panel.is_open() {
                        view.dismiss_update_panel(cx);
                        handled = true;
                    }
                    if handled {
                        window.focus(&view.focus_handle, cx);
                        cx.stop_propagation();
                        window.prevent_default();
                    }
                }
            }))
            .child(titlebar::render(self, theme, window, cx))
            .when(self.host_service_status.needs_upgrade, |root| {
                let busy = self.host_service_busy.is_some();
                let reason = self
                    .host_service_status
                    .upgrade_reason
                    .clone()
                    .unwrap_or_else(|| {
                        "检测到后台服务 FullDesk-host 与当前主程序版本不一致，部分新功能可能无法生效"
                            .to_owned()
                    });
                root.child(
                    div()
                        .id("console-host-service-upgrade-banner")
                        .w_full()
                        .flex_shrink_0()
                        .px(px(14.0))
                        .py(px(6.0))
                        .bg(theme.warning.opacity(if theme.is_dark() { 0.16 } else { 0.12 }))
                        .border_b_1()
                        .border_color(theme.warning.opacity(0.45))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(theme.foreground)
                                .child(format!("⚠ {reason}")),
                        )
                        .child(
                            div()
                                .id("console-host-service-upgrade-btn")
                                .flex_shrink_0()
                                .px(px(10.0))
                                .py(px(3.0))
                                .rounded(px(5.0))
                                .bg(theme.warning)
                                .text_size(px(11.0))
                                .text_color(theme.foreground_on(theme.warning))
                                .cursor_pointer()
                                .when(!busy, |el| {
                                    el.on_click(cx.listener(|view, _, window, cx| {
                                        view.upgrade_host_service_async(window, cx);
                                    }))
                                })
                                .child(if busy {
                                    "正在热更新后台服务…"
                                } else {
                                    "一键热更新后台服务"
                                }),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .child(sidebar::render(self, theme, cx))
                    .child(main_pane),
            )
            .child(ai_mcp_bar::render(self, theme, cx))
            .when(self.ai_agent_panel_open, |root| {
                root.child(ai_agent_panel::render(self, theme, window, cx))
            })
            .when(self.file_drawer_open, |root| {
                root.child(file_drawer::render(self, theme, cx))
            })
            .when_some(update_panel::render(self, theme, cx), |root, panel| {
                root.child(panel)
            })
            .when_some(self.active_modal.clone(), |root, modal| {
                root.child(modals::render_console_modal(
                    self, &modal, theme, window, cx,
                ))
            })
            .when_some(self.notice.clone(), |root, notice| {
                let (icon, bg, fg, border) = match notice.kind {
                    NoticeKind::Success => (
                        gpui_kit::assets::IconName::CircleCheck,
                        theme.success_pill_bg,
                        theme.primary_foreground,
                        theme.success_pill_border,
                    ),
                    NoticeKind::Error => (
                        gpui_kit::assets::IconName::CircleAlert,
                        theme.danger,
                        theme.foreground_on(theme.danger),
                        theme.danger,
                    ),
                    NoticeKind::Info => (
                        gpui_kit::assets::IconName::Info,
                        theme.popup_surface,
                        theme.foreground,
                        theme.border_strong,
                    ),
                };
                let update_panel_visible = !self.file_drawer_open && self.update_panel.is_open();
                root.child(
                    div()
                        .absolute()
                        .bottom(px(ai_mcp_bar::BAR_HEIGHT) + theme.metrics.gap_sm)
                        .left(if update_panel_visible {
                            px(16.0)
                        } else {
                            px(0.0)
                        })
                        .right(if update_panel_visible {
                            // 右下角 360px 更新浮层展开时，将底部轻提示避让至左侧剩余安全区居中，防止 780px 窄窗叠压遮挡浮层按钮。
                            px(392.0)
                        } else {
                            px(0.0)
                        })
                        .flex()
                        .justify_center()
                        .child(crate::theme::ui_surface::toast_pill(
                            theme,
                            icon,
                            bg,
                            fg,
                            border,
                            notice.text,
                        )),
                )
            })
    }
}
