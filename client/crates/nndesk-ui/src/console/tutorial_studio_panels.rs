//! 图文教程工作室增强面板：跟鼠平滑放大 MP4 录屏参数卡、AI 模型可视化配置面板（含 Vision 与连通测试）及 MP4 产物状态条。
//!
//! @author kongweiguang

use gpui_kit::{
    AnyElement, App, ClickEvent, Context, ElementId, FontWeight, MouseButton, SharedString, Window,
    assets::IconName,
    component::{
        Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        input::Input,
        switch::Switch,
    },
    div,
    prelude::*,
    px,
};
use nndesk_domain::{
    AutoZoomTriggerMode, TutorialAiConfig, TutorialAiProviderPreset, TutorialDocument,
    TutorialStudioSnapshot, TutorialVideoQualityPreset,
};

use crate::{
    console::{
        MainConsoleView, NoticeKind, tutorial_studio_timeline::render_video_zoom_timeline,
    },
    theme::{
        ThemeTokens,
        ui_surface::{panel_card, soft_tag},
    },
};

/// 同步当前持久化的 `TutorialAiConfig` 至工作台输入框草稿（点击展开 AI 配置面板时调用）。
pub(crate) fn sync_ai_inputs_from_snapshot(
    view: &mut MainConsoleView,
    snap: &TutorialStudioSnapshot,
    window: &mut Window,
    cx: &mut Context<MainConsoleView>,
) {
    let cfg = &snap.ai_config;
    view.fork.tutorial_ai_preset = cfg.provider_preset;
    view.fork.tutorial_ai_vision = cfg.enable_vision;
    let url = if cfg.api_url.trim().is_empty() {
        cfg.provider_preset.default_api_url().to_owned()
    } else {
        cfg.api_url.clone()
    };
    let model = if cfg.model.trim().is_empty() {
        cfg.provider_preset.default_model().to_owned()
    } else {
        cfg.model.clone()
    };
    let key = cfg.api_key.clone();
    view.fork
        .tutorial_ai_url_input
        .update(cx, |s, cx| s.set_value(url, window, cx));
    view.fork
        .tutorial_ai_key_input
        .update(cx, |s, cx| s.set_value(key, window, cx));
    view.fork
        .tutorial_ai_model_input
        .update(cx, |s, cx| s.set_value(model, window, cx));
}

fn collect_ai_config_from_inputs(
    view: &MainConsoleView,
    cx: &Context<MainConsoleView>,
) -> TutorialAiConfig {
    TutorialAiConfig {
        provider_preset: view.fork.tutorial_ai_preset,
        api_url: view
            .fork
            .tutorial_ai_url_input
            .read(cx)
            .value()
            .trim()
            .to_owned(),
        api_key: view
            .fork
            .tutorial_ai_key_input
            .read(cx)
            .value()
            .trim()
            .to_owned(),
        model: view
            .fork
            .tutorial_ai_model_input
            .read(cx)
            .value()
            .trim()
            .to_owned(),
        enable_vision: view.fork.tutorial_ai_vision,
    }
}

/// 构造浅槽分段选择器内的单个等宽段按钮（选中态呈精致浮起卡片，告别满屏高饱和蓝块）。
fn render_record_segment_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    disabled: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .h(px(28.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(if selected {
            theme.border_strong
        } else {
            theme.background.opacity(0.0)
        })
        .bg(if selected {
            theme.surface
        } else {
            theme.background.opacity(0.0)
        })
        .when(selected, |el| el.shadow_sm())
        .when(disabled, |el| el.cursor_not_allowed())
        .when(!disabled, |el| {
            el.cursor_pointer()
                .hover(move |style| {
                    if selected {
                        style
                    } else {
                        style.bg(theme.hover).text_color(theme.foreground)
                    }
                })
                .on_click(on_click)
        })
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(if selected {
            theme.accent
        } else {
            theme.muted
        })
        .child(div().min_w_0().truncate().child(label.into()))
        .into_any_element()
}

/// 构造视觉增强区的整行可点开关行（左主副标题 + 右侧标准 `Switch` 滑块）。
#[allow(clippy::too_many_arguments)]
fn render_record_switch_row(
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    checked: bool,
    disabled: bool,
    theme: ThemeTokens,
    on_row_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_switch_click: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(SharedString::from(format!("{id}-row")))
        .w_full()
        .min_w_0()
        .min_h(px(42.0))
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(7.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .when(disabled, |row| row.cursor_not_allowed())
        .when(!disabled, |row| {
            row.cursor_pointer()
                .hover(move |s| s.bg(theme.hover))
                .on_click(on_row_click)
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.5))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.subtle)
                        .truncate()
                        .child(subtitle),
                ),
        )
        .child(
            div()
                .id(SharedString::from(format!("{id}-switch-wrap")))
                .flex_shrink_0()
                .when(!disabled, |el| {
                    el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, _, cx| cx.stop_propagation())
                })
                .child(
                    Switch::new(SharedString::from(id))
                        .checked(checked)
                        .disabled(disabled)
                        .on_click(on_switch_click),
                ),
        )
        .into_any_element()
}

/// 构造录制范围网格卡片（等宽、双行信息：标题 + 等宽分辨率 + 选中勾标）。
#[allow(clippy::too_many_arguments)]
fn render_record_region_tile(
    id: impl Into<ElementId>,
    icon: IconName,
    title: SharedString,
    meta: SharedString,
    selected: bool,
    disabled: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .h(px(54.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if selected {
            theme.accent
        } else {
            theme.border
        })
        .bg(if selected {
            theme.accent.opacity(if theme.is_dark() { 0.16 } else { 0.08 })
        } else {
            theme.surface_subtle
        })
        .when(disabled, |el| el.cursor_not_allowed())
        .when(!disabled, |el| {
            el.cursor_pointer()
                .hover(move |s| {
                    if selected {
                        s
                    } else {
                        s.border_color(theme.border_strong).bg(theme.hover)
                    }
                })
                .on_click(on_click)
        })
        .flex()
        .flex_col()
        .justify_between()
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            Icon::new(icon)
                                .size(px(12.5))
                                .text_color(if selected { theme.accent } else { theme.muted }),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(px(12.0))
                                .font_weight(if selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if selected {
                                    theme.accent
                                } else {
                                    theme.foreground
                                })
                                .child(title),
                        ),
                )
                .when(selected, |row| {
                    row.child(
                        div()
                            .w(px(15.0))
                            .h(px(15.0))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(theme.accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Check)
                                    .size(px(9.5))
                                    .text_color(theme.primary_foreground),
                            ),
                    )
                }),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_family(ThemeTokens::mono_font_family())
                .text_size(px(10.5))
                .text_color(if selected {
                    theme.accent.opacity(0.85)
                } else {
                    theme.subtle
                })
                .child(meta),
        )
        .into_any_element()
}

/// 渲染「跟鼠平滑放大 MP4 录屏参数」控制卡片（采用 UU 远程 / 控制中心式规整双栏卡片 + 分段槽 + 网格范围选卡）。
pub(crate) fn render_video_record_options_card(
    view: &MainConsoleView,
    snap: &TutorialStudioSnapshot,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let cfg = snap.video_config.clone();
    let enabled = cfg.record_video;
    let record_windows = view.bridge.tutorial_list_record_windows();

    let cfg_master_row = cfg.clone();
    let cfg_master_switch = cfg.clone();

    let mut quality_trough = div()
        .w_full()
        .p(px(3.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface_subtle)
        .flex()
        .items_center()
        .gap(px(3.0));
    for preset in TutorialVideoQualityPreset::ALL {
        let active = cfg.quality_preset == preset;
        let next_cfg = {
            let mut c = cfg.clone();
            c.quality_preset = preset;
            c
        };
        quality_trough = quality_trough.child(render_record_segment_item(
            ("tut-video-quality", preset as usize),
            preset.label(),
            active,
            !enabled,
            theme,
            cx.listener(move |view, _, _, cx| {
                if let Err(err) = view.bridge.tutorial_update_video_config(next_cfg.clone()) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
        ));
    }

    let mut zoom_trough = div()
        .w_full()
        .p(px(3.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface_subtle)
        .flex()
        .items_center()
        .gap(px(3.0));
    for scale in [135u16, 150u16, 175u16, 200u16] {
        let active = cfg.auto_zoom_follow_cursor && cfg.zoom_scale_x100 == scale;
        let next_cfg = {
            let mut c = cfg.clone();
            c.record_video = true;
            c.auto_zoom_follow_cursor = true;
            c.zoom_scale_x100 = scale;
            c
        };
        let label = format!("{:.2}×", f64::from(scale) / 100.0)
            .replace(".00×", ".0×")
            .replace(".50×", ".5×");
        zoom_trough = zoom_trough.child(render_record_segment_item(
            ("tut-zoom-scale", u64::from(scale)),
            label,
            active,
            !enabled,
            theme,
            cx.listener(move |view, _, _, cx| {
                if let Err(err) = view.bridge.tutorial_update_video_config(next_cfg.clone()) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
        ));
    }

    let mut trigger_trough = div()
        .w_full()
        .p(px(3.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface_subtle)
        .flex()
        .items_center()
        .gap(px(3.0));
    for mode in AutoZoomTriggerMode::ALL {
        let active = cfg.zoom_trigger_mode == mode;
        let next_cfg = {
            let mut c = cfg.clone();
            c.record_video = true;
            c.auto_zoom_follow_cursor = true;
            c.zoom_trigger_mode = mode;
            c
        };
        trigger_trough = trigger_trough.child(render_record_segment_item(
            ("tut-zoom-trigger-mode", mode as usize),
            mode.label(),
            active,
            !enabled || !cfg.auto_zoom_follow_cursor,
            theme,
            cx.listener(move |view, _, _, cx| {
                if let Err(err) = view.bridge.tutorial_update_video_config(next_cfg.clone()) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
        ));
    }

    let zoom_status_label = if !enabled {
        "未启用录屏".to_owned()
    } else if cfg.auto_zoom_follow_cursor {
        format!("{:.2}×", cfg.zoom_factor())
            .replace(".00×", ".0×")
            .replace(".50×", ".5×")
    } else {
        "全景 1.0×".to_owned()
    };

    let left_panel = div()
        .flex_1()
        .min_w_0()
        .p(px(14.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(14.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    Icon::new(IconName::SlidersHorizontal)
                        .size(px(13.0))
                        .text_color(theme.accent),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("镜头与画质"),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.muted)
                                .child("画质档位"),
                        )
                        .child(
                            div()
                                .font_family(ThemeTokens::mono_font_family())
                                .text_size(px(11.0))
                                .text_color(theme.subtle)
                                .child(cfg.quality_preset.detail()),
                        ),
                )
                .child(quality_trough),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.muted)
                                .child("跟鼠放大倍率"),
                        )
                        .child(
                            div()
                                .font_family(ThemeTokens::mono_font_family())
                                .text_size(px(11.0))
                                .text_color(theme.subtle)
                                .child(zoom_status_label),
                        ),
                )
                .child(zoom_trough),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.muted)
                                .child("放大触发模式"),
                        )
                        .child(
                            div()
                                .font_family(ThemeTokens::mono_font_family())
                                .text_size(px(11.0))
                                .text_color(theme.subtle)
                                .child("全局热键 Alt+Z"),
                        ),
                )
                .child(trigger_trough)
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.subtle)
                        .child(cfg.zoom_trigger_mode.description()),
                ),
        );

    let cfg_zoom_row = cfg.clone();
    let cfg_zoom_sw = cfg.clone();
    let cfg_hud_row = cfg.clone();
    let cfg_hud_sw = cfg.clone();
    let cfg_sharpen_row = cfg.clone();
    let cfg_sharpen_sw = cfg.clone();
    let cfg_backdrop_row = cfg.clone();
    let cfg_backdrop_sw = cfg.clone();
    let cfg_cursor_row = cfg.clone();
    let cfg_cursor_sw = cfg.clone();
    let cfg_mic_row = cfg.clone();
    let cfg_mic_sw = cfg.clone();
    let cfg_sys_row = cfg.clone();
    let cfg_sys_sw = cfg.clone();

    let right_panel = div()
        .flex_1()
        .min_w_0()
        .p(px(14.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .pb(px(2.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            Icon::new(IconName::Sparkles)
                                .size(px(13.0))
                                .text_color(theme.accent),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("画面与音频增强"),
                        ),
                )
                .child(soft_tag(theme, cfg.audio_mode_label())),
        )
        .child(render_record_switch_row(
            "tut-toggle-auto-zoom",
            "跟鼠平滑放大",
            "点击与操作时柔和推拉聚焦目标区域",
            enabled && cfg.auto_zoom_follow_cursor,
            !enabled,
            theme,
            cx.listener(move |view, _, _, cx| {
                let mut next = cfg_zoom_row.clone();
                next.auto_zoom_follow_cursor = !next.auto_zoom_follow_cursor;
                if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
            cx.listener(move |view, checked: &bool, _, cx| {
                let mut next = cfg_zoom_sw.clone();
                next.auto_zoom_follow_cursor = *checked;
                if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
        ))
        .child(render_record_switch_row(
            "tut-toggle-live-hud",
            "防录屏实况取景框 HUD",
            "实时指示全景/放大跟鼠状态与虚线镜头框，绝不录进 MP4",
            enabled && cfg.show_live_viewfinder_hud,
            !enabled,
            theme,
            cx.listener(move |view, _, _, cx| {
                let mut next = cfg_hud_row.clone();
                next.show_live_viewfinder_hud = !next.show_live_viewfinder_hud;
                if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
            cx.listener(move |view, checked: &bool, _, cx| {
                let mut next = cfg_hud_sw.clone();
                next.show_live_viewfinder_hud = *checked;
                if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
        ))
        .child(render_record_switch_row(
            "tut-toggle-adaptive-sharpen",
            "放大自适应锐化 (CAS)",
            "Catmull-Rom 缩放叠加轻度对比度锐化，抑制文字发虚",
            enabled && cfg.adaptive_sharpen_on_zoom,
            !enabled,
            theme,
            cx.listener(move |view, _, _, cx| {
                let mut next = cfg_sharpen_row.clone();
                next.adaptive_sharpen_on_zoom = !next.adaptive_sharpen_on_zoom;
                if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
            cx.listener(move |view, checked: &bool, _, cx| {
                let mut next = cfg_sharpen_sw.clone();
                next.adaptive_sharpen_on_zoom = *checked;
                if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
        ))
        .child(render_record_switch_row(
            "tut-toggle-promo-backdrop",
            "宣传片圆角画框",
            "默认关闭保持 1:1 原生像素；开启后叠加深色渐变圆角画框",
            enabled && cfg.promo_backdrop,
            !enabled,
            theme,
            cx.listener(move |view, _, _, cx| {
                let mut next = cfg_backdrop_row.clone();
                next.promo_backdrop = !next.promo_backdrop;
                if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
            cx.listener(move |view, checked: &bool, _, cx| {
                let mut next = cfg_backdrop_sw.clone();
                next.promo_backdrop = *checked;
                if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
        ))
        .child(render_record_switch_row(
            "tut-toggle-vector-cursor",
            "锐利矢量光标",
            "输出分辨率实时绘制高对比矢量箭头",
            enabled && cfg.vector_cursor_overlay,
            !enabled,
            theme,
            cx.listener(move |view, _, _, cx| {
                let mut next = cfg_cursor_row.clone();
                next.vector_cursor_overlay = !next.vector_cursor_overlay;
                if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
            cx.listener(move |view, checked: &bool, _, cx| {
                let mut next = cfg_cursor_sw.clone();
                next.vector_cursor_overlay = *checked;
                if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
        ))
        .child(render_record_switch_row(
            "tut-toggle-mic-audio",
            "录制麦克风旁白",
            "同步录入麦克风人声解说（AAC 128k 音轨）",
            enabled && cfg.record_mic_audio,
            !enabled,
            theme,
            cx.listener(move |view, _, _, cx| {
                let mut next = cfg_mic_row.clone();
                next.record_mic_audio = !next.record_mic_audio;
                if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
            cx.listener(move |view, checked: &bool, _, cx| {
                let mut next = cfg_mic_sw.clone();
                next.record_mic_audio = *checked;
                if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
        ))
        .child(render_record_switch_row(
            "tut-toggle-sys-audio",
            "录制系统声音",
            "同步录入电脑演示提示音（WASAPI 环回 AAC 音轨）",
            enabled && cfg.record_system_audio,
            !enabled,
            theme,
            cx.listener(move |view, _, _, cx| {
                let mut next = cfg_sys_row.clone();
                next.record_system_audio = !next.record_system_audio;
                if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
            cx.listener(move |view, checked: &bool, _, cx| {
                let mut next = cfg_sys_sw.clone();
                next.record_system_audio = *checked;
                if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
        ));

    let region_summary = match cfg.capture_region {
        None => "当前：全主屏 · 零越界".to_owned(),
        Some(r) => format!("当前锁定：{} × {} · 零越界", r.width, r.height),
    };

    let cfg_fullscreen = cfg.clone();
    let mut region_tiles: Vec<AnyElement> = Vec::with_capacity(8);
    region_tiles.push(render_record_region_tile(
        "tut-region-fullscreen",
        IconName::Monitor,
        SharedString::from("全主屏"),
        SharedString::from("完整主显示器"),
        cfg.capture_region.is_none(),
        !enabled,
        theme,
        cx.listener(move |view, _, _, cx| {
            let mut next = cfg_fullscreen.clone();
            next.capture_region = None;
            if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                view.show_notice(NoticeKind::Error, err, cx);
            }
            cx.notify();
        }),
    ));
    for (idx, win) in record_windows.into_iter().take(7).enumerate() {
        let active = cfg.capture_region == Some(win.region);
        let next_cfg = {
            let mut c = cfg.clone();
            c.capture_region = Some(win.region);
            c
        };
        region_tiles.push(render_record_region_tile(
            ("tut-region-win", idx),
            IconName::AppWindow,
            SharedString::from(win.title),
            SharedString::from(format!("{} × {}", win.region.width, win.region.height)),
            active,
            !enabled,
            theme,
            cx.listener(move |view, _, _, cx| {
                if let Err(err) = view.bridge.tutorial_update_video_config(next_cfg.clone()) {
                    view.show_notice(NoticeKind::Error, err, cx);
                }
                cx.notify();
            }),
        ));
    }

    let mut region_grid = div().w_full().flex().flex_col().gap(px(8.0));
    let mut iter = region_tiles.into_iter();
    loop {
        let chunk: Vec<AnyElement> = iter.by_ref().take(4).collect();
        if chunk.is_empty() {
            break;
        }
        let missing = 4usize.saturating_sub(chunk.len());
        let mut row = div().w_full().flex().flex_row().gap(px(8.0));
        for tile in chunk {
            row = row.child(tile);
        }
        for _ in 0..missing {
            row = row.child(div().flex_1().min_w_0());
        }
        region_grid = region_grid.child(row);
    }

    let region_panel = div()
        .w_full()
        .p(px(14.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            Icon::new(IconName::Monitor)
                                .size(px(13.0))
                                .text_color(theme.accent),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("锁定录制范围"),
                        ),
                )
                .child(
                    div()
                        .font_family(ThemeTokens::mono_font_family())
                        .text_size(px(11.0))
                        .text_color(theme.subtle)
                        .child(region_summary),
                ),
        )
        .child(region_grid);

    panel_card(theme)
        .w_full()
        .max_w(px(860.0))
        .p(px(18.0))
        .gap(px(14.0))
        .child(
            div()
                .pb(px(12.0))
                .border_b_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .w(px(34.0))
                                .h(px(34.0))
                                .flex_shrink_0()
                                .rounded(px(9.0))
                                .bg(theme.accent.opacity(if theme.is_dark() { 0.18 } else { 0.10 }))
                                .border_1()
                                .border_color(theme.accent.opacity(0.24))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::Video)
                                        .size(px(16.0))
                                        .text_color(theme.accent),
                                ),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .text_size(px(14.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.foreground)
                                                .child("宣传片级跟鼠录屏"),
                                        )
                                        .child(soft_tag(theme, cfg.quality_preset.detail())),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(theme.subtle)
                                        .child("H.264 硬件编码 · 小体积 MP4 · 自动跟鼠聚焦"),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("tut-toggle-record-video-pill")
                        .flex_shrink_0()
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.surface)
                        .cursor_pointer()
                        .hover(move |s| s.border_color(theme.border_strong))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            let mut next = cfg_master_row.clone();
                            next.record_video = !next.record_video;
                            if let Err(err) = view.bridge.tutorial_update_video_config(next) {
                                view.show_notice(NoticeKind::Error, err, cx);
                            }
                            cx.notify();
                        }))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child("同步录 MP4"),
                        )
                        .child(
                            div()
                                .id("tut-toggle-record-video-switch-wrap")
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(|_, _, cx| cx.stop_propagation())
                                .child(
                                    Switch::new("tut-toggle-record-video")
                                        .checked(enabled)
                                        .on_click(cx.listener(move |view, checked: &bool, _, cx| {
                                            let mut next = cfg_master_switch.clone();
                                            next.record_video = *checked;
                                            if let Err(err) =
                                                view.bridge.tutorial_update_video_config(next)
                                            {
                                                view.show_notice(NoticeKind::Error, err, cx);
                                            }
                                            cx.notify();
                                        })),
                                ),
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .gap(px(12.0))
                .when(!enabled, |row| row.opacity(0.52))
                .child(left_panel)
                .child(right_panel),
        )
        .child(
            div()
                .w_full()
                .when(!enabled, |el| el.opacity(0.52))
                .child(region_panel),
        )
        .into_any_element()
}

/// 渲染可视化 AI 模型配置面板（一键预设 DeepSeek/通义千问/豆包/OpenAI/Ollama + Vision 开关 + 连通性测试 + 保存）。
pub(crate) fn render_ai_config_panel(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let testing = view.fork.tutorial_ai_testing;
    let vision_on = view.fork.tutorial_ai_vision;

    let mut presets_row = div().flex().items_center().flex_wrap().gap(px(6.0));
    for preset in TutorialAiProviderPreset::ALL {
        let active = view.fork.tutorial_ai_preset == preset;
        let btn = Button::new(("tut-ai-preset", preset as usize))
            .xsmall()
            .label(preset.label())
            .on_click(cx.listener(move |view, _, window, cx| {
                view.fork.tutorial_ai_preset = preset;
                if preset != TutorialAiProviderPreset::Custom {
                    let url = preset.default_api_url().to_owned();
                    let model = preset.default_model().to_owned();
                    view.fork.tutorial_ai_vision = preset.default_vision_enabled();
                    view.fork
                        .tutorial_ai_url_input
                        .update(cx, |s, cx| s.set_value(url, window, cx));
                    view.fork
                        .tutorial_ai_model_input
                        .update(cx, |s, cx| s.set_value(model, window, cx));
                }
                cx.notify();
            }));
        presets_row = presets_row.child(if active { btn.primary() } else { btn.ghost() });
    }

    let vision_btn = Button::new("tut-ai-vision-toggle")
        .xsmall()
        .label(if vision_on {
            "多模态看图（Vision）：已开启"
        } else {
            "多模态看图（Vision）：已关闭"
        })
        .on_click(cx.listener(|view, _, _, cx| {
            view.fork.tutorial_ai_vision = !view.fork.tutorial_ai_vision;
            cx.notify();
        }));
    let vision_btn = if vision_on {
        vision_btn.primary()
    } else {
        vision_btn.ghost()
    };

    panel_card(theme)
        .w_full()
        .max_w(px(860.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(theme.text_heading)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("外部 AI 模型与多模态看图配置（OpenAI 兼容接口）"),
                )
                .child(
                    Button::new("tut-ai-panel-close")
                        .ghost()
                        .xsmall()
                        .label("收起")
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.fork.tutorial_ai_panel_open = false;
                            cx.notify();
                        })),
                ),
        )
        .child(
            div()
                .text_size(theme.text_xs)
                .text_color(theme.muted)
                .child("未配置时默认使用零依赖本地离线智能整理；填入任意 OpenAI 兼容接口即可自动润色步骤文案，开启 Vision 后将把步骤截图一并发给大模型识别自绘按钮。"),
        )
        .child(presets_row)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(74.0))
                                .text_size(theme.text_xs)
                                .text_color(theme.muted)
                                .child("接口地址"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .child(Input::new(&view.fork.tutorial_ai_url_input)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(74.0))
                                .text_size(theme.text_xs)
                                .text_color(theme.muted)
                                .child("API Key"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .child(Input::new(&view.fork.tutorial_ai_key_input)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(74.0))
                                .text_size(theme.text_xs)
                                .text_color(theme.muted)
                                .child("模型名称"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .child(Input::new(&view.fork.tutorial_ai_model_input)),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(vision_btn)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            Button::new("tut-ai-test-conn")
                                .ghost()
                                .small()
                                .disabled(testing)
                                .label(if testing {
                                    "正在测试…"
                                } else {
                                    "测试连通性"
                                })
                                .on_click(cx.listener(|view, _, _, cx| {
                                    let cfg = collect_ai_config_from_inputs(view, cx);
                                    view.fork.tutorial_ai_testing = true;
                                    let bridge = view.bridge.clone();
                                    cx.notify();
                                    cx.spawn(async move |this, cx| {
                                        let result = cx
                                            .background_executor()
                                            .spawn(async move {
                                                bridge.tutorial_test_ai_connection(cfg)
                                            })
                                            .await;
                                        let _ = this.update(cx, |view, cx| {
                                            view.fork.tutorial_ai_testing = false;
                                            match result {
                                                Ok(msg) => view.show_notice(
                                                    NoticeKind::Success,
                                                    msg,
                                                    cx,
                                                ),
                                                Err(err) => view.show_notice(
                                                    NoticeKind::Error,
                                                    err,
                                                    cx,
                                                ),
                                            }
                                            cx.notify();
                                        });
                                    })
                                    .detach();
                                })),
                        )
                        .child(
                            Button::new("tut-ai-save-cfg")
                                .primary()
                                .small()
                                .label("保存配置")
                                .on_click(cx.listener(|view, _, _, cx| {
                                    let cfg = collect_ai_config_from_inputs(view, cx);
                                    match view.bridge.tutorial_update_ai_config(cfg) {
                                        Ok(next) => {
                                            view.fork.tutorial_ai_panel_open = false;
                                            view.show_notice(
                                                NoticeKind::Success,
                                                if next.external_ai_configured {
                                                    "AI 模型配置已保存，点击「AI 整理」即生效"
                                                } else {
                                                    "已保存（当前未填完整外部密钥，将使用离线智能引擎）"
                                                },
                                                cx,
                                            );
                                        }
                                        Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                                    }
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .into_any_element()
}

/// 渲染编辑态/录制态的跟鼠放大 MP4 视频实时状态条或已生成视频产物卡片（含可视化缩放时间轴与无损重渲染）。
pub(crate) fn render_video_artifact_banner(
    view: &MainConsoleView,
    snap: &TutorialStudioSnapshot,
    doc: &TutorialDocument,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> Option<AnyElement> {
    if snap.video_recording_active {
        let secs = snap.video_elapsed_ms / 1000;
        let clock = format!("{:02}:{:02}", secs / 60, secs % 60);
        let cur_zoom = f64::from(snap.video_current_zoom_x100.max(100)) / 100.0;
        let live_camera_badge = if snap.video_camera_manual_locked {
            format!("Alt+Z 手动锁定 {cur_zoom:.2}×")
        } else if snap.video_camera_following || snap.video_current_zoom_x100 > 103 {
            let hold_sec = (snap.video_camera_remaining_hold_ms as f64) / 1000.0;
            format!("已放大 {cur_zoom:.2}× · 跟鼠中 (余 {hold_sec:.1}s)")
        } else {
            "全景 1.0×".to_owned()
        };
        let is_locked = snap.video_camera_manual_locked;
        return Some(
            div()
                .px(px(12.0))
                .py(px(8.0))
                .rounded(theme.radius_ctrl)
                .border_1()
                .border_color(if snap.video_camera_following || is_locked {
                    theme.accent
                } else {
                    theme.border_strong
                })
                .bg(theme.surface_subtle)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(theme.text_xs)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.accent)
                                .child(format!(
                                    "● 录制中 · {clock} · {} 帧",
                                    snap.video_frames_encoded
                                )),
                        )
                        .child(soft_tag(theme, live_camera_badge)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            Button::new("tut-live-toggle-manual-zoom")
                                .ghost()
                                .xsmall()
                                .label(if is_locked {
                                    "Alt+Z 恢复全景"
                                } else {
                                    "Alt+Z 手动放大"
                                })
                                .on_click(cx.listener(|view, _, _, cx| {
                                    if let Err(err) =
                                        view.bridge.tutorial_toggle_live_camera_zoom()
                                    {
                                        view.show_notice(NoticeKind::Error, err, cx);
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(soft_tag(theme, snap.video_config.audio_mode_label()))
                        .child(soft_tag(theme, snap.video_config.quality_preset.label())),
                )
                .into_any_element(),
        );
    }

    if let Some(video) = &doc.video_artifact {
        let size_mb = (video.file_size_bytes as f64) / (1024.0 * 1024.0);
        let secs = video.duration_ms / 1000;
        let clock = format!("{:02}:{:02}", secs / 60, secs % 60);
        let reveal_path = video.full_path.clone();
        let show_timeline = !video.zoom_segments.is_empty() || video.raw_source_path.is_some();
        return Some(
            div()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(theme.radius_ctrl)
                .border_1()
                .border_color(theme.success)
                .bg(theme.surface_subtle)
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(soft_tag(
                                    theme,
                                    if video.auto_zoom_used {
                                        "MP4 跟鼠放大"
                                    } else {
                                        "MP4 视频"
                                    },
                                ))
                                .child(soft_tag(
                                    theme,
                                    if video.has_audio {
                                        if video.audio_summary.is_empty() {
                                            "含 AAC 音轨".to_owned()
                                        } else {
                                            video.audio_summary.clone()
                                        }
                                    } else {
                                        "纯画面无音轨".to_owned()
                                    },
                                ))
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(theme.text_xs)
                                        .text_color(theme.foreground)
                                        .truncate()
                                        .child(format!(
                                            "{} · {}×{} @ {}fps · {} · {:.2} MB · {}",
                                            video.file_name,
                                            video.width,
                                            video.height,
                                            video.fps,
                                            clock,
                                            size_mb,
                                            video.encoder_label
                                        )),
                                ),
                        )
                        .child(
                            Button::new("tut-reveal-video-mp4")
                                .ghost()
                                .xsmall()
                                .icon(IconName::FolderOpen)
                                .label("打开视频目录")
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if let Err(err) = view.bridge.tutorial_reveal_export(&reveal_path)
                                    {
                                        view.show_notice(NoticeKind::Error, err, cx);
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .when(show_timeline, |col| {
                    col.child(render_video_zoom_timeline(view, video, theme, cx))
                })
                .into_any_element(),
        );
    }

    snap.video_last_warning.as_ref().map(|warn| {
        div()
            .px(px(12.0))
            .py(px(7.0))
            .rounded(theme.radius_ctrl)
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface_subtle)
            .text_size(theme.text_xs)
            .text_color(theme.muted)
            .child(format!("视频录屏提示：{warn}"))
            .into_any_element()
    })
}
