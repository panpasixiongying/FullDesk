//! 控制中心「工具」分页：2×2 常用工具快捷磁贴（文件传输 / 远程终端 / 端口映射 / 截取画面）、
//! 操控与外设（观看模式 / 游戏锁鼠 / 双向剪贴板 / 透传系统快捷键 / 光标模式三段直选 / 快捷键设置）、
//! 调试诊断与独立危险电源维护区（重启远端 / 关闭远端）。
//!
//! @author kongweiguang

use gpui_kit::{
    AnyElement, Context, MouseButton, SharedString, assets::IconName, component::Icon, div,
    prelude::*, px,
};
use nndesk_application::{IdrReason, RemotePowerAction};
use nndesk_domain::{AccessMode, CursorMode};

use crate::{
    session::{
        RemoteSessionView,
        capabilities::{BannerTone, SessionFeature},
        control_center_kit::{
            AppleSwitchRowSpec, AppleToolTileSpec, apple_action_button, apple_group_card,
            apple_section_header, apple_segment_item, apple_segmented_trough, apple_switch_row,
            apple_tool_tile,
        },
        input_bridge::{LocalShortcutAction, format_local_shortcut},
    },
    theme::ThemeTokens,
};

/// 渲染控制中心「工具」分页。
pub(crate) fn render_tools_tab(
    view: &RemoteSessionView,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(render_quick_tools_grid(view, theme, cx))
        .child(crate::session::control_center_fx::render_stage_fx_card(
            view, theme, cx,
        ))
        .child(render_peripherals_card(view, theme, cx))
        .child(render_debug_and_power_card(view, theme, cx))
        .into_any_element()
}

/// 渲染 2×2 常用工具快捷磁贴网格（文件传输 / 远程终端 / 端口映射 / 截取画面）。
fn render_quick_tools_grid(
    view: &RemoteSessionView,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    let term_cap = view.feature_capability(SessionFeature::RemoteTerminal);
    let term_reason = term_cap
        .disabled_reason
        .clone()
        .unwrap_or_else(|| "被控端暂不支持远程终端".to_owned());
    let term_tip = SharedString::from(term_reason.clone());
    let term_sc = format_local_shortcut(LocalShortcutAction::OpenRemoteTerminal);

    apple_group_card(theme)
        .child(apple_section_header(theme, "常用工具", None))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(apple_tool_tile(
                    AppleToolTileSpec {
                        id: "cc-tool-files",
                        icon: IconName::FolderOpen,
                        label: "文件传输",
                        shortcut: None,
                        active: false,
                        disabled: false,
                        disabled_tip: None,
                    },
                    theme,
                    cx.listener(
                        |view, _, window, cx| match view.bridge.open_file_transfer() {
                            Ok(()) => {
                                view.close_control_center(cx);
                                view.reset_os_input_hooks();
                                view.show_banner_note("已打开文件传输窗口", cx);
                            }
                            Err(err) => {
                                view.close_control_center_with_focus(window, cx);
                                view.show_error_banner(err, cx);
                            }
                        },
                    ),
                ))
                .child(apple_tool_tile(
                    AppleToolTileSpec {
                        id: "cc-tool-terminal",
                        icon: IconName::SquareTerminal,
                        label: "远程终端",
                        shortcut: Some(term_sc),
                        active: false,
                        disabled: !term_cap.enabled,
                        disabled_tip: Some(term_tip),
                    },
                    theme,
                    cx.listener(move |view, _, window, cx| {
                        if term_cap.enabled {
                            view.open_remote_terminal_window(Some(window), cx);
                        } else {
                            view.show_banner_with_tone(BannerTone::Info, term_reason.clone(), cx);
                        }
                    }),
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(apple_tool_tile(
                    AppleToolTileSpec {
                        id: "cc-tool-port-forward",
                        icon: IconName::Network,
                        label: "端口映射",
                        shortcut: None,
                        active: view.port_forward_modal_open,
                        disabled: false,
                        disabled_tip: None,
                    },
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.open_session_port_forward_modal(window, cx);
                    }),
                ))
                .child(apple_tool_tile(
                    AppleToolTileSpec {
                        id: "cc-tool-screenshot",
                        icon: IconName::Image,
                        label: "截取画面",
                        shortcut: None,
                        active: false,
                        disabled: false,
                        disabled_tip: None,
                    },
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.close_control_center_with_focus(window, cx);
                        match view.bridge.capture_screenshot() {
                            Ok(msg) => view.show_banner_note(msg, cx),
                            Err(err) => view.show_error_banner(err, cx),
                        }
                    }),
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(apple_tool_tile(
                    AppleToolTileSpec {
                        id: "cc-tool-whiteboard",
                        icon: IconName::Pencil,
                        label: if view.whiteboard.enabled {
                            "退出白板"
                        } else {
                            "屏幕白板"
                        },
                        shortcut: None,
                        active: view.whiteboard.enabled,
                        disabled: false,
                        disabled_tip: None,
                    },
                    theme,
                    cx.listener(|view, _, window, cx| {
                        let next = !view.whiteboard.enabled;
                        let ev = view.whiteboard.set_enabled(next);
                        let _ = view.bridge.send_whiteboard_event(ev);
                        view.close_control_center_with_focus(window, cx);
                        view.show_banner_note(
                            if next {
                                "已开启屏幕白板批注（拖拽即可画笔/箭头/框选）"
                            } else {
                                "已退出屏幕白板批注"
                            },
                            cx,
                        );
                    }),
                ))
                .child(apple_tool_tile(
                    AppleToolTileSpec {
                        id: "cc-tool-remote-print",
                        icon: IconName::File,
                        label: "远程打印",
                        shortcut: None,
                        active: false,
                        disabled: false,
                        disabled_tip: None,
                    },
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.close_control_center_with_focus(window, cx);
                        let bridge = std::sync::Arc::clone(&view.bridge);
                        cx.spawn(async move |this, cx| {
                            let res = cx
                                .background_executor()
                                .spawn(async move { bridge.pick_and_send_remote_print() })
                                .await;
                            let _ = this.update(cx, |view, cx| match res {
                                Ok(msg) => view.show_banner_note(msg, cx),
                                Err(err) => view.show_error_banner(err, cx),
                            });
                        })
                        .detach();
                    }),
                )),
        )
        .child({
            let privacy_cap = view.feature_capability(SessionFeature::PrivacyScreen);
            let mic_cap = view.feature_capability(SessionFeature::MicPassthrough);
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(apple_tool_tile(
                    AppleToolTileSpec {
                        id: "cc-tool-privacy-quick",
                        icon: IconName::EyeOff,
                        label: if view.control_ack.privacy_screen_enabled {
                            "隐私屏：开"
                        } else {
                            "隐私防窥屏"
                        },
                        shortcut: None,
                        active: view.control_ack.privacy_screen_enabled,
                        disabled: !privacy_cap.enabled,
                        disabled_tip: privacy_cap.disabled_reason.clone().map(SharedString::from),
                    },
                    theme,
                    cx.listener(move |view, _, _, cx| {
                        if privacy_cap.enabled {
                            view.toggle_privacy_screen(cx);
                        } else if let Some(reason) = &privacy_cap.disabled_reason {
                            view.show_banner_with_tone(BannerTone::Info, reason.clone(), cx);
                        }
                    }),
                ))
                .child(apple_tool_tile(
                    AppleToolTileSpec {
                        id: "cc-tool-mic-quick",
                        icon: IconName::Mic,
                        label: if view.control_ack.mic_passthrough_enabled {
                            "麦克风：开"
                        } else {
                            "双向麦克风"
                        },
                        shortcut: None,
                        active: view.control_ack.mic_passthrough_enabled,
                        disabled: !mic_cap.enabled,
                        disabled_tip: mic_cap.disabled_reason.clone().map(SharedString::from),
                    },
                    theme,
                    cx.listener(move |view, _, _, cx| {
                        if mic_cap.enabled {
                            view.toggle_mic_passthrough(cx);
                        } else if let Some(reason) = &mic_cap.disabled_reason {
                            view.show_banner_with_tone(BannerTone::Info, reason.clone(), cx);
                        }
                    }),
                ))
        })
        .child({
            let recording = view.bridge.is_autozoom_recording();
            apple_tool_tile(
                AppleToolTileSpec {
                    id: "cc-tool-autozoom-record",
                    icon: IconName::Video,
                    label: if recording {
                        "停止跟鼠 MP4 录屏"
                    } else {
                        "跟鼠放大 MP4 录屏"
                    },
                    shortcut: None,
                    active: recording,
                    disabled: false,
                    disabled_tip: None,
                },
                theme,
                cx.listener(|view, _, window, cx| {
                    view.close_control_center_with_focus(window, cx);
                    match view.bridge.toggle_session_autozoom_recording() {
                        Ok(msg) => view.show_banner_note(msg, cx),
                        Err(err) => view.show_error_banner(err, cx),
                    }
                }),
            )
        })
        .into_any_element()
}

/// 渲染「操控与外设」卡片（观看模式 / 相对锁鼠 / 高刷游戏模式 / 双向剪贴板 / 透传系统快捷键 / 光标模式三段 / 快捷键设置）。
fn render_peripherals_card(
    view: &RemoteSessionView,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    let profile = &view.snapshot.profile;
    let is_view_only = view.snapshot.access_mode == AccessMode::ViewOnly;
    let game_locked = profile.cursor_mode == CursorMode::GameRelativeLocked;
    let clip_cap = view.feature_capability(SessionFeature::Clipboard);
    let clip_reason = clip_cap
        .disabled_reason
        .clone()
        .unwrap_or_else(|| "远端未启用剪贴板同步".to_owned());
    let syskeys_supported = cfg!(windows);
    let active_mouse_mode = if game_locked {
        view.preferred_desktop_cursor_mode
    } else {
        profile.cursor_mode
    };
    let mouse_help = "自动：日常推荐，常规光标用本机 0ms 光标，特殊系统光标自动切远端；远端光标：直接显示远端画面里的真实光标，可能略慢；本地光标：本机光标叠加，移动最跟手，适合普通桌面。";

    let mouse_trough = apple_segmented_trough(theme)
        .child(apple_segment_item(
            "cc-mouse-auto",
            "自动",
            active_mouse_mode == CursorMode::Smart,
            false,
            theme,
            cx.listener(|view, _, window, cx| {
                view.set_desktop_pointer_mode(CursorMode::Smart, Some(window), cx);
            }),
        ))
        .child(apple_segment_item(
            "cc-mouse-remote",
            "远端光标",
            active_mouse_mode == CursorMode::RemoteRendered,
            false,
            theme,
            cx.listener(|view, _, window, cx| {
                view.set_desktop_pointer_mode(CursorMode::RemoteRendered, Some(window), cx);
            }),
        ))
        .child(apple_segment_item(
            "cc-mouse-local",
            "本地光标",
            matches!(
                active_mouse_mode,
                CursorMode::DesktopLocal | CursorMode::GameRelativeLocked
            ),
            false,
            theme,
            cx.listener(|view, _, window, cx| {
                view.set_desktop_pointer_mode(CursorMode::DesktopLocal, Some(window), cx);
            }),
        ));

    apple_group_card(theme)
        .child(apple_section_header(theme, "操控与外设", None))
        .child(apple_switch_row(
            AppleSwitchRowSpec {
                id: "cc-tool-viewonly",
                label: SharedString::from("只读观看模式"),
                subtitle: Some(SharedString::from(format!(
                    "屏蔽远端键鼠输入 · {}",
                    format_local_shortcut(LocalShortcutAction::ToggleViewOnly)
                ))),
                checked: is_view_only,
                disabled: false,
                disabled_badge: None,
            },
            theme,
            cx.listener(|view, _, window, cx| {
                view.toggle_view_only_mode(Some(window), cx);
            }),
            None,
        ))
        .child(apple_switch_row(
            AppleSwitchRowSpec {
                id: "cc-tool-game-lock",
                label: SharedString::from("游戏相对锁鼠"),
                subtitle: Some(SharedString::from(format!(
                    "锁定本机鼠标并发送相对位移；适合 FPS/3D 游戏，按 {} 或再次点击解锁（普通桌面请用上方「本地光标」）",
                    format_local_shortcut(LocalShortcutAction::ToggleCursorMode)
                ))),
                checked: game_locked,
                disabled: false,
                disabled_badge: None,
            },
            theme,
            cx.listener(|view, _, window, cx| {
                view.toggle_game_pointer_lock(Some(window), cx);
            }),
            None,
        ))
        .child(apple_switch_row(
            AppleSwitchRowSpec {
                id: "cc-tool-game-mode",
                label: SharedString::from("高刷游戏模式"),
                subtitle: Some(SharedString::from(
                    "一键切换 144 fps + 游戏相对锁鼠；仅适合高刷游戏，普通桌面不建议开启",
                )),
                checked: view.game_mode_active,
                disabled: false,
                disabled_badge: None,
            },
            theme,
            cx.listener(|view, _, window, cx| {
                view.toggle_game_mode(Some(window), cx);
            }),
            None,
        ))
        .child(apple_switch_row(
            AppleSwitchRowSpec {
                id: "cc-tool-clipboard",
                label: SharedString::from("双向剪贴板"),
                subtitle: None,
                checked: profile.clipboard_sync,
                disabled: !clip_cap.enabled,
                disabled_badge: (!clip_cap.enabled).then(|| clip_cap.badge_or_default()),
            },
            theme,
            cx.listener(|view, checked: &bool, _, cx| {
                let mut next = view.snapshot.profile.clone();
                next.clipboard_sync = *checked;
                view.apply_profile_with_note(
                    next,
                    if *checked {
                        "已开启双向剪贴板"
                    } else {
                        "已关闭双向剪贴板"
                    },
                    cx,
                );
            }),
            Some(Box::new(cx.listener(move |view, _, _, cx| {
                view.show_banner_with_tone(BannerTone::Info, clip_reason.clone(), cx);
            }))),
        ))
        .child(apple_switch_row(
            AppleSwitchRowSpec {
                id: "cc-tool-syskeys",
                label: SharedString::from("透传系统快捷键"),
                subtitle: Some(SharedString::from(if syskeys_supported {
                    "将 Win / Alt+Tab 等组合键直接送达远端"
                } else {
                    "仅 Windows 主控端支持低级截获系统快捷键"
                })),
                checked: syskeys_supported && view.capture_system_combos,
                disabled: !syskeys_supported,
                disabled_badge: (!syskeys_supported).then_some("仅 Windows"),
            },
            theme,
            cx.listener(|view, _, window, cx| {
                if cfg!(windows) {
                    view.toggle_capture_system_combos(Some(window), cx);
                }
            }),
            Some(Box::new(cx.listener(|view, _, _, cx| {
                view.show_banner_with_tone(
                    BannerTone::Info,
                    "当前主控端操作系统暂不支持截获全局系统组合键",
                    cx,
                );
            }))),
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .pt(px(2.0))
                .child(apple_section_header(theme, "鼠标渲染模式", None))
                .child(mouse_trough)
                .child(
                    div()
                        .px(px(2.0))
                        .pt(px(2.0))
                        .text_size(px(10.5))
                        .text_color(theme.muted)
                        .line_height(px(16.0))
                        .child(mouse_help),
                ),
        )
        .child(
            div()
                .id("cc-tool-shortcut-settings")
                .h(px(28.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .text_size(px(12.0))
                .text_color(theme.foreground)
                .hover(move |s| s.bg(theme.hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|view, _, window, cx| {
                    view.open_shortcut_settings_from_menu(window, cx);
                }))
                .child("快捷键设置…")
                .child(
                    Icon::new(IconName::ChevronRight)
                        .size(px(13.0))
                        .text_color(theme.subtle),
                ),
        )
        .into_any_element()
}

/// 渲染「调试与电源」卡片（性能监控浮窗 / 隐藏全屏顶部提示条 / 刷新画面 / 导出诊断日志 + 独立分隔危险电源操作）。
fn render_debug_and_power_card(
    view: &RemoteSessionView,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    let hud_sc = format_local_shortcut(LocalShortcutAction::ToggleTelemetryHud);
    let strip_sc = format_local_shortcut(LocalShortcutAction::ToggleHideFullscreenStrip);
    let strip_hidden = view.fullscreen_hud.is_trigger_strip_hidden();

    apple_group_card(theme)
        .child(apple_section_header(theme, "调试与电源", None))
        .child(apple_switch_row(
            AppleSwitchRowSpec {
                id: "cc-debug-hud",
                label: SharedString::from("性能监控浮窗"),
                subtitle: Some(SharedString::from(format!("快捷键 {hud_sc}"))),
                checked: view.hud_visible,
                disabled: false,
                disabled_badge: None,
            },
            theme,
            cx.listener(|view, _, _, cx| {
                view.toggle_telemetry_hud(cx);
            }),
            None,
        ))
        .child(apple_switch_row(
            AppleSwitchRowSpec {
                id: "cc-debug-hide-fs-strip",
                label: SharedString::from("隐藏全屏顶部提示条"),
                subtitle: Some(SharedString::from(format!("快捷键 {strip_sc}"))),
                checked: strip_hidden,
                disabled: false,
                disabled_badge: None,
            },
            theme,
            cx.listener(|view, _, _, cx| {
                view.toggle_hide_fullscreen_strip(cx);
            }),
            None,
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .pt(px(2.0))
                .child(div().flex_1().child(apple_action_button(
                    "cc-debug-refresh-idr",
                    Some(IconName::RefreshCw),
                    "刷新画面",
                    false,
                    false,
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.close_control_center_with_focus(window, cx);
                        match view.bridge.request_idr(IdrReason::ManualRefresh) {
                            Ok(()) => view.show_banner_note("已请求刷新远端关键帧画面", cx),
                            Err(err) => view.show_error_banner(err, cx),
                        }
                    }),
                )))
                .child(div().flex_1().child(apple_action_button(
                    "cc-debug-export-diag",
                    Some(IconName::FileText),
                    "导出诊断日志",
                    false,
                    false,
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.close_control_center_with_focus(window, cx);
                        match view.bridge.export_diagnostics() {
                            Ok(msg) => view.show_banner_note(msg, cx),
                            Err(err) => view.show_error_banner(err, cx),
                        }
                    }),
                ))),
        )
        .child(
            div()
                .pt(px(8.0))
                .mt(px(2.0))
                .border_t_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(div().flex_1().child(apple_action_button(
                    "cc-power-restart",
                    Some(IconName::RotateCw),
                    "重启远端…",
                    true,
                    false,
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.open_power_confirm(RemotePowerAction::Restart, window, cx);
                    }),
                )))
                .child(div().flex_1().child(apple_action_button(
                    "cc-power-shutdown",
                    Some(IconName::Power),
                    "关闭远端…",
                    true,
                    false,
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.open_power_confirm(RemotePowerAction::Shutdown, window, cx);
                    }),
                ))),
        )
        .into_any_element()
}
