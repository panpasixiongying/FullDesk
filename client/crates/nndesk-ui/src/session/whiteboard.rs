//! 远程会话屏幕白板批注覆盖层（借鉴 RustDesk / TeamViewer 白板协助）：
//! - 支持画笔（Pen）、箭头（Arrow）、矩形框（Rect）、荧光笔（Highlighter）四种批注工具与 4 种高辨识度配色；
//! - 坐标全部归一化至 `0..=10000`，与远端分辨率/DPI 无关；
//! - 本地实时渲染矢量轨迹并通过 Plane 0 `ControlMessage::WhiteboardEvent` 同步至远端。

use gpui_kit::{
    AnyElement, Context, FontWeight, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, SharedString, div, prelude::*, px,
};
use nndesk_application::{
    MAX_WHITEBOARD_STROKE_POINTS, WhiteboardEvent, WhiteboardPoint, WhiteboardToolKind,
};

use crate::{
    session::{RemoteSessionView, video_canvas::ViewportGeometry},
    theme::ThemeTokens,
};

/// 4 档白板高频高对比度 ARGB 配色（红 / 黄 / 蓝 / 绿）。
pub const WHITEBOARD_COLOR_PRESETS: [(&str, u32); 4] = [
    ("红", 0xFFFF_3B30),
    ("黄", 0xFFFF_CC00),
    ("蓝", 0xFF0A_84FF),
    ("绿", 0xFF34_C759),
];

/// 单条已提交或正在绘制的白板矢量笔迹。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WhiteboardStroke {
    pub stroke_id: u64,
    pub display_id: u16,
    pub tool: WhiteboardToolKind,
    pub color_argb: u32,
    pub width_px: u8,
    pub points: Vec<WhiteboardPoint>,
}

/// 会话级屏幕白板状态机（纯状态与几何逻辑，便于外置集成测试直接驱动）。
#[derive(Clone, Debug)]
pub struct WhiteboardState {
    pub enabled: bool,
    pub tool: WhiteboardToolKind,
    pub color_argb: u32,
    pub width_px: u8,
    pub strokes: Vec<WhiteboardStroke>,
    pub active_stroke: Option<WhiteboardStroke>,
    next_stroke_id: u64,
}

impl Default for WhiteboardState {
    fn default() -> Self {
        Self {
            enabled: false,
            tool: WhiteboardToolKind::Pen,
            color_argb: WHITEBOARD_COLOR_PRESETS[0].1,
            width_px: 4,
            strokes: Vec::new(),
            active_stroke: None,
            next_stroke_id: 1,
        }
    }
}

impl WhiteboardState {
    pub fn set_enabled(&mut self, enabled: bool) -> WhiteboardEvent {
        self.enabled = enabled;
        if !enabled {
            self.active_stroke = None;
        }
        WhiteboardEvent::SetEnabled { enabled }
    }

    pub fn begin_stroke(&mut self, display_id: u16, pt: WhiteboardPoint) {
        let stroke_id = self.next_stroke_id;
        self.next_stroke_id = self.next_stroke_id.wrapping_add(1).max(1);
        let width_px = if self.tool == WhiteboardToolKind::Highlighter {
            14
        } else {
            self.width_px
        };
        self.active_stroke = Some(WhiteboardStroke {
            stroke_id,
            display_id,
            tool: self.tool,
            color_argb: self.color_argb,
            width_px,
            points: vec![pt],
        });
    }

    pub fn append_point(&mut self, pt: WhiteboardPoint) {
        if let Some(stroke) = self.active_stroke.as_mut() {
            if matches!(
                stroke.tool,
                WhiteboardToolKind::Rect | WhiteboardToolKind::Arrow
            ) {
                if stroke.points.len() >= 2 {
                    stroke.points[1] = pt;
                } else {
                    stroke.points.push(pt);
                }
            } else if stroke.points.len() < MAX_WHITEBOARD_STROKE_POINTS {
                let should_push = stroke.points.last().is_none_or(|last| {
                    last.x_norm.abs_diff(pt.x_norm) >= 18 || last.y_norm.abs_diff(pt.y_norm) >= 18
                });
                if should_push {
                    stroke.points.push(pt);
                }
            }
        }
    }

    pub fn finish_stroke(&mut self) -> Option<WhiteboardEvent> {
        let stroke = self.active_stroke.take()?;
        if stroke.points.is_empty() {
            return None;
        }
        let event = WhiteboardEvent::Stroke {
            stroke_id: stroke.stroke_id,
            display_id: stroke.display_id,
            tool: stroke.tool,
            color_argb: stroke.color_argb,
            width_px: stroke.width_px,
            points: stroke.points.clone(),
        };
        self.strokes.push(stroke);
        Some(event)
    }

    pub fn undo(&mut self, display_id: u16) -> Option<WhiteboardEvent> {
        let pos = self
            .strokes
            .iter()
            .rposition(|s| s.display_id == display_id)?;
        self.strokes.remove(pos);
        Some(WhiteboardEvent::Undo { display_id })
    }

    pub fn clear(&mut self, display_id: u16) -> WhiteboardEvent {
        self.strokes.retain(|s| s.display_id != display_id);
        self.active_stroke = None;
        WhiteboardEvent::Clear { display_id }
    }

    pub fn apply_remote_event(&mut self, event: WhiteboardEvent) {
        match event {
            WhiteboardEvent::SetEnabled { enabled } => {
                self.enabled = enabled;
            }
            WhiteboardEvent::Stroke {
                stroke_id,
                display_id,
                tool,
                color_argb,
                width_px,
                points,
            } => {
                self.strokes.push(WhiteboardStroke {
                    stroke_id,
                    display_id,
                    tool,
                    color_argb,
                    width_px,
                    points,
                });
            }
            WhiteboardEvent::Undo { display_id } => {
                let _ = self.undo(display_id);
            }
            WhiteboardEvent::Clear { display_id } => {
                let _ = self.clear(display_id);
            }
        }
    }
}

fn argb_to_hsla(argb: u32, alpha_scale: f32) -> Hsla {
    let a = (((argb >> 24) & 0xff) as f32 / 255.0) * alpha_scale;
    let r = ((argb >> 16) & 0xff) as f32 / 255.0;
    let g = ((argb >> 8) & 0xff) as f32 / 255.0;
    let b = (argb & 0xff) as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let delta = max - min;
    let (h, s) = if delta <= f32::EPSILON {
        (0.0, 0.0)
    } else {
        let s = delta / (1.0 - (2.0 * l - 1.0).abs());
        let h_raw = if (max - r).abs() <= f32::EPSILON {
            ((g - b) / delta) % 6.0
        } else if (max - g).abs() <= f32::EPSILON {
            (b - r) / delta + 2.0
        } else {
            (r - g) / delta + 4.0
        };
        let mut h = h_raw / 6.0;
        if h < 0.0 {
            h += 1.0;
        }
        (h, s.clamp(0.0, 1.0))
    };
    Hsla {
        h,
        s,
        l,
        a: a.clamp(0.0, 1.0),
    }
}

/// 计算当前远程视频画面在会话画布容器中的精确逻辑像素矩形 `(origin_x, origin_y, width, height)`，
/// 彻底消除黑边（letterbox/pillarbox）与 DPI 缩放导致的白板坐标错位。
fn video_content_rect(view: &RemoteSessionView) -> (f32, f32, f32, f32) {
    let Some(bounds) = view.canvas_bounds else {
        return (0.0, 0.0, 1280.0, 720.0);
    };
    let cw = f32::from(bounds.size.width).max(1.0);
    let ch = f32::from(bounds.size.height).max(1.0);
    let (rw, rh) = view.effective_resolution();
    let (ox, oy, w, h) = ViewportGeometry::compute_image_bounds_for_mode(
        cw,
        ch,
        rw,
        rh,
        view.scale_mode,
        view.window_scale_factor,
    );
    if w > 1.0 && h > 1.0 {
        (ox, oy, w, h)
    } else {
        (0.0, 0.0, cw, ch)
    }
}

fn norm_point_from_window_pos(
    pos: gpui_kit::Point<gpui_kit::Pixels>,
    view: &RemoteSessionView,
) -> WhiteboardPoint {
    let Some(b) = view.canvas_bounds else {
        return WhiteboardPoint {
            x_norm: 0,
            y_norm: 0,
        };
    };
    let local_x = f32::from(pos.x) - f32::from(b.origin.x);
    let local_y = f32::from(pos.y) - f32::from(b.origin.y);
    let (img_x, img_y, img_w, img_h) = video_content_rect(view);
    let rel_x = ((local_x - img_x) / img_w.max(1.0)).clamp(0.0, 1.0);
    let rel_y = ((local_y - img_y) / img_h.max(1.0)).clamp(0.0, 1.0);
    WhiteboardPoint {
        x_norm: (rel_x * 10_000.0).round() as u16,
        y_norm: (rel_y * 10_000.0).round() as u16,
    }
}

/// 渲染覆盖在远程视频画布之上的屏幕白板矢量层与底部悬浮批注工具栏。
pub(crate) fn render_whiteboard_overlay(
    view: &RemoteSessionView,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> Option<AnyElement> {
    let wb = &view.whiteboard;
    let display_id = view.snapshot.active_display_id.unwrap_or(0);
    // Windows 被控端自带 `HostWhiteboardOverlay` 透明顶层窗，已提交笔迹会由被控端直接绘制进视频流画面；
    // 主控端若重复绘制已提交 `wb.strokes`，会与视频流中的远端笔迹叠加形成「双线重影」。
    // 因此 Windows 远端仅在拖拽过程中渲染 `active_stroke` 零延迟预览，松手后交给被控端权威渲染；
    // 非 Windows 远端保留本地全量渲染。
    let host_renders_committed =
        view.snapshot.remote_os == Some(nndesk_domain::DeviceOs::Windows);
    let has_visible_strokes = wb
        .active_stroke
        .as_ref()
        .is_some_and(|s| s.display_id == display_id)
        || (!host_renders_committed && wb.strokes.iter().any(|s| s.display_id == display_id));
    if !wb.enabled && !has_visible_strokes {
        return None;
    }

    let (img_x, img_y, canvas_w, canvas_h) = video_content_rect(view);

    let mut layer = div().id("session-whiteboard-layer").absolute().inset_0();

    let committed_iter = if host_renders_committed {
        [].iter()
    } else {
        wb.strokes.iter()
    };

    // 绘制本地可见笔迹（Windows 远端仅预览当前拖拽中的笔迹，避免与视频流远端白板重影出现双线）。
    for stroke in committed_iter
        .chain(wb.active_stroke.iter())
        .filter(|s| s.display_id == display_id)
    {
        let alpha = if stroke.tool == WhiteboardToolKind::Highlighter {
            0.38
        } else {
            0.94
        };
        let color = argb_to_hsla(stroke.color_argb, alpha);
        let size_px = (stroke.width_px as f32).max(2.0);
        match stroke.tool {
            WhiteboardToolKind::Rect => {
                if let (Some(p0), Some(p1)) = (stroke.points.first(), stroke.points.last()) {
                    let x0 = img_x + (p0.x_norm as f32 / 10_000.0) * canvas_w;
                    let y0 = img_y + (p0.y_norm as f32 / 10_000.0) * canvas_h;
                    let x1 = img_x + (p1.x_norm as f32 / 10_000.0) * canvas_w;
                    let y1 = img_y + (p1.y_norm as f32 / 10_000.0) * canvas_h;
                    layer = layer.child(
                        div()
                            .absolute()
                            .left(px(x0.min(x1)))
                            .top(px(y0.min(y1)))
                            .w(px((x1 - x0).abs().max(4.0)))
                            .h(px((y1 - y0).abs().max(4.0)))
                            .border_2()
                            .border_color(color)
                            .rounded(px(3.0)),
                    );
                }
            }
            WhiteboardToolKind::Arrow => {
                if let (Some(p0), Some(p1)) = (stroke.points.first(), stroke.points.last()) {
                    let x0 = img_x + (p0.x_norm as f32 / 10_000.0) * canvas_w;
                    let y0 = img_y + (p0.y_norm as f32 / 10_000.0) * canvas_h;
                    let x1 = img_x + (p1.x_norm as f32 / 10_000.0) * canvas_w;
                    let y1 = img_y + (p1.y_norm as f32 / 10_000.0) * canvas_h;
                    let steps = (((x1 - x0).hypot(y1 - y0)) / 6.0).clamp(4.0, 48.0) as usize;
                    for i in 0..=steps {
                        let t = i as f32 / steps as f32;
                        let x = x0 + (x1 - x0) * t;
                        let y = y0 + (y1 - y0) * t;
                        let dot = if i == steps { size_px * 2.4 } else { size_px };
                        layer = layer.child(
                            div()
                                .absolute()
                                .left(px(x - dot * 0.5))
                                .top(px(y - dot * 0.5))
                                .w(px(dot))
                                .h(px(dot))
                                .rounded_full()
                                .bg(color),
                        );
                    }
                }
            }
            WhiteboardToolKind::Pen | WhiteboardToolKind::Highlighter => {
                for seg in stroke.points.windows(2) {
                    let x0 = img_x + (seg[0].x_norm as f32 / 10_000.0) * canvas_w;
                    let y0 = img_y + (seg[0].y_norm as f32 / 10_000.0) * canvas_h;
                    let x1 = img_x + (seg[1].x_norm as f32 / 10_000.0) * canvas_w;
                    let y1 = img_y + (seg[1].y_norm as f32 / 10_000.0) * canvas_h;
                    let dist = (x1 - x0).hypot(y1 - y0);
                    let steps = (dist / (size_px * 0.65).max(3.0)).clamp(1.0, 24.0) as usize;
                    for i in 0..=steps {
                        let t = i as f32 / steps as f32;
                        let x = x0 + (x1 - x0) * t;
                        let y = y0 + (y1 - y0) * t;
                        layer = layer.child(
                            div()
                                .absolute()
                                .left(px(x - size_px * 0.5))
                                .top(px(y - size_px * 0.5))
                                .w(px(size_px))
                                .h(px(size_px))
                                .rounded_full()
                                .bg(color),
                        );
                    }
                }
                if stroke.points.len() == 1 {
                    let pt = stroke.points[0];
                    let x = img_x + (pt.x_norm as f32 / 10_000.0) * canvas_w;
                    let y = img_y + (pt.y_norm as f32 / 10_000.0) * canvas_h;
                    layer = layer.child(
                        div()
                            .absolute()
                            .left(px(x - size_px * 0.5))
                            .top(px(y - size_px * 0.5))
                            .w(px(size_px))
                            .h(px(size_px))
                            .rounded_full()
                            .bg(color),
                    );
                }
            }
        }
    }

    if wb.enabled {
        layer = layer
            .cursor_crosshair()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, ev: &MouseDownEvent, _window, cx| {
                    let pt = norm_point_from_window_pos(ev.position, view);
                    let display_id = view.snapshot.active_display_id.unwrap_or(0);
                    view.whiteboard.begin_stroke(display_id, pt);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|view, ev: &MouseMoveEvent, _window, cx| {
                if view.whiteboard.active_stroke.is_some() {
                    let pt = norm_point_from_window_pos(ev.position, view);
                    view.whiteboard.append_point(pt);
                    cx.notify();
                }
                // 白板激活期间始终拦截画布鼠标移动，避免划线同时误触发远端桌面拖拽或悬停。
                cx.stop_propagation();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _ev: &MouseUpEvent, _window, cx| {
                    if let Some(event) = view.whiteboard.finish_stroke() {
                        let _ = view.bridge.send_whiteboard_event(event);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(render_whiteboard_toolbar(view, theme, cx));
    }

    Some(layer.into_any_element())
}

fn render_whiteboard_toolbar(
    view: &RemoteSessionView,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    let wb = &view.whiteboard;
    let display_id = view.snapshot.active_display_id.unwrap_or(0);

    let mut bar = div()
        .id("session-whiteboard-toolbar")
        .absolute()
        .bottom(px(18.0))
        .left(px(16.0))
        .px(px(10.0))
        .py(px(6.0))
        .rounded(theme.radius_panel)
        .border_1()
        .border_color(theme.hud_border)
        .bg(theme.hud_surface)
        .flex()
        .items_center()
        .gap(px(6.0))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_view, _ev, _window, cx| {
                cx.stop_propagation();
            }),
        )
        .child(
            div()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.hud_accent)
                .pr(px(4.0))
                .child("白板批注"),
        );

    for (id, label, tool) in [
        ("wb-tool-pen", "画笔", WhiteboardToolKind::Pen),
        ("wb-tool-arrow", "箭头", WhiteboardToolKind::Arrow),
        ("wb-tool-rect", "框选", WhiteboardToolKind::Rect),
        ("wb-tool-hl", "荧光", WhiteboardToolKind::Highlighter),
    ] {
        let active = wb.tool == tool;
        bar = bar.child(wb_pill_btn(
            id,
            label,
            active,
            theme,
            cx.listener(move |view, _, _, cx| {
                view.whiteboard.tool = tool;
                cx.stop_propagation();
                cx.notify();
            }),
        ));
    }

    for (idx, (_name, argb)) in WHITEBOARD_COLOR_PRESETS.iter().enumerate() {
        let selected = wb.color_argb == *argb;
        let color_val = *argb;
        bar = bar.child(
            div()
                .id(SharedString::from(format!("wb-color-{idx}")))
                .w(px(16.0))
                .h(px(16.0))
                .rounded_full()
                .border_2()
                .border_color(if selected {
                    theme.hud_foreground
                } else {
                    theme.hud_border
                })
                .bg(argb_to_hsla(color_val, 1.0))
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.whiteboard.color_argb = color_val;
                    cx.stop_propagation();
                    cx.notify();
                })),
        );
    }

    bar = bar
        .child(wb_pill_btn(
            "wb-action-undo",
            "撤销",
            false,
            theme,
            cx.listener(move |view, _, _, cx| {
                if let Some(ev) = view.whiteboard.undo(display_id) {
                    let _ = view.bridge.send_whiteboard_event(ev);
                }
                cx.stop_propagation();
                cx.notify();
            }),
        ))
        .child(wb_pill_btn(
            "wb-action-clear",
            "清空",
            false,
            theme,
            cx.listener(move |view, _, _, cx| {
                let ev = view.whiteboard.clear(display_id);
                let _ = view.bridge.send_whiteboard_event(ev);
                cx.stop_propagation();
                cx.notify();
            }),
        ))
        .child(wb_pill_btn(
            "wb-action-close",
            "退出白板",
            true,
            theme,
            cx.listener(|view, _, _, cx| {
                let ev = view.whiteboard.set_enabled(false);
                let _ = view.bridge.send_whiteboard_event(ev);
                cx.stop_propagation();
                cx.notify();
            }),
        ));

    bar.into_any_element()
}

fn wb_pill_btn(
    id: &'static str,
    label: &'static str,
    active: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .px(px(7.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .bg(if active {
            theme.accent
        } else {
            theme.hud_foreground.opacity(0.12)
        })
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if active {
            theme.primary_foreground
        } else {
            theme.hud_foreground
        })
        .cursor_pointer()
        .on_click(on_click)
        .child(label)
        .into_any_element()
}
