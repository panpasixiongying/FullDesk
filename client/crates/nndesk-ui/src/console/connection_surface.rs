//! 快速连接与已保存设备共用的双屏连接区。插画单独裁切，保证输入框和设备菜单可以正常弹出。
//!
//! @author kongweiguang

use std::sync::{Arc, OnceLock};

use gpui_kit::{
    Animation, AnimationExt as _, App, Div, FontWeight, Image, ImageFormat, Pixels,
    assets::IconName, component::Icon, div, img, prelude::*, px, relative,
};

use crate::theme::{ThemeTokens, UI_TRANSITION_DURATION, is_motion_allowed};

/// 较矮的窗口只压缩首屏留白，保留字号、开关和输入控件的命中区。
pub(super) fn for_viewport(mut theme: ThemeTokens, height: Pixels) -> ThemeTokens {
    if height < px(600.0) {
        theme.metrics.main_padding_y = px(12.0);
        theme.metrics.panel_padding = px(14.0);
        theme.metrics.section_gap = px(10.0);
    }
    theme
}

/// 仅首次显示时创建图片，避免每次节点状态刷新都生成新的 GPU 资源。
fn artwork(cache: &'static OnceLock<Arc<Image>>, png: &'static [u8]) -> Arc<Image> {
    cache
        .get_or_init(|| Arc::new(Image::from_bytes(ImageFormat::Png, png.to_vec())))
        .clone()
}

/// 两套主题用相同的深色底与高对比度前景，插画等比例靠右并给窄窗的操作区让位。
pub(super) fn connection_panel(theme: ThemeTokens, cx: &App) -> Div {
    static LINK: OnceLock<Arc<Image>> = OnceLock::new();
    let image = artwork(
        &LINK,
        include_bytes!("../../../../resources/console/link.png"),
    );
    let illustration = div()
        .absolute()
        .right_0()
        .top_0()
        .w(relative(0.68))
        .max_w(px(464.0))
        .aspect_ratio(464.0 / 176.0)
        .child(img(image).size_full());
    // 只淡入插画，首帧即能输入。过渡结束后无需在空闲时持续刷新窗口。
    let illustration = if is_motion_allowed(cx) {
        illustration
            .with_animation(
                "connection-art-enter",
                Animation::new(UI_TRANSITION_DURATION),
                |art, progress| art.opacity(progress),
            )
            .into_any_element()
    } else {
        illustration.into_any_element()
    };
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .min_w_0()
        .p(theme.metrics.main_padding_y)
        .gap(theme.metrics.section_gap)
        .rounded(theme.radius_window)
        .bg(theme.hero_canvas_bg)
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(theme.radius_window)
                .overflow_hidden()
                .child(illustration),
        )
}

/// 两张协助卡共用标题与图标槽，右侧留给该区域的主开关或扫描操作。
pub(super) fn card_heading(theme: ThemeTokens, icon: IconName, title: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap(theme.metrics.gap)
        .text_size(theme.text_heading)
        .text_color(theme.foreground)
        .font_weight(FontWeight::SEMIBOLD)
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(theme.metrics.control_height_sm)
                .bg(theme.accent_soft)
                .rounded(theme.radius_ctrl)
                .child(
                    Icon::new(icon)
                        .size(theme.metrics.icon_size)
                        .text_color(theme.accent),
                ),
        )
        .child(title)
}

/// 发现列表为空时显示同网段提示，重新扫描按钮始终保留在卡片右上角。
pub(super) fn discovery_empty(theme: ThemeTokens) -> Div {
    static DISCOVERY: OnceLock<Arc<Image>> = OnceLock::new();
    let image = artwork(
        &DISCOVERY,
        include_bytes!("../../../../resources/console/discovery.png"),
    );
    div()
        .flex_1()
        .min_h(px(134.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(theme.metrics.gap_sm)
        .text_center()
        .text_size(theme.text_xs)
        .text_color(theme.muted)
        .child(img(image).w(px(142.0)).h(px(66.0)))
        .child(
            div()
                .text_size(theme.text_body)
                .text_color(theme.foreground)
                .child("暂未发现其他设备"),
        )
        .child("在同一局域网的另一台电脑上打开 FullDesk")
}
