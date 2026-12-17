//! 快速连接页：画质预设、会话输入和最近记录，窄窗下本机凭证与附近设备自动折行。
//!
//! @author kongweiguang

use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, MouseButton, Role, SharedString, Subscription, Window,
    assets::IconName,
    component::{
        Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        input::{Input, InputEvent, InputState},
        tooltip::Tooltip,
    },
    div,
    prelude::*,
    px,
};
use nndesk_domain::{AccessMode, Device, DeviceId, EndpointIdentity, StreamProfile};

use crate::{
    bridge::SessionLaunchRequest,
    console::{
        MainConsoleView, NoticeKind, connection_surface::connection_panel,
        quick_assist_lan::render_lan_discovery_card, quick_assist_local::render_local_device_card,
    },
    theme::ThemeTokens,
};

pub use crate::console::quick_assist_lan::{
    compact_ticket, format_pin, parse_assist_share_input, preferred_lan_address_label,
};

/// 本窗口的快捷预设只作用于从快速连接页发起的会话，不改写设备簿或全局配置。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssistPreset {
    Default,
    Office,
    Game,
}

impl AssistPreset {
    /// 沿用领域层的串流配置；画质切换不能重新开启用户已关闭的声音或剪贴板。
    pub fn profile(self, default: &StreamProfile) -> StreamProfile {
        let mut profile = match self {
            Self::Default => return default.clone(),
            Self::Office => StreamProfile::office_true_color(),
            Self::Game => StreamProfile::high_refresh_game(),
        };
        profile.audio_enabled &= default.audio_enabled;
        profile.clipboard_sync &= default.clipboard_sync;
        profile
    }
}

/// 连接区始终保持完整高度；出错、历史记录或权限提示出现后，整个主栏可滚动。
pub fn render(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    div()
        .id("console-pane-quick-assist")
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .px(theme.metrics.main_padding_y)
        .py(theme.metrics.main_padding_y)
        .bg(theme.surface_subtle)
        .flex()
        .flex_col()
        .gap(theme.metrics.section_gap.min(px(16.0)))
        .child(render_focus_connect_card(view, theme, cx))
        .when_some(view.assist_error.clone(), |page, error| {
            page.child(
                div()
                    .flex_shrink_0()
                    .text_size(theme.text_sm)
                    .text_color(theme.danger)
                    .child(error),
            )
        })
        .when(!view.recent_assist_targets.is_empty(), |page| {
            page.child(render_recent_chips_bar(
                view,
                view.recent_assist_targets.clone(),
                theme,
                cx,
            ))
        })
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .flex_shrink_0()
                .items_stretch()
                .gap(px(16.0))
                .child(render_local_device_card(view, theme, cx))
                .child(render_lan_discovery_card(view, theme, cx)),
        )
        .into_any_element()
}

/// 初始化快速连接页的目标票据与验证码输入框及其剪贴板口令自动拆填/回车提交订阅。
pub(super) fn init_assist_inputs(
    window: &mut Window,
    cx: &mut Context<MainConsoleView>,
) -> (Entity<InputState>, Entity<InputState>, Vec<Subscription>) {
    let target_input =
        cx.new(|cx| InputState::new(window, cx).placeholder("分享口令 / 票据 / 设备 ID"));
    let credential_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("验证码")
            .masked(true)
    });
    // 仅记录当前编辑前的设备，不保留口令。先输入验证码再填写空目标时允许继续输入。
    let mut target_before_edit = String::new();
    let target_sub = cx.subscribe_in(
        &target_input,
        window,
        move |view, input, event: &InputEvent, window, cx| match event {
            InputEvent::Focus => {
                target_before_edit = parse_assist_share_input(&input.read(cx).value()).0;
            }
            InputEvent::Change => {
                if view.assist_error.take().is_some() {
                    cx.notify();
                }
                let raw = input.read(cx).value().to_string();
                let (parsed_target, parsed_pin) = parse_assist_share_input(&raw);
                if view.ui_prefs.clipboard_assist_auto_detect
                    && let Some(pin) = parsed_pin
                    && parsed_target != raw.trim()
                {
                    target_before_edit.clone_from(&parsed_target);
                    view.assist_target_input.update(cx, |state, cx| {
                        state.set_value(parsed_target, window, cx);
                    });
                    view.assist_credential_input.update(cx, |state, cx| {
                        state.set_value(pin, window, cx);
                    });
                    view.show_notice(NoticeKind::Info, "已自动识别分享口令中的票据与验证码", cx);
                } else if !target_before_edit.is_empty() && target_before_edit != parsed_target {
                    target_before_edit.clear();
                    view.assist_credential_input.update(cx, |state, cx| {
                        state.set_value("", window, cx);
                    });
                }
            }
            InputEvent::PressEnter { .. } => submit_assist_connection(view, window, cx),
            _ => {}
        },
    );
    let cred_sub = cx.subscribe_in(
        &credential_input,
        window,
        |view, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                submit_assist_connection(view, window, cx);
            }
        },
    );
    (target_input, credential_input, vec![target_sub, cred_sub])
}

/// 统一执行远控连接提交：先尝试智能解析分享口令自动拆填目标与 PIN，再经桥接发起真实 P2P 会话。
pub(crate) fn submit_assist_connection(
    view: &mut MainConsoleView,
    window: &mut Window,
    cx: &mut Context<MainConsoleView>,
) {
    let raw_target = view.assist_target_input.read(cx).value().to_string();
    let (parsed_target, parsed_pin) = parse_assist_share_input(&raw_target);
    if parsed_target.is_empty() {
        view.assist_error = Some("请先输入对方的分享口令、票据或设备 ID。".to_owned());
        cx.notify();
        return;
    }

    if parsed_target != raw_target.trim() {
        let clean = parsed_target.clone();
        view.assist_target_input.update(cx, |state, cx| {
            state.set_value(clean, window, cx);
        });
    }

    let raw_cred = view.assist_credential_input.read(cx).value().to_string();
    let credential = if !raw_cred.trim().is_empty() {
        Some(raw_cred.trim().to_owned())
    } else if let Some(pin) = parsed_pin {
        let fill = pin.clone();
        view.assist_credential_input.update(cx, |state, cx| {
            state.set_value(fill, window, cx);
        });
        Some(pin)
    } else {
        None
    };

    let req = SessionLaunchRequest {
        device_id: None,
        target_input: parsed_target.clone(),
        credential,
        access_mode: AccessMode::FullControl,
        profile: view
            .assist_preset
            .profile(&view.settings_draft.default_profile),
        preferred_display_id: None,
    };
    match view.bridge.open_session(req) {
        Ok(()) => {
            view.record_recent_assist_target(&parsed_target);
            view.assist_error = None;
            view.show_notice(NoticeKind::Success, "正在建立 P2P 加密连接…", cx);
        }
        Err(err) => {
            view.assist_error = Some(err);
            cx.notify();
        }
    }
}

/// 复用原生输入状态与回车处理，整段分享口令仍由同一解析器拆填。
fn render_focus_connect_card(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let control_height = theme.metrics.control_height + px(4.0);
    connection_panel(theme, cx)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(14.0))
                .child(
                    div()
                        .text_size(theme.text_title * 1.25)
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.hud_foreground)
                        .child("连接远程桌面"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(theme.text_xs)
                        .text_color(theme.hud_foreground.opacity(0.82))
                        .child(
                            Icon::new(IconName::ShieldCheck)
                                .size(theme.metrics.icon_size_sm)
                                .text_color(theme.hud_accent),
                        )
                        .child("端到端加密"),
                ),
        )
        .child(render_assist_presets(view, theme, cx))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(
                    div().flex_1().min_w(px(196.0)).child(
                        Input::new(&view.assist_target_input)
                            .aria_label("远端设备 ID、票据或分享口令")
                            .min_h(control_height)
                            .text_size(theme.text_body)
                            .prefix(
                                Icon::new(IconName::Monitor)
                                    .size(theme.metrics.icon_size)
                                    .text_color(theme.muted),
                            ),
                    ),
                )
                .child(
                    div().w(px(118.0)).flex_shrink_0().child(
                        Input::new(&view.assist_credential_input)
                            .aria_label("远端验证码")
                            .min_h(control_height)
                            .text_size(theme.text_body)
                            .prefix(
                                Icon::new(IconName::Lock)
                                    .size(theme.metrics.icon_size_sm)
                                    .text_color(theme.muted),
                            ),
                    ),
                )
                .child(
                    div().flex_shrink_0().child(
                        Button::new("assist-connect-submit")
                            .primary()
                            .h(control_height)
                            .px(theme.metrics.panel_padding)
                            .label("发起连接")
                            .child(Icon::new(IconName::ArrowRight).size(theme.metrics.icon_size))
                            .on_click(cx.listener(|view, _, window, cx| {
                                submit_assist_connection(view, window, cx);
                            })),
                    ),
                ),
        )
        .into_any_element()
}

/// 高刷数值来自目标预设，实际编码、帧率及色度由会话协商决定。
fn render_assist_presets(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let game_fps = StreamProfile::high_refresh_game().target_fps;
    let options = [
        (
            AssistPreset::Default,
            "assist-default",
            "默认画质".to_string(),
            "使用设置中的默认画质",
        ),
        (
            AssistPreset::Office,
            "assist-office",
            "办公 4:4:4".to_string(),
            "优先保留彩色文字细节，需双方支持 4:4:4",
        ),
        (
            AssistPreset::Game,
            "assist-game",
            format!("高刷 · 目标 {game_fps} FPS"),
            "启用游戏相对锁鼠，关闭剪贴板同步。实际帧率取决于硬件与网络",
        ),
    ];
    let mut row = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(theme.metrics.gap_sm);
    for (preset, id, label, hint) in options {
        let selected = view.assist_preset == preset;
        row = row.child(
            div()
                .id(id)
                .role(Role::Tab)
                .aria_selected(selected)
                .aria_label(label.clone())
                .tab_index(0)
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(5.0))
                .h(theme.metrics.control_height_sm)
                .px(theme.metrics.gap)
                .rounded(theme.radius_ctrl)
                .border_1()
                .border_color(theme.hud_foreground.opacity(0.20))
                .text_size(theme.text_xs)
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.hud_foreground)
                .bg(theme.hero_canvas_bg.opacity(0.68))
                .when(selected, |item| {
                    item.bg(theme.hud_foreground)
                        .text_color(theme.hero_canvas_bg)
                })
                .when(!selected, |item| {
                    item.hover(move |style| style.bg(theme.accent))
                })
                .focus_visible(move |style| style.border_color(theme.hud_accent))
                .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.assist_preset = preset;
                    cx.notify();
                }))
                .child(label),
        );
    }
    row.into_any_element()
}

/// 最近连接条目解析与设备簿关联结果（支持 `nnd1:` 分享票据与裸 `EndpointId`）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecentTargetResolved {
    pub matched_device_id: Option<DeviceId>,
    pub display_name: Option<String>,
    pub chip_label: String,
}

/// 解析最近连接记录中的 `nnd1:` 票据（提取 `endpoint_id` 与对端真实 `device_name`）并与本地设备簿匹配。
pub fn resolve_recent_target_info(target: &str, devices: &[Device]) -> RecentTargetResolved {
    let trimmed = target.trim();
    let (parsed_ep, ticket_name) = if trimmed.starts_with("nnd1:") {
        match nndesk_application::ShareTicket::decode(trimmed) {
            Ok(ticket) => (Some(ticket.address.endpoint_id), ticket.device_name),
            Err(_) => (None, None),
        }
    } else {
        (EndpointIdentity::parse(trimmed).ok(), None)
    };

    let matched = devices.iter().find(|dev| {
        if let Some(ep) = &parsed_ep {
            &dev.endpoint_id == ep
        } else {
            dev.endpoint_id.as_str().eq_ignore_ascii_case(trimmed)
        }
    });

    let clean_ticket_name = ticket_name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty() && !nndesk_application::is_placeholder_device_name(n))
        .map(str::to_owned);
    let display_name = matched
        .map(|d| d.name.clone())
        .filter(|n| !nndesk_application::is_placeholder_device_name(n))
        .or(clean_ticket_name);

    let short_code = parsed_ep
        .as_ref()
        .map(EndpointIdentity::short_label)
        .unwrap_or_else(|| compact_ticket(trimmed));
    let chip_label = match &display_name {
        Some(name) => format!("{name} · {short_code}"),
        None => short_code,
    };

    RecentTargetResolved {
        matched_device_id: matched.map(|d| d.id),
        display_name,
        chip_label,
    }
}

/// 渲染输入栏下方的紧凑「最近连接」胶囊行，支持点击回填、单条移除与一键清空。
fn render_recent_chips_bar(
    view: &MainConsoleView,
    recent_targets: Vec<String>,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let mut tags_row = div()
        .flex_shrink_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(theme.metrics.gap_sm)
        .child(
            div()
                .mr(px(4.0))
                .text_size(theme.text_xs)
                .text_color(theme.muted)
                .child("最近连接"),
        );
    for target in recent_targets {
        let info = resolve_recent_target_info(&target, &view.devices);
        let chip_label = info.chip_label;
        let target_fill = target.clone();
        let target_remove = target.clone();
        let fill_id = SharedString::from(format!("assist-recent-fill-{target}"));
        let rm_id = SharedString::from(format!("assist-recent-rm-{target}"));

        tags_row = tags_row.child(
            div()
                .h(px(26.0))
                .pl(px(8.0))
                .pr(px(4.0))
                .rounded_full()
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface)
                .flex()
                .items_center()
                .gap(px(2.0))
                .text_size(px(11.5))
                .text_color(theme.muted)
                .child(
                    div()
                        .id(fill_id)
                        .h_full()
                        .px(px(4.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .font_family(ThemeTokens::mono_font_family())
                        .hover(move |style| style.bg(theme.hover).text_color(theme.foreground))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            // set_value 不触发 Change，回填另一台设备前主动清除上一台的隐藏凭证。
                            let current = view.assist_target_input.read(cx).value();
                            if parse_assist_share_input(&current).0 != target_fill {
                                view.assist_credential_input.update(cx, |state, cx| {
                                    state.set_value("", window, cx);
                                });
                            }
                            view.assist_target_input.update(cx, |state, cx| {
                                state.set_value(target_fill.clone(), window, cx);
                            });
                            view.assist_error = None;
                            cx.notify();
                        }))
                        .child(div().max_w(px(152.0)).truncate().child(chip_label)),
                )
                .child(
                    div()
                        .id(rm_id)
                        .w(px(20.0))
                        .h(px(20.0))
                        .rounded_full()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme.subtle)
                        .hover(move |style| style.bg(theme.selected).text_color(theme.foreground))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            view.recent_assist_targets
                                .retain(|item| item != &target_remove);
                            view.persist_recent_assist_targets();
                            cx.notify();
                        }))
                        .child(Icon::new(IconName::X).size(px(11.5))),
                ),
        );
    }

    tags_row
        .child(
            Button::new("assist-clear-recent")
                .ghost()
                .xsmall()
                .label("清空")
                .on_click(cx.listener(|view, _, _, cx| {
                    view.recent_assist_targets.clear();
                    view.persist_recent_assist_targets();
                    cx.notify();
                })),
        )
        .into_any_element()
}
