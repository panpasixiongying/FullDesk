//! 控制中心「灵感工坊 · 演示特效与滤镜」卡片（嵌入「工具」分页）：
//! - 提供 ⌘K 命令面板直达入口、一键「全套演示模式」及 5 项独立演示特效开关；
//! - 提供 5 档画布光学滤镜（原彩 / 暖光护眼 / 暗黑调暗 / 高对比 / 水墨专注）瞬时切换。

use gpui_kit::{
    AnyElement, Context, FontWeight, MouseButton, SharedString, assets::IconName, div, prelude::*,
    px,
};

use crate::{
    session::{
        RemoteSessionView,
        capabilities::BannerTone,
        control_center_kit::{
            AppleToolTileSpec, apple_group_card, apple_section_header, apple_segment_item,
            apple_segmented_trough, apple_tool_tile,
        },
        input_bridge::{LocalShortcutAction, format_local_shortcut},
        stage_fx::VisualLensMode,
    },
    theme::ThemeTokens,
};

/// 渲染控制中心「灵感工坊 · 演示特效与光学滤镜」卡片。
pub(crate) fn render_stage_fx_card(
    view: &RemoteSessionView,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    let fx = &view.stage_fx;
    let cmd_sc = format_local_shortcut(LocalShortcutAction::ToggleCommandPalette);
    let macro_sc = format_local_shortcut(LocalShortcutAction::ToggleMacroDeck);
    let spot_sc = format_local_shortcut(LocalShortcutAction::ToggleSpotlight);
    let laser_sc = format_local_shortcut(LocalShortcutAction::ToggleLaserPointer);
    let any_active = fx.has_any_active();

    let mut lens_trough = apple_segmented_trough(theme);
    for mode in VisualLensMode::ALL {
        let selected = fx.visual_lens == mode;
        lens_trough = lens_trough.child(apple_segment_item(
            ("cc-fx-lens", mode as usize),
            mode.short_label(),
            selected,
            false,
            theme,
            cx.listener(move |view, _, _, cx| {
                view.set_visual_lens_mode(mode, cx);
            }),
        ));
    }

    apple_group_card(theme)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(apple_section_header(theme, "灵感工坊 · 演示特效与滤镜", None))
                .when(any_active, |row| {
                    row.child(
                        div()
                            .id("cc-fx-reset-all")
                            .cursor_pointer()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(theme.surface_subtle)
                            .text_size(px(10.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted)
                            .hover(|s| s.bg(theme.hover).text_color(theme.foreground))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, _, cx| {
                                    view.stage_fx.reset_all();
                                    view.show_banner_note("已关闭全部演示特效与滤镜", cx);
                                    cx.notify();
                                }),
                            )
                            .child("一键重置"),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(apple_tool_tile(
                    AppleToolTileSpec {
                        id: "cc-fx-command-palette",
                        icon: IconName::Search,
                        label: "命令面板",
                        shortcut: Some(cmd_sc),
                        active: view.command_palette.open,
                        disabled: false,
                        disabled_tip: None,
                    },
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.toggle_command_palette(window, cx);
                    }),
                ))
                .child(apple_tool_tile(
                    AppleToolTileSpec {
                        id: "cc-fx-macro-deck",
                        icon: IconName::Rocket,
                        label: "快捷宏",
                        shortcut: Some(macro_sc),
                        active: view.macro_deck.open || view.macro_deck.recording,
                        disabled: false,
                        disabled_tip: None,
                    },
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.toggle_macro_deck(window, cx);
                    }),
                ))
                .child(apple_tool_tile(
                    AppleToolTileSpec {
                        id: "cc-fx-demo-bundle",
                        icon: IconName::Sparkles,
                        label: "全套演示",
                        shortcut: None,
                        active: fx.spotlight_enabled
                            && fx.laser_enabled
                            && fx.click_ripples_enabled
                            && fx.keystroke_hud_enabled,
                        disabled: false,
                        disabled_tip: None,
                    },
                    theme,
                    cx.listener(|view, _, window, cx| {
                        let all_on = view.stage_fx.spotlight_enabled
                            && view.stage_fx.laser_enabled
                            && view.stage_fx.click_ripples_enabled
                            && view.stage_fx.keystroke_hud_enabled;
                        if all_on {
                            view.stage_fx.spotlight_enabled = false;
                            view.stage_fx.laser_enabled = false;
                            view.stage_fx.click_ripples_enabled = false;
                            view.stage_fx.keystroke_hud_enabled = false;
                            view.stage_fx.laser_trail.clear();
                            view.show_banner_note("已退出全套演示模式", cx);
                        } else {
                            view.stage_fx.spotlight_enabled = true;
                            view.stage_fx.laser_enabled = true;
                            view.stage_fx.click_ripples_enabled = true;
                            view.stage_fx.keystroke_hud_enabled = true;
                            view.show_banner_with_tone(
                                BannerTone::Success,
                                "已开启全套演示模式：聚光灯 + 激光笔 + 点击波纹 + 按键弹幕",
                                cx,
                            );
                        }
                        view.close_control_center_with_focus(window, cx);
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
                        id: "cc-fx-spotlight",
                        icon: IconName::Eye,
                        label: "聚光灯",
                        shortcut: Some(spot_sc),
                        active: fx.spotlight_enabled,
                        disabled: false,
                        disabled_tip: None,
                    },
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.toggle_stage_spotlight(cx);
                        view.close_control_center_with_focus(window, cx);
                    }),
                ))
                .child(apple_tool_tile(
                    AppleToolTileSpec {
                        id: "cc-fx-laser",
                        icon: IconName::Zap,
                        label: "激光笔",
                        shortcut: Some(laser_sc),
                        active: fx.laser_enabled,
                        disabled: false,
                        disabled_tip: None,
                    },
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.toggle_stage_laser(cx);
                        view.close_control_center_with_focus(window, cx);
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
                        id: "cc-fx-ripples",
                        icon: IconName::Radio,
                        label: "点击波纹",
                        shortcut: None,
                        active: fx.click_ripples_enabled,
                        disabled: false,
                        disabled_tip: None,
                    },
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.stage_fx.click_ripples_enabled = !view.stage_fx.click_ripples_enabled;
                        view.show_banner_note(
                            if view.stage_fx.click_ripples_enabled {
                                "已开启点击波纹涟漪特效（左蓝 / 右橙 / 中金）"
                            } else {
                                "已关闭点击波纹涟漪特效"
                            },
                            cx,
                        );
                        cx.notify();
                    }),
                ))
                .child(apple_tool_tile(
                    AppleToolTileSpec {
                        id: "cc-fx-keystroke",
                        icon: IconName::Keyboard,
                        label: "按键弹幕",
                        shortcut: None,
                        active: fx.keystroke_hud_enabled,
                        disabled: false,
                        disabled_tip: None,
                    },
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.stage_fx.keystroke_hud_enabled = !view.stage_fx.keystroke_hud_enabled;
                        view.show_banner_note(
                            if view.stage_fx.keystroke_hud_enabled {
                                "已开启实时按键弹幕 HUD（默认隐私脱敏）"
                            } else {
                                "已关闭实时按键弹幕 HUD"
                            },
                            cx,
                        );
                        cx.notify();
                    }),
                ))
                .child(apple_tool_tile(
                    AppleToolTileSpec {
                        id: "cc-fx-loupe",
                        icon: IconName::Crosshair,
                        label: "像素准星",
                        shortcut: None,
                        active: fx.pixel_loupe_enabled,
                        disabled: false,
                        disabled_tip: None,
                    },
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.stage_fx.pixel_loupe_enabled = !view.stage_fx.pixel_loupe_enabled;
                        view.show_banner_note(
                            if view.stage_fx.pixel_loupe_enabled {
                                "已开启像素坐标放大镜准星"
                            } else {
                                "已关闭像素坐标放大镜准星"
                            },
                            cx,
                        );
                        cx.notify();
                    }),
                )),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .pt(px(2.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .child("画布光学滤镜")
                        .child(SharedString::from(fx.visual_lens.description())),
                )
                .child(lens_trough),
        )
        .into_any_element()
}
