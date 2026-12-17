//! 图文教程单步截图二次标注与局部裁剪交互画板（马赛克隐私打码 / 红框圈注 / 红色指示箭头 / 局部裁剪）。
//!
//! 交互设计原则（零学习成本）：
//! - 工具栏直接内嵌在对应步骤卡片截图上方，提供 4 个语义清晰的分段工具按钮 + 动态 1 行操作提示；
//! - 在下方截图区域内按住鼠标左键直接拖动框选，松手即刻基于原始底图无损重绘并落盘，同时在拖拽过程中
//!   叠加半透明实时选区框，精准对齐 `ObjectFit::Contain` 实际成像矩形，绝不发生坐标偏移；
//! - 所有标注/裁剪操作均通过 `ForkUiBridge` 执行，零 `std::fs` / 平台 API 耦合。
//!
//! @author kongweiguang

use std::sync::Arc;

use gpui_kit::{
    AnyElement, Bounds, Context, FontWeight, Image, ImageFormat, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Point, SharedString, canvas, div, img, point,
    prelude::*, px, rgb, size,
};
use nndesk_domain::TutorialStep;
use uuid::Uuid;

use crate::{
    console::{MainConsoleView, NoticeKind},
    fork::TutorialAnnotateTool,
    theme::{
        ThemeTokens,
        ui_surface::soft_tag,
    },
};
use gpui_kit::{
    assets::IconName,
    component::{
        Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
    },
};

/// 从 PNG IHDR 头快速解析原始像素宽高（无需整图解码，供 `ObjectFit::Contain` 精确换算点击坐标）。
fn parse_png_dimensions(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() >= 24 && &png[0..8] == b"\x89PNG\r\n\x1a\n" {
        let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    None
}

/// 根据容器实际 `Bounds` 与 PNG 真实宽高，计算 `ObjectFit::Contain` 居中成像的精确矩形。
fn compute_contained_rect(bounds: Bounds<Pixels>, img_dims: (u32, u32)) -> Bounds<Pixels> {
    let bw = f32::from(bounds.size.width).max(1.0);
    let bh = f32::from(bounds.size.height).max(1.0);
    let iw = img_dims.0.max(1) as f32;
    let ih = img_dims.1.max(1) as f32;
    let scale = (bw / iw).min(bh / ih);
    let dw = (iw * scale).max(1.0);
    let dh = (ih * scale).max(1.0);
    let ox = f32::from(bounds.origin.x) + (bw - dw) * 0.5;
    let oy = f32::from(bounds.origin.y) + (bh - dh) * 0.5;
    Bounds::new(point(px(ox), px(oy)), size(px(dw), px(dh)))
}

fn point_to_norm_10000(pt: Point<Pixels>, rect: Bounds<Pixels>) -> (u16, u16) {
    let rx = f32::from(pt.x - rect.origin.x) / f32::from(rect.size.width).max(1.0);
    let ry = f32::from(pt.y - rect.origin.y) / f32::from(rect.size.height).max(1.0);
    let nx = (rx.clamp(0.0, 1.0) * 10_000.0).round() as u16;
    let ny = (ry.clamp(0.0, 1.0) * 10_000.0).round() as u16;
    (nx.min(10_000), ny.min(10_000))
}

/// 渲染步骤卡片内的「隐私打码 / 红框 / 箭头 / 裁剪」完整交互工作区（工具栏 + 可拖拽截图画板）。
pub(crate) fn render_step_annotation_workspace(
    view: &MainConsoleView,
    step: &TutorialStep,
    png_bytes: Vec<u8>,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let step_id = step.id;
    let active_tool = view.fork.tutorial_annotate_tool;
    let img_dims = parse_png_dimensions(&png_bytes).unwrap_or((1280, 720));
    let image_arc = Arc::new(Image::from_bytes(ImageFormat::Png, png_bytes));
    let has_annotations = !step.annotations.is_empty();
    let has_crop = step.crop.is_some();

    // 1. 顶部工具栏：4 工具分段选择 + 撤销/清空/重置裁剪/完成
    let mut tool_group = div()
        .p(px(3.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .flex()
        .items_center()
        .gap(px(4.0));
    for tool in TutorialAnnotateTool::ALL {
        let selected = active_tool == tool;
        tool_group = tool_group.child(
            div()
                .id(("tut-ann-tool", tool as usize))
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .bg(if selected {
                    theme.accent
                } else {
                    theme.background.opacity(0.0)
                })
                .text_size(px(11.5))
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if selected {
                    theme.primary_foreground
                } else {
                    theme.foreground
                })
                .hover(move |s| {
                    if selected {
                        s
                    } else {
                        s.bg(theme.hover)
                    }
                })
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.fork.tutorial_annotate_tool = tool;
                    view.fork.clear_annotation_drag();
                    cx.notify();
                }))
                .child(tool.label()),
        );
    }

    let toolbar = div()
        .p(px(10.0))
        .rounded(theme.radius_ctrl)
        .border_1()
        .border_color(theme.accent)
        .bg(theme.surface_subtle)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(tool_group)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            Button::new(SharedString::from(format!("tut-ann-undo-{step_id}")))
                                .ghost()
                                .xsmall()
                                .disabled(!has_annotations)
                                .label("撤销")
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if let Some(fb) = view.bridge.fork_bridge() {
                                        match fb.tutorial_undo_step_annotation(step_id) {
                                            Ok(_) => view.show_notice(
                                                NoticeKind::Info,
                                                "已撤销上一条截图标注",
                                                cx,
                                            ),
                                            Err(err) => {
                                                view.show_notice(NoticeKind::Error, err, cx)
                                            }
                                        }
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("tut-ann-clear-{step_id}")))
                                .ghost()
                                .xsmall()
                                .disabled(!has_annotations)
                                .label("清空标注")
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if let Some(fb) = view.bridge.fork_bridge() {
                                        match fb.tutorial_clear_step_annotations(step_id) {
                                            Ok(_) => view.show_notice(
                                                NoticeKind::Info,
                                                "已清空本步骤全部标注",
                                                cx,
                                            ),
                                            Err(err) => {
                                                view.show_notice(NoticeKind::Error, err, cx)
                                            }
                                        }
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("tut-ann-uncrop-{step_id}")))
                                .ghost()
                                .xsmall()
                                .disabled(!has_crop)
                                .label("恢复全图")
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if let Some(fb) = view.bridge.fork_bridge() {
                                        match fb.tutorial_reset_step_crop(step_id) {
                                            Ok(_) => view.show_notice(
                                                NoticeKind::Info,
                                                "已重置局部裁剪，恢复完整截图",
                                                cx,
                                            ),
                                            Err(err) => {
                                                view.show_notice(NoticeKind::Error, err, cx)
                                            }
                                        }
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("tut-ann-done-{step_id}")))
                                .primary()
                                .xsmall()
                                .icon(IconName::Check)
                                .label("完成标注")
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.fork.tutorial_annotating_step_id = None;
                                    view.fork.clear_annotation_drag();
                                    cx.notify();
                                })),
                        ),
                ),
        )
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
                            Icon::new(IconName::Sparkles)
                                .size(px(12.0))
                                .text_color(theme.accent),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.muted)
                                .child(format!(
                                    "当前工具【{}】：{} — 直接在下方截图上按住鼠标左键拖动框选即可实时生效",
                                    active_tool.label(),
                                    active_tool.short_tip()
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .when(has_annotations, |row| {
                            row.child(soft_tag(
                                theme,
                                format!("已标注 {} 处", step.annotations.len()),
                            ))
                        })
                        .when(has_crop, |row| row.child(soft_tag(theme, "已裁剪"))),
                ),
        );

    // 2. 底部可拖拽标注截图画板：内嵌 GPUI canvas 记录精确成像 Bounds，拖拽时叠加实时选区框
    let bounds_cell = view.fork.tutorial_canvas_bounds.clone();
    let bounds_measure = canvas(
        move |bounds, _window, _app| {
            let contained = compute_contained_rect(bounds, img_dims);
            *bounds_cell.borrow_mut() = Some((bounds, contained));
        },
        |_bounds, (), _window, _app| {},
    )
    .absolute()
    .inset_0();

    // 若正在鼠标拖动框选，实时计算相对于外层画板容器左上角的精确选区预览框（兼容 Contain 留边）
    let live_preview_overlay =
        if let (Some(start), Some(cur), Some((outer_rect, img_rect))) = (
            view.fork.tutorial_drag_start,
            view.fork.tutorial_drag_current,
            *view.fork.tutorial_canvas_bounds.borrow(),
        ) {
            let pad_x = f32::from(img_rect.origin.x - outer_rect.origin.x);
            let pad_y = f32::from(img_rect.origin.y - outer_rect.origin.y);
            let lx0 = f32::from(start.x.min(cur.x) - img_rect.origin.x)
                .clamp(0.0, f32::from(img_rect.size.width));
            let ly0 = f32::from(start.y.min(cur.y) - img_rect.origin.y)
                .clamp(0.0, f32::from(img_rect.size.height));
            let lx1 = f32::from(start.x.max(cur.x) - img_rect.origin.x)
                .clamp(0.0, f32::from(img_rect.size.width));
            let ly1 = f32::from(start.y.max(cur.y) - img_rect.origin.y)
                .clamp(0.0, f32::from(img_rect.size.height));
            let pw = (lx1 - lx0).max(2.0);
            let ph = (ly1 - ly0).max(2.0);
            let border_col = match active_tool {
                TutorialAnnotateTool::Mosaic => rgb(0x6366F1),
                TutorialAnnotateTool::RectBox | TutorialAnnotateTool::Arrow => rgb(0xEF4444),
                TutorialAnnotateTool::Crop => rgb(0x0A84FF),
            };
            let fill_col = match active_tool {
                TutorialAnnotateTool::Mosaic => rgb(0x6366F1).opacity(0.32),
                TutorialAnnotateTool::RectBox | TutorialAnnotateTool::Arrow => {
                    rgb(0xEF4444).opacity(0.18)
                }
                TutorialAnnotateTool::Crop => rgb(0x0A84FF).opacity(0.16),
            };
            Some(
                div()
                    .absolute()
                    .left(px(pad_x + lx0))
                    .top(px(pad_y + ly0))
                    .w(px(pw))
                    .h(px(ph))
                    .border_2()
                    .border_color(border_col)
                    .bg(fill_col)
                    .rounded(px(3.0)),
            )
        } else {
            None
        };

    let drag_canvas = div()
        .id(SharedString::from(format!("tut-ann-canvas-{step_id}")))
        .relative()
        .w_full()
        .h(px(340.0))
        .rounded(theme.radius_ctrl)
        .border_2()
        .border_color(theme.accent)
        .bg(theme.hero_canvas_bg)
        .overflow_hidden()
        .cursor_crosshair()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, ev: &MouseDownEvent, _, cx| {
                view.fork.tutorial_drag_start = Some(ev.position);
                view.fork.tutorial_drag_current = Some(ev.position);
                cx.notify();
            }),
        )
        .on_mouse_move(cx.listener(|view, ev: &MouseMoveEvent, _, cx| {
            if view.fork.tutorial_drag_start.is_some() {
                view.fork.tutorial_drag_current = Some(ev.position);
                cx.notify();
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |view, ev: &MouseUpEvent, _, cx| {
                let Some(start) = view.fork.tutorial_drag_start.take() else {
                    return;
                };
                view.fork.tutorial_drag_current = None;
                let Some((_, rect)) = *view.fork.tutorial_canvas_bounds.borrow() else {
                    cx.notify();
                    return;
                };
                let (x0, y0) = point_to_norm_10000(start, rect);
                let (x1, y1) = point_to_norm_10000(ev.position, rect);
                apply_annotation_or_crop(view, step_id, x0, y0, x1, y1, cx);
                cx.notify();
            }),
        )
        .child(
            img(image_arc)
                .w_full()
                .h_full()
                .object_fit(ObjectFit::Contain),
        )
        .child(bounds_measure)
        .when_some(live_preview_overlay, |el, ov| el.child(ov));

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(toolbar)
        .child(drag_canvas)
        .into_any_element()
}

fn apply_annotation_or_crop(
    view: &mut MainConsoleView,
    step_id: Uuid,
    x0: u16,
    y0: u16,
    x1: u16,
    y1: u16,
    cx: &mut Context<MainConsoleView>,
) {
    let Some(fb) = view.bridge.fork_bridge() else {
        view.show_notice(NoticeKind::Error, "当前宿主未接入 Fork 二次标注桥接", cx);
        return;
    };
    let tool = view.fork.tutorial_annotate_tool;
    match tool.as_annotation_kind() {
        Some(kind) => match fb.tutorial_add_step_annotation(step_id, kind, x0, y0, x1, y1) {
            Ok(_) => view.show_notice(
                NoticeKind::Success,
                format!("已应用【{}】并同步更新导出截图", tool.label()),
                cx,
            ),
            Err(err) => view.show_notice(NoticeKind::Info, err, cx),
        },
        None => match fb.tutorial_set_step_crop(step_id, x0, y0, x1, y1) {
            Ok(_) => view.show_notice(
                NoticeKind::Success,
                "已应用局部裁剪并自动重绘左上角步骤圆标",
                cx,
            ),
            Err(err) => view.show_notice(NoticeKind::Info, err, cx),
        },
    }
}
