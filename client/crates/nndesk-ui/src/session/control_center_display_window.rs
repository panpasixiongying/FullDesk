//! 控制中心「显示」分页下半部卡片：虚拟显示器（独占虚拟屏切换/退出 + 关闭扩展虚拟屏）与窗口缩放形态。
//!
//! 拆离自 `control_center_display.rs` 以保持每个源码文件严格 `<= 500` 行高内聚。
//!
//! @author kongweiguang

use gpui_kit::{AnyElement, Context, SharedString, assets::IconName, div, prelude::*, px};
use nndesk_application::ports::media::VirtualDisplaySpec;

use crate::{
    session::{
        RemoteSessionView,
        capabilities::{BannerTone, SessionFeature, compute_crisp_window_resolution_target},
        capture_policy::can_restore_physical_displays,
        control_center_clarity::render_follow_local_dpi_row,
        control_center_display::{MINI_OPACITY_STEPS, is_flyout_resolution_selected},
        control_center_kit::{
            AppleSwitchRowSpec, apple_action_button, apple_group_card, apple_section_header,
            apple_segment_item, apple_segmented_trough, apple_switch_row,
        },
        display_resolution_model::{
            build_clean_resolution_candidates, format_clean_resolution_label,
            resolve_virtual_display_footer_actions,
        },
        video_canvas::{ScaleMode, ViewportGeometry},
    },
    theme::ThemeTokens,
};

/// 展开「指定分辨率」网格所需的只读参数包。
pub(super) struct CustomResolutionGridSpec {
    pub active_id: u16,
    pub is_virtual: bool,
    pub current_res: (u32, u32),
    pub baseline_res: (u32, u32),
    pub custom_selected: Option<(u32, u32)>,
}

/// 渲染展开后的「指定分辨率」两列可滚动 `{W} × {H}` 网格。
pub(super) fn render_custom_resolution_grid(
    view: &RemoteSessionView,
    spec: CustomResolutionGridSpec,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    let CustomResolutionGridSpec {
        active_id,
        is_virtual,
        current_res,
        baseline_res,
        custom_selected,
    } = spec;
    let fallback_hz = view.snapshot.profile.target_fps.clamp(30, 240);
    let reported = view.bridge.available_display_modes(active_id);
    let candidates = build_clean_resolution_candidates(
        &reported,
        is_virtual,
        &[
            (current_res.0, current_res.1, fallback_hz),
            (baseline_res.0, baseline_res.1, fallback_hz),
        ],
    );
    let mut grid = div()
        .id("cc-disp-res-grid")
        .max_h(px(156.0))
        .overflow_y_scroll()
        .p(px(4.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .flex()
        .flex_col()
        .gap(px(4.0));

    for pair in candidates.chunks(2) {
        let mut row = div().flex().items_center().gap(px(4.0));
        for mode in pair {
            let (w, h, hz) = (mode.width, mode.height, mode.refresh_hz);
            let selected = is_flyout_resolution_selected(
                custom_selected,
                view.adaptive_window_resolution,
                current_res,
                (w, h),
            );
            row = row.child(apple_segment_item(
                SharedString::from(format!("cc-res-{w}x{h}")),
                format_clean_resolution_label(w, h),
                selected,
                false,
                theme,
                cx.listener(move |view, _, window, cx| {
                    view.apply_remote_display_mode(active_id, w, h, hz, cx);
                    view.close_control_center_with_focus(window, cx);
                }),
            ));
        }
        if pair.len() == 1 {
            row = row.child(div().flex_1());
        }
        grid = grid.child(row);
    }
    grid.into_any_element()
}

/// 常用系统 DPI 缩放百分比档位。
const DISPLAY_SCALE_STEPS: [u16; 5] = [100, 125, 150, 175, 200];
/// 展开后的高分屏 DPI 缩放档位。
const EXTRA_SCALE_STEPS: [u16; 3] = [225, 250, 300];

/// 渲染「系统缩放 (DPI)」分段选择与高分扩展缩放卡片。
pub(super) fn render_scale_card(
    view: &RemoteSessionView,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    let active_id = view.snapshot.active_display_id.unwrap_or(0);
    let active_display = view.snapshot.displays.iter().find(|d| d.id == active_id).or_else(|| view.snapshot.displays.first());
    let is_virtual = active_display.is_some_and(|d| d.is_virtual);
    let current_scale = active_display
        .map(|d| if d.dpi_scale_percent > 0 { d.dpi_scale_percent } else { d.scale_percent })
        .unwrap_or(100);
    let scale_cap = view.feature_capability(SessionFeature::DisplayScaleSwitch);
    let disabled_reason = scale_cap
        .disabled_reason
        .clone()
        .unwrap_or_else(|| "远端暂不支持调整系统缩放比例".to_owned());

    let mut trough = apple_segmented_trough(theme);
    for pct in DISPLAY_SCALE_STEPS {
        let reason = disabled_reason.clone();
        trough = trough.child(apple_segment_item(
            SharedString::from(format!("cc-scale-{pct}")),
            format!("{pct}%"),
            current_scale == pct,
            !scale_cap.enabled,
            theme,
            cx.listener(move |view, _, window, cx| {
                if scale_cap.enabled {
                    view.apply_remote_display_scale(active_id, pct, cx);
                    view.close_control_center_with_focus(window, cx);
                } else {
                    view.show_banner_with_tone(BannerTone::Info, reason.clone(), cx);
                }
            }),
        ));
    }

    let is_high_dpi_active = EXTRA_SCALE_STEPS.contains(&current_scale);
    let extra_expanded = is_high_dpi_active || view.control_center.show_more_scales;

    apple_group_card(theme)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(apple_section_header(
                    theme,
                    "系统缩放 (DPI)",
                    Some(SharedString::from(format!("{current_scale}%"))),
                ))
                .when(scale_cap.enabled, |hdr| {
                    if is_high_dpi_active {
                        hdr.child(
                            div()
                                .px(px(6.0))
                                .py(px(2.0))
                                .text_size(px(10.5))
                                .text_color(theme.subtle)
                                .child("高倍缩放"),
                        )
                    } else {
                        hdr.child(
                            div()
                                .id("cc-scale-more-toggle")
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .text_size(px(10.5))
                                .text_color(theme.accent)
                                .hover(move |s| s.bg(theme.hover))
                                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.control_center.show_more_scales =
                                        !view.control_center.show_more_scales;
                                    cx.notify();
                                }))
                                .child(if view.control_center.show_more_scales {
                                    "收起"
                                } else {
                                    "更多"
                                }),
                        )
                    }
                }),
        )
        .child(trough)
        .when(extra_expanded && scale_cap.enabled, |card| {
            let mut extra_trough = apple_segmented_trough(theme);
            for pct in EXTRA_SCALE_STEPS {
                extra_trough = extra_trough.child(apple_segment_item(
                    SharedString::from(format!("cc-scale-extra-{pct}")),
                    format!("{pct}%"),
                    current_scale == pct,
                    false,
                    theme,
                    cx.listener(move |view, _, window, cx| {
                        view.apply_remote_display_scale(active_id, pct, cx);
                        view.close_control_center_with_focus(window, cx);
                    }),
                ));
            }
            card.child(extra_trough)
        })
        .child(render_follow_local_dpi_row(
            view,
            active_id,
            is_virtual,
            scale_cap.enabled,
            disabled_reason,
            theme,
            cx,
        ))
        .into_any_element()
}

/// 渲染「虚拟显示器」卡片（独占虚拟屏切换/退出 + 关闭扩展虚拟屏，支持降级兜底恢复物理屏）。
pub(super) fn render_virtual_display_card(
    view: &RemoteSessionView,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    let footer = resolve_virtual_display_footer_actions(&view.snapshot.displays);
    let has_virtual = view.snapshot.displays.iter().any(|d| d.is_virtual);
    let vd_cap = view.feature_capability(SessionFeature::VirtualDisplay);
    let local_spec = view.local_display_spec;
    let can_restore = can_restore_physical_displays(vd_cap.enabled, has_virtual);
    let disabled_reason = vd_cap
        .disabled_reason
        .clone()
        .unwrap_or_else(|| "远端尚未安装虚拟屏驱动，请在被控端「设置 → 驱动」一键安装".to_owned());

    let mut card = apple_group_card(theme).child(apple_section_header(
        theme,
        "虚拟显示器",
        (!vd_cap.enabled).then(|| SharedString::from(vd_cap.badge_or_default())),
    ));

    let mut actions = div().flex().items_center().gap(px(6.0));
    if footer.in_super_screen {
        let reason = disabled_reason.clone();
        actions = actions.child(div().flex_1().child(apple_action_button(
            "cc-vd-exit-exclusive",
            Some(IconName::Monitor),
            "退出独占虚拟屏",
            false,
            !can_restore,
            theme,
            cx.listener(move |view, _, window, cx| {
                if can_restore {
                    view.restore_physical_displays(window, cx);
                } else {
                    view.show_banner_with_tone(BannerTone::Info, reason.clone(), cx);
                }
            }),
        )));
    } else {
        // 窗口模式下默认「1:1 满窗」：直接按扣除本地任务栏与顶栏后的画布净物理像素申请独占虚拟屏，
        // 一打开即逐像素 1:1 锐利且完整露出远端任务栏！
        let (vd_w, vd_h, enable_adaptive) = if view.scale_mode == ScaleMode::CrispOneToOneFill
            && !view.fullscreen_hud.is_active()
            && let Some(bounds) = view.canvas_bounds
            && let Some((cw, ch)) = compute_crisp_window_resolution_target(
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
                view.window_scale_factor,
                None,
            ) {
            (cw, ch, true)
        } else {
            (local_spec.width, local_spec.height, false)
        };
        let vd_spec = VirtualDisplaySpec::super_screen(vd_w, vd_h, local_spec.refresh_hz);
        let reason = disabled_reason;
        actions = actions.child(div().flex_1().child(apple_action_button(
            "cc-vd-enter-exclusive",
            Some(IconName::Sparkles),
            "切换至独占虚拟屏",
            false,
            !vd_cap.enabled,
            theme,
            cx.listener(move |view, _, window, cx| {
                if vd_cap.enabled {
                    if view.request_virtual_display(vd_spec, None, Some(window), cx)
                        && enable_adaptive
                    {
                        view.adaptive_window_resolution = true;
                        view.last_adaptive_target = Some((vd_w, vd_h));
                    }
                } else {
                    view.show_banner_with_tone(BannerTone::Info, reason.clone(), cx);
                }
            }),
        )));
        if footer.show_close_extend_virtual {
            actions = actions.child(div().flex_1().child(apple_action_button(
                "cc-vd-close-extend",
                Some(IconName::X),
                "关闭扩展虚拟屏",
                false,
                !can_restore,
                theme,
                cx.listener(move |view, _, window, cx| {
                    if can_restore {
                        view.restore_physical_displays(window, cx);
                    }
                }),
            )));
        }
    }

    card = card.child(actions);
    card.into_any_element()
}

/// 渲染「窗口与缩放」卡片（适应窗口 / 1:1 原始像素 + 窗口置顶 + 紧凑小窗 + 小窗不透明度）。
pub(super) fn render_window_card(
    view: &RemoteSessionView,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    let current_opacity_pct = (view.window_opacity * 100.0).round() as u8;
    let mut opacity_trough = apple_segmented_trough(theme);
    for pct in MINI_OPACITY_STEPS {
        let target = f32::from(pct) / 100.0;
        opacity_trough = opacity_trough.child(apple_segment_item(
            SharedString::from(format!("cc-win-op-{pct}")),
            format!("{pct}%"),
            current_opacity_pct == pct,
            false,
            theme,
            cx.listener(move |view, _, _, cx| {
                view.set_window_opacity(target, cx);
            }),
        ));
    }

    let res = view.effective_resolution();
    let is_pixel_exact = view.canvas_bounds.is_some_and(|bounds| {
        ViewportGeometry::new_with_scale_factor(
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
            res.0,
            res.1,
            view.scale_mode,
            view.window_scale_factor,
        )
        .is_pixel_exact_one_to_one()
    });
    let scale_badge = match view.scale_mode {
        ScaleMode::CrispOneToOneFill if is_pixel_exact => "逐像素 1:1 锐利",
        ScaleMode::CrispOneToOneFill => "完整防裁切",
        ScaleMode::NativeOneToOne if view.native_viewport_locked => "原始 1:1 · 视口固定",
        ScaleMode::NativeOneToOne => "原始 1:1 · 边缘随动",
        ScaleMode::Fit => "整屏缩放",
    };
    let scale_hint = match view.scale_mode {
        ScaleMode::CrispOneToOneFill => {
            "默认推荐：自动把远端分辨率调整到窗口可用大小，画面完整不裁切、文字清晰，不需要拖动"
        }
        ScaleMode::Fit => {
            "不改远端分辨率，把整张远端桌面缩小放进窗口，适合临时看全貌；非整数缩放文字可能略模糊"
        }
        ScaleMode::NativeOneToOne if view.native_viewport_locked => {
            "视口已固定：鼠标滑近边缘不再自动平移边界，便于清晰稳定录制当前画面；仍可用 Alt+滚轮 微调取景位置"
        }
        ScaleMode::NativeOneToOne => {
            "清晰优先：不改远端分辨率，按原始像素 1:1 显示；画面比窗口大时，鼠标移近下/右边缘会自动平移，也可 Alt+滚轮"
        }
    };

    let mut card = apple_group_card(theme)
        .child(apple_section_header(
            theme,
            "窗口与缩放",
            Some(SharedString::from(scale_badge)),
        ))
        .child(
            apple_segmented_trough(theme)
                .child(apple_segment_item(
                    "cc-win-crisp-fill",
                    "1:1 满窗",
                    view.scale_mode == ScaleMode::CrispOneToOneFill,
                    false,
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.set_scale_mode(ScaleMode::CrispOneToOneFill, Some(window), cx);
                    }),
                ))
                .child(apple_segment_item(
                    "cc-win-fit",
                    "适应窗口",
                    view.scale_mode == ScaleMode::Fit,
                    false,
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.set_scale_mode(ScaleMode::Fit, Some(window), cx);
                    }),
                ))
                .child(apple_segment_item(
                    "cc-win-native",
                    "1:1 原始",
                    view.scale_mode == ScaleMode::NativeOneToOne,
                    false,
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.set_scale_mode(ScaleMode::NativeOneToOne, Some(window), cx);
                    }),
                )),
        )
        .child(
            div()
                .px(px(2.0))
                .text_size(px(10.5))
                .text_color(theme.muted)
                .child(scale_hint),
        );

    if view.scale_mode == ScaleMode::NativeOneToOne {
        card = card.child(apple_switch_row(
            AppleSwitchRowSpec {
                id: "cc-win-native-lock",
                label: SharedString::from("固定视口"),
                subtitle: Some(SharedString::from(
                    "锁定当前画面边界，关闭鼠标边缘滑动（录屏推荐，仍可 Alt+滚轮 微调）",
                )),
                checked: view.native_viewport_locked,
                disabled: false,
                disabled_badge: None,
            },
            theme,
            cx.listener(|view, _, _, cx| {
                view.toggle_native_viewport_locked(cx);
            }),
            None,
        ));
    }

    card.child(apple_switch_row(
            AppleSwitchRowSpec {
                id: "cc-win-top",
                label: SharedString::from("窗口置顶"),
                subtitle: None,
                checked: view.always_on_top,
                disabled: false,
                disabled_badge: None,
            },
            theme,
            cx.listener(|view, _, _, cx| {
                view.toggle_always_on_top(cx);
            }),
            None,
        ))
        .child(apple_switch_row(
            AppleSwitchRowSpec {
                id: "cc-win-mini",
                label: SharedString::from("紧凑小窗"),
                subtitle: Some(SharedString::from("悬浮小窗模式，便捷边看边操作")),
                checked: view.mini_window_mode,
                disabled: false,
                disabled_badge: None,
            },
            theme,
            cx.listener(|view, _, window, cx| {
                view.toggle_mini_window_mode(window, cx);
            }),
            None,
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .pt(px(2.0))
                .child(apple_section_header(
                    theme,
                    "小窗不透明度",
                    Some(SharedString::from(format!("{current_opacity_pct}%"))),
                ))
                .child(opacity_trough),
        )
        .into_any_element()
}
