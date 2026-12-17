//! FullDesk 内置品牌图标可视化选择器（位于「设置 → 常规」，支持零重启实时切换 4 款内置图标）。
//!
//! @author kongweiguang

use gpui_kit::{AnyElement, Context, FontWeight, SharedString, div, prelude::*, px};
use nndesk_domain::BrandIconStyle;

use crate::{
    console::MainConsoleView,
    theme::{
        ThemeTokens,
        ui_surface::{brand_mark_for, set_active_brand_icon_style},
    },
};

/// 渲染「品牌图标样式」4 宫格卡片选择器：像素视界（默认）与蓝/白/黑三款流光金标，点击即刻生效并自动落盘。
pub(crate) fn render_brand_icon_picker_row(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let current = view.ui_prefs.brand_icon_style;
    let mut cards = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_stretch()
        .gap(px(10.0));

    for style in BrandIconStyle::ALL {
        let active = current == style;
        let card_id = SharedString::from(format!("settings-brand-icon-{}", style.as_str()));
        let card_bg = if active {
            theme.selected
        } else {
            theme.surface
        };
        let border_col = if active { theme.accent } else { theme.border };

        cards = cards.child(
            div()
                .id(card_id)
                .flex_1()
                .min_w(px(142.0))
                .p(px(10.0))
                .rounded(theme.radius_panel)
                .border_1()
                .border_color(border_col)
                .bg(card_bg)
                .cursor_pointer()
                .hover(move |s| s.border_color(theme.accent))
                .on_click(cx.listener(move |view, _, _, cx| {
                    let saved = view.commit_ui_prefs_change(
                        |draft| draft.brand_icon_style = style,
                        cx,
                    );
                    if saved {
                        set_active_brand_icon_style(style);
                        cx.notify();
                    }
                }))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(brand_mark_for(36.0, style))
                        .when(active, |row| {
                            row.child(
                                div()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(999.0))
                                    .bg(theme.accent)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.primary_foreground)
                                    .child("当前"),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w_0()
                        .child(
                            div()
                                .text_size(theme.text_sm)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(style.label()),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.muted)
                                .child(style.short_desc()),
                        ),
                ),
        );
    }

    div()
        .w_full()
        .min_w_0()
        .py(px(12.0))
        .border_b_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(theme.text_sm)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("品牌图标样式"),
                )
                .child(
                    div()
                        .text_size(theme.text_xs)
                        .text_color(theme.muted)
                        .child("内置像素视界与蓝 / 白 / 黑三款流光金标，点击即刻零重启切换标题栏、关于页、托盘与任务栏图标"),
                ),
        )
        .child(cards)
        .into_any_element()
}
