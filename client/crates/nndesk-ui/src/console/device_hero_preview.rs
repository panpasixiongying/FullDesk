//! 设备页双屏连接区，按在线、已有会话窗口和离线状态提供不同操作。
//!
//! @author kongweiguang

use gpui_kit::{
    Anchor, AnyElement, Context, FontWeight, MouseButton, Role, anchored,
    assets::IconName,
    component::{
        Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        tooltip::Tooltip,
    },
    deferred, div,
    prelude::*,
    px,
};
use nndesk_domain::{AccessMode, Device, DeviceOs, StreamProfile};

use crate::{
    console::{
        MainConsoleView, NoticeKind,
        connection_surface::connection_panel,
        device_detail::render_device_context_menu,
        device_grid::{device_codec_badge, device_path_badge},
        device_hero::render_command_status_pill,
    },
    theme::ThemeTokens,
};

/// 展示真实设备名和连接目标，主次操作与更多菜单位于左侧第二行。
pub(super) fn render_device_command_card(
    view: &MainConsoleView,
    device: &Device,
    online: bool,
    active_sessions: usize,
    default_profile: StreamProfile,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let device_id = device.id;
    let device_name = device.name.clone();
    let menu_device_name = device_name.clone();
    let has_session = active_sessions > 0;
    let has_wol = device.wol.is_some();
    let launching = view.session_launching_for == Some(device_id);
    let summary_line = format_device_command_summary(device, online, active_sessions);

    let cta_cluster = render_command_cta_cluster(
        CommandCtaSpec {
            device_id,
            device_name: menu_device_name,
            online,
            active_sessions,
            has_wol,
            launching,
            menu_open: view.device_menu_open,
            default_profile,
        },
        theme,
        cx,
    );

    connection_panel(theme, cx)
        .id("device-command-header-card")
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(14.0))
                .w(gpui_kit::relative(0.60))
                .min_w(px(250.0))
                .child(render_os_badge_lg(theme, device.os, online || has_session))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(theme.metrics.gap_sm)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(theme.metrics.gap)
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(theme.text_title * 1.2)
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme.hud_foreground)
                                        .truncate()
                                        .child(device_name),
                                )
                                .child(render_command_status_pill(
                                    theme,
                                    online || has_session,
                                    if has_session {
                                        "会话已打开"
                                    } else if online {
                                        "在线"
                                    } else {
                                        "离线"
                                    },
                                )),
                        )
                        .child(
                            div()
                                .text_size(theme.text_xs)
                                .text_color(theme.hud_foreground.opacity(0.82))
                                .child(summary_line),
                        ),
                ),
        )
        .child(cta_cluster)
        .into_any_element()
}

/// 顶部设备连接区 CTA 渲染参数集合。
struct CommandCtaSpec {
    device_id: nndesk_domain::DeviceId,
    device_name: String,
    online: bool,
    active_sessions: usize,
    has_wol: bool,
    launching: bool,
    menu_open: bool,
    default_profile: StreamProfile,
}

/// 根据已有会话、在线、可唤醒或离线状态呈现操作按钮及更多菜单。
fn render_command_cta_cluster(
    spec: CommandCtaSpec,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let device_id = spec.device_id;
    let profile_connect = spec.default_profile.clone();
    let profile_view = spec.default_profile;

    let mut cluster = div()
        .flex_shrink_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(theme.metrics.gap);

    if spec.active_sessions > 0 {
        cluster = cluster
            .child(
                Button::new("device-cmd-focus")
                    .primary()
                    .h(theme.metrics.control_height)
                    .px(theme.metrics.panel_padding)
                    .icon(IconName::MonitorPlay)
                    .label("显示远控窗口")
                    .on_click(cx.listener(move |view, _, _, cx| {
                        match view.bridge.focus_device_session(&device_id) {
                            Ok(()) => view.show_notice(NoticeKind::Info, "已前置显示远控窗口", cx),
                            Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                        }
                    })),
            )
            .child(
                div()
                    .id("device-cmd-disconnect")
                    .role(Role::Button)
                    .aria_label("断开连接")
                    .h(theme.metrics.control_height)
                    .px(px(12.0))
                    .rounded(theme.radius_ctrl)
                    .border_1()
                    .border_color(theme.danger.opacity(0.45))
                    .bg(theme.background)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(theme.text_sm)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.danger)
                    .hover(move |style| style.bg(theme.danger_hover).border_color(theme.danger))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        match view.bridge.disconnect_device_sessions(&device_id) {
                            Ok(()) => {
                                view.refresh_snapshots(cx);
                                view.show_notice(
                                    NoticeKind::Info,
                                    "已断开该设备的全部活跃远控会话",
                                    cx,
                                );
                            }
                            Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                        }
                    }))
                    .child("断开连接"),
            );
    } else if spec.online {
        cluster = cluster
            .child(
                Button::new("device-cmd-connect")
                    .primary()
                    .h(theme.metrics.control_height)
                    .px(theme.metrics.panel_padding)
                    .disabled(spec.launching)
                    .icon(IconName::Monitor)
                    .label(if spec.launching {
                        "连接中…"
                    } else {
                        "连接桌面"
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.launch_device_session(
                            device_id,
                            AccessMode::FullControl,
                            profile_connect.clone(),
                            None,
                            cx,
                        );
                    })),
            )
            .child(
                Button::new("device-cmd-viewonly")
                    .outline()
                    .bg(theme.surface)
                    .h(theme.metrics.control_height)
                    .disabled(spec.launching)
                    .icon(IconName::Eye)
                    .label("观看模式")
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.launch_device_session(
                            device_id,
                            AccessMode::ViewOnly,
                            profile_view.clone(),
                            None,
                            cx,
                        );
                    })),
            );
    } else if spec.has_wol {
        cluster = cluster.child(
            Button::new("device-cmd-wol")
                .primary()
                .h(theme.metrics.control_height)
                .px(theme.metrics.panel_padding)
                .icon(IconName::Power)
                .label("局域网唤醒")
                .on_click(cx.listener(
                    move |view, _, _, cx| match view.bridge.wake_device(device_id) {
                        Ok(()) => view.show_notice(
                            NoticeKind::Success,
                            "已向离线设备发送 Wake-on-LAN 魔术包",
                            cx,
                        ),
                        Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                    },
                )),
        );
    } else {
        cluster = cluster.child(
            Button::new("device-cmd-offline")
                .outline()
                .bg(theme.surface)
                .h(theme.metrics.control_height)
                .disabled(true)
                .icon(IconName::Monitor)
                .label("设备离线"),
        );
    }

    cluster
        .child(
            div()
                .relative()
                .flex_shrink_0()
                .child(
                    div()
                        .id("device-more-menu-trigger")
                        .role(Role::Button)
                        .aria_label("更多设备操作")
                        .w(theme.metrics.control_height)
                        .h(theme.metrics.control_height)
                        .rounded(theme.radius_ctrl)
                        .border_1()
                        .border_color(if spec.menu_open {
                            theme.border_strong
                        } else {
                            theme.border
                        })
                        .bg(if spec.menu_open {
                            theme.hover
                        } else {
                            theme.background
                        })
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme.muted)
                        .hover(move |style| style.bg(theme.hover).text_color(theme.foreground))
                        .tooltip(|window, cx| Tooltip::new("更多设备操作").build(window, cx))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.device_menu_open = !view.device_menu_open;
                            view.more_actions_open = false;
                            window.focus(&view.focus_handle, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .child(Icon::new(IconName::EllipsisVertical).small()),
                )
                .when(spec.menu_open, |anchor_host| {
                    anchor_host.child(
                        div().absolute().top_full().right_0().child(
                            deferred(
                                anchored()
                                    .anchor(Anchor::TopRight)
                                    .snap_to_window_with_margin(px(8.0))
                                    .child(render_device_context_menu(
                                        device_id,
                                        spec.device_name,
                                        spec.active_sessions,
                                        theme,
                                        cx,
                                    )),
                            )
                            .with_priority(1),
                        ),
                    )
                }),
        )
        .into_any_element()
}

/// 会话数包含连接中、重连中和仅观看的窗口。没有会话时展示设备预设或唤醒能力。
fn format_device_command_summary(device: &Device, online: bool, active_sessions: usize) -> String {
    let os_label = match device.os {
        DeviceOs::Windows => "Windows",
        DeviceOs::MacOs => "macOS",
        DeviceOs::Linux => "Linux",
        DeviceOs::Unknown => "Remote Host",
    };
    if active_sessions > 0 {
        return format!("{os_label} · {active_sessions} 个会话窗口");
    }
    if online {
        return format!("{os_label} · 预设 {}", device_codec_badge(device));
    }
    if device.wol.is_some() {
        format!(
            "{os_label} · 已配置局域网唤醒 · {}",
            device_path_badge(device)
        )
    } else {
        format!("{os_label} · {}", device_path_badge(device))
    }
}

/// 渲染 `44×44` 圆角承载的大号原创几何系统图标（Windows 四宫格 / macOS 极简显示器 / Linux 终端）。
fn render_os_badge_lg(theme: ThemeTokens, os: DeviceOs, online: bool) -> AnyElement {
    let bg = if !online {
        theme.os_offline
    } else {
        match os {
            DeviceOs::Windows => theme.os_windows,
            DeviceOs::MacOs => theme.os_macos,
            DeviceOs::Linux => theme.os_linux,
            DeviceOs::Unknown => theme.muted,
        }
    };
    let fg = theme.primary_foreground;
    let glyph: AnyElement = match os {
        DeviceOs::Windows => {
            let pane = || div().w(px(9.0)).h(px(9.0)).rounded(px(2.0)).bg(fg);
            div()
                .flex()
                .flex_col()
                .gap(px(2.5))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(2.5))
                        .child(pane())
                        .child(pane()),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(2.5))
                        .child(pane())
                        .child(pane()),
                )
                .into_any_element()
        }
        DeviceOs::MacOs => div()
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .w(px(23.0))
                    .h(px(16.0))
                    .rounded(px(3.0))
                    .border(px(2.0))
                    .border_color(fg),
            )
            .child(div().w(px(3.5)).h(px(3.0)).bg(fg))
            .child(div().w(px(12.0)).h(px(2.0)).rounded_full().bg(fg))
            .into_any_element(),
        DeviceOs::Linux => Icon::new(IconName::SquareTerminal)
            .size(px(22.0))
            .text_color(fg)
            .into_any_element(),
        DeviceOs::Unknown => Icon::new(IconName::Monitor)
            .size(px(21.0))
            .text_color(fg)
            .into_any_element(),
    };

    div()
        .w(px(44.0))
        .h(px(44.0))
        .flex_shrink_0()
        .rounded(px(11.0))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .child(glyph)
        .into_any_element()
}
