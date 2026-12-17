//! 图文教程工作室录后「可视化镜头缩放时间轴」与一键无损重渲染面板。
//!
//! 展示录屏期间每一次放大/跟鼠片段的起止时刻、触发方式与倍率；支持一键开关或切换倍率，
//! 并从伴随落盘的 `raw_source.nndv` 全景原片调用 `rerender_mp4_with_timeline` 无损重生高清 MP4。
//!
//! @author kongweiguang

use gpui_kit::{
    AnyElement, Context, FontWeight, SharedString,
    assets::IconName,
    component::{
        Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    div,
    prelude::*,
    px, relative,
};
use nndesk_domain::{TutorialVideoArtifact, ZoomTimelineSegment};

use crate::{
    console::{MainConsoleView, NoticeKind},
    theme::{ThemeTokens, ui_surface::soft_tag},
};

const ZOOM_CYCLE: [u16; 4] = [135, 150, 175, 200];

fn format_mmss(ms: u64) -> String {
    let total_secs = ms / 1000;
    format!("{:02}:{:02}", total_secs / 60, total_secs % 60)
}

fn format_zoom_label(zoom_x100: u16) -> String {
    format!("{:.2}×", f64::from(zoom_x100) / 100.0)
        .replace(".00×", ".0×")
        .replace(".50×", ".5×")
}

fn next_zoom_scale(current: u16) -> u16 {
    for (idx, &val) in ZOOM_CYCLE.iter().enumerate() {
        if current <= val {
            return ZOOM_CYCLE[(idx + 1) % ZOOM_CYCLE.len()];
        }
    }
    ZOOM_CYCLE[0]
}

/// 渲染录后可视化镜头缩放时间轴与一键无损重渲染操作区。
pub(crate) fn render_video_zoom_timeline(
    view: &MainConsoleView,
    video: &TutorialVideoArtifact,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let total_ms = video.duration_ms.max(1);
    let segments = &video.zoom_segments;
    let enabled_count = segments.iter().filter(|s| s.enabled).count();
    let rerendering = view.fork.tutorial_video_rerendering;
    let can_rerender = video.raw_source_path.is_some();

    let summary_text = if segments.is_empty() {
        "全程全景 1.0×（本次录制未触发镜头放大）".to_owned()
    } else {
        format!(
            "共 {} 段放大 · 已启用 {} 段 · 可逐段开关或改倍率后无损重渲染",
            segments.len(),
            enabled_count
        )
    };

    // 水平可视化时间轨：每段放大以高亮色块精确映射到 00:00..duration
    let mut track = div()
        .relative()
        .w_full()
        .h(px(16.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .overflow_hidden();

    for (idx, seg) in segments.iter().enumerate() {
        let start = seg.start_ms.min(total_ms);
        let end = seg.end_ms.max(start).min(total_ms);
        let start_frac = (start as f32) / (total_ms as f32);
        let width_frac = (((end.saturating_sub(start)) as f32) / (total_ms as f32))
            .max(0.018)
            .min((1.0 - start_frac).max(0.01));
        let is_manual = seg.trigger_source.contains("手动") || seg.trigger_source.contains("Alt+Z");
        let block_bg = if !seg.enabled {
            theme.muted.opacity(0.24)
        } else if is_manual {
            theme.accent.opacity(0.88)
        } else {
            theme.success.opacity(0.78)
        };
        track = track.child(
            div()
                .id(("tut-zoom-track-seg", idx))
                .absolute()
                .top(px(2.0))
                .bottom(px(2.0))
                .left(relative(start_frac))
                .w(relative(width_frac))
                .rounded(px(4.0))
                .bg(block_bg),
        );
    }

    // 逐段编辑芯片行
    let mut seg_rows = div().w_full().flex().flex_col().gap(px(6.0));
    for (idx, seg) in segments.iter().enumerate() {
        let duration_sec = (seg.end_ms.saturating_sub(seg.start_ms) as f64) / 1000.0;
        let time_range = format!(
            "{} – {} ({:.1}s)",
            format_mmss(seg.start_ms),
            format_mmss(seg.end_ms),
            duration_sec.max(0.1)
        );
        let trigger_label = if seg.trigger_source.trim().is_empty() {
            "点击跟鼠".to_owned()
        } else {
            seg.trigger_source.clone()
        };
        let zoom_label = format_zoom_label(seg.zoom_x100);
        let enabled = seg.enabled;

        let segs_for_toggle: Vec<ZoomTimelineSegment> = segments.clone();
        let segs_for_scale: Vec<ZoomTimelineSegment> = segments.clone();

        seg_rows = seg_rows.child(
            div()
                .w_full()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(7.0))
                .border_1()
                .border_color(if enabled {
                    theme.border_strong
                } else {
                    theme.border
                })
                .bg(if enabled {
                    theme.surface
                } else {
                    theme.surface_subtle
                })
                .when(!enabled, |row| row.opacity(0.62))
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
                                .font_family(ThemeTokens::mono_font_family())
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(SharedString::from(format!("#{}  {time_range}", idx + 1))),
                        )
                        .child(soft_tag(theme, trigger_label)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            Button::new(("tut-zoom-seg-scale", idx))
                                .ghost()
                                .xsmall()
                                .disabled(rerendering || !enabled)
                                .label(format!("倍率 {zoom_label}"))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    let mut next = segs_for_scale.clone();
                                    if let Some(item) = next.get_mut(idx) {
                                        item.zoom_x100 = next_zoom_scale(item.zoom_x100);
                                    }
                                    if let Err(err) =
                                        view.bridge.tutorial_update_video_timeline(next, false)
                                    {
                                        view.show_notice(NoticeKind::Error, err, cx);
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(("tut-zoom-seg-toggle", idx))
                                .ghost()
                                .xsmall()
                                .disabled(rerendering)
                                .label(if enabled { "保留放大" } else { "已改为全景" })
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    let mut next = segs_for_toggle.clone();
                                    if let Some(item) = next.get_mut(idx) {
                                        item.enabled = !item.enabled;
                                    }
                                    if let Err(err) =
                                        view.bridge.tutorial_update_video_timeline(next, false)
                                    {
                                        view.show_notice(NoticeKind::Error, err, cx);
                                    }
                                    cx.notify();
                                })),
                        ),
                ),
        );
    }

    let segs_for_clear_all: Vec<ZoomTimelineSegment> = segments.clone();
    let segs_for_rerender: Vec<ZoomTimelineSegment> = segments.clone();
    let all_disabled = !segments.is_empty() && enabled_count == 0;

    div()
        .w_full()
        .pt(px(8.0))
        .border_t_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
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
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child("镜头放大时间轴"),
                                )
                                .child(soft_tag(
                                    theme,
                                    if can_rerender {
                                        "全景原片就绪"
                                    } else {
                                        "仅时间轴记录"
                                    },
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.subtle)
                                .child(summary_text),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .when(!segments.is_empty(), |row| {
                            row.child(
                                Button::new("tut-zoom-toggle-all")
                                    .ghost()
                                    .xsmall()
                                    .disabled(rerendering)
                                    .label(if all_disabled {
                                        "恢复全部放大"
                                    } else {
                                        "全部改为全景"
                                    })
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let mut next = segs_for_clear_all.clone();
                                        let target_state = all_disabled;
                                        for item in &mut next {
                                            item.enabled = target_state;
                                        }
                                        if let Err(err) =
                                            view.bridge.tutorial_update_video_timeline(next, false)
                                        {
                                            view.show_notice(NoticeKind::Error, err, cx);
                                        }
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            Button::new("tut-zoom-rerender-mp4")
                                .primary()
                                .xsmall()
                                .icon(IconName::Sparkles)
                                .disabled(rerendering || !can_rerender)
                                .label(if rerendering {
                                    "正在重渲染 MP4…"
                                } else {
                                    "按时间轴重渲染 MP4"
                                })
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.fork.tutorial_video_rerendering = true;
                                    let bridge = view.bridge.clone();
                                    let payload = segs_for_rerender.clone();
                                    cx.notify();
                                    cx.spawn(async move |this, cx| {
                                        let result = cx
                                            .background_executor()
                                            .spawn(async move {
                                                bridge
                                                    .tutorial_update_video_timeline(payload, true)
                                            })
                                            .await;
                                        let _ = this.update(cx, |view, cx| {
                                            view.fork.tutorial_video_rerendering = false;
                                            match result {
                                                Ok(_) => view.show_notice(
                                                    NoticeKind::Success,
                                                    "已按最新时间轴从全景原片无损重渲染高清 MP4",
                                                    cx,
                                                ),
                                                Err(err) => {
                                                    view.show_notice(NoticeKind::Error, err, cx);
                                                }
                                            }
                                            cx.notify();
                                        });
                                    })
                                    .detach();
                                })),
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(track)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .font_family(ThemeTokens::mono_font_family())
                        .text_size(px(10.5))
                        .text_color(theme.subtle)
                        .child("00:00")
                        .child(if can_rerender {
                            "绿色=点击跟鼠 · 蓝色=Alt+Z 手动 · 灰色=已改全景"
                        } else {
                            "未开启全景伴随原片缓存，暂无法重渲染"
                        })
                        .child(format_mmss(total_ms)),
                ),
        )
        .when(!segments.is_empty(), |col| col.child(seg_rows))
        .into_any_element()
}
