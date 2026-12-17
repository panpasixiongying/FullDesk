//! 图文操作教程工作室（高还原复刻并增强 ToDesk「录制操作 → AI 生成教程 → 编辑并导出」全流程）：
//! - 无活跃教程时：展示「录制你的操作，自动生成带截图的图文教程」三步视觉引导插画卡 + 居中蓝色「+ 新建录制」主按钮 + 历史教程列表；
//! - 录制中：后台自动增量轮询刷新（零手动刷新）、支持捕捉鼠标点击/双击去重/常用快捷键、提供「补截一步」「暂停/继续」「完成并生成」；
//! - 编辑与导出态：支持在线编辑主标题/摘要与单条步骤标题/说明、上移/下移/删除（自动重绘截图编号圆标）、一键「AI 生成/润色」、
//!   2×2 四格式导出（Png / Pdf / Word / Markdown）及安全一键打开导出目录。
//!
//! 严禁直接调用 `std::fs` / `tokio` / 平台 API，全部读写与导出经 `UiAppBridge` 解耦执行。
//!
//! @author kongweiguang

use std::{sync::Arc, time::Duration};

use gpui_kit::{
    AnyElement, Context, FontWeight, Image, ImageFormat, ObjectFit, SharedString,
    assets::IconName,
    component::{
        Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        input::Input,
    },
    div, img,
    prelude::*,
    px, rgb,
};
use nndesk_domain::{
    TutorialDocument, TutorialExportFormat, TutorialRecordingState, TutorialStudioSnapshot,
};

use crate::{
    console::{
        MainConsoleView, NoticeKind,
        tutorial_annotation_canvas::render_step_annotation_workspace,
        tutorial_studio_panels::{
            render_ai_config_panel, render_video_artifact_banner, render_video_record_options_card,
            sync_ai_inputs_from_snapshot,
        },
    },
    theme::{
        ThemeTokens,
        ui_surface::{panel_card, soft_tag},
    },
};

/// 启动录制期间的轻量自动刷新循环（仅在录制态运行，步数变化时触发重绘，停止录制后自动退出）。
fn ensure_live_recording_poller(view: &mut MainConsoleView, cx: &mut Context<MainConsoleView>) {
    if view.fork.tutorial_live_polling {
        return;
    }
    view.fork.tutorial_live_polling = true;
    cx.spawn(async move |this, cx| {
        let mut last_count: usize = usize::MAX;
        let mut last_state = TutorialRecordingState::Idle;
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(650))
                .await;
            let keep_going = this
                .update(cx, |view, cx| {
                    let snap = view.bridge.tutorial_studio_snapshot();
                    let cur_count = snap.active_tutorial.as_ref().map_or(0, |d| d.steps.len());
                    if cur_count != last_count
                        || snap.recording_state != last_state
                        || snap.video_recording_active
                    {
                        last_count = cur_count;
                        last_state = snap.recording_state;
                        cx.notify();
                    }
                    let alive = snap.recording_state != TutorialRecordingState::Idle;
                    if !alive {
                        view.fork.tutorial_live_polling = false;
                    }
                    alive
                })
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        }
    })
    .detach();
}

/// 渲染主控制台「图文教程」顶级工作台。
pub(crate) fn render(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let snap = view.bridge.tutorial_studio_snapshot();
    let content = if let Some(doc) = snap.active_tutorial.clone() {
        render_active_editor_workspace(view, &snap, &doc, theme, cx)
    } else {
        render_welcome_landing(view, &snap, theme, cx)
    };

    div()
        .id("console-tutorial-studio")
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(28.0))
        .py(px(24.0))
        .child(content)
        .into_any_element()
}

/// 渲染对标 ToDesk 的三步引导首页 + 居中蓝色「+ 新建录制」主按钮 + 历史教程列表。
fn render_welcome_landing(
    view: &MainConsoleView,
    snap: &TutorialStudioSnapshot,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let busy = view.fork.tutorial_busy;

    let hero = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(20.0))
        .pt(px(8.0))
        .pb(px(16.0))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(22.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.foreground)
                        .child("录制你的操作，自动生成带截图与跟鼠 MP4 的图文教程"),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(theme.text_sm)
                                .text_color(theme.muted)
                                .child("点击/快捷键自动录 · 隐私马赛克/红框/箭头/裁剪 · 跟鼠 MP4+AAC 音轨 · 全中文四格式导出"),
                        )
                        .child(soft_tag(
                            theme,
                            if snap.external_ai_configured {
                                "AI 模式：外部 LLM 已就绪"
                            } else {
                                "AI 模式：本地离线智能整理"
                            },
                        ))
                        .child({
                            let snap_for_ai = snap.clone();
                            Button::new("tut-open-ai-config-landing")
                                .ghost()
                                .xsmall()
                                .label(if view.fork.tutorial_ai_panel_open {
                                    "收起 AI 配置"
                                } else {
                                    "配置 AI 模型"
                                })
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.fork.tutorial_ai_panel_open =
                                        !view.fork.tutorial_ai_panel_open;
                                    if view.fork.tutorial_ai_panel_open {
                                        sync_ai_inputs_from_snapshot(view, &snap_for_ai, window, cx);
                                    }
                                    cx.notify();
                                }))
                        }),
                ),
        )
        .when(view.fork.tutorial_ai_panel_open, |col| {
            col.child(render_ai_config_panel(view, theme, cx))
        })
        .child(
            div()
                .w_full()
                .max_w(px(860.0))
                .flex()
                .flex_row()
                .gap(px(16.0))
                .child(render_step1_mockup_card(theme))
                .child(render_step2_mockup_card(theme))
                .child(render_step3_mockup_card(theme)),
        )
        .child(
            div()
                .w_full()
                .max_w(px(860.0))
                .px(px(14.0))
                .py(px(10.0))
                .rounded(theme.radius_ctrl)
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface_subtle)
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(soft_tag(theme, "① 录制支持跟鼠放大 + 麦克风/系统声 AAC"))
                .child(soft_tag(theme, "② 截图支持马赛克打码 / 红框 / 箭头 / 裁剪"))
                .child(soft_tag(theme, "③ 支持 AI 边做边录 (Ctrl+K)"))
                .child(soft_tag(theme, "④ PNG/PDF/Word/MD 全中文导出")),
        )
        .child(render_video_record_options_card(view, snap, theme, cx))
        .child(
            div()
                .pt(px(4.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(
                    Button::new("tutorial-new-recording")
                        .primary()
                        .w(px(220.0))
                        .h(px(42.0))
                        .disabled(busy)
                        .icon(IconName::Plus)
                        .label(if busy { "正在初始化…" } else { "新建录制" })
                        .on_click(cx.listener(|view, _, window, cx| {
                            match view.bridge.tutorial_start_recording(None) {
                                Ok(next) => {
                                    if let Some(doc) = &next.active_tutorial {
                                        let title = doc.title.clone();
                                        let summary = doc.summary.clone();
                                        view.fork.tutorial_title_input.update(cx, |s, cx| {
                                            s.set_value(title, window, cx);
                                        });
                                        view.fork.tutorial_summary_input.update(cx, |s, cx| {
                                            s.set_value(summary, window, cx);
                                        });
                                    }
                                    view.fork.tutorial_editing_step_id = None;
                                    view.fork.tutorial_annotating_step_id = None;
                                    view.fork.tutorial_export_menu_open = false;
                                    ensure_live_recording_poller(view, cx);
                                    view.show_notice(
                                        NoticeKind::Success,
                                        "已开始录制操作：请切到目标窗口正常点击或按快捷键，完成后返回点击「完成并生成」",
                                        cx,
                                    );
                                }
                                Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("tutorial-launch-ai-record")
                        .h(px(42.0))
                        .disabled(busy)
                        .icon(IconName::Sparkles)
                        .label("让 AI 边做边录 (Ctrl+K)")
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(fb) = view.bridge.fork_bridge() {
                                let _ = fb.ai_agent_set_record_tutorial(true);
                            }
                            view.ai_agent_panel_open = true;
                            view.show_notice(
                                NoticeKind::Info,
                                "已为你开启「边做边录」：输入任务后 AI 会边操作边生成图文教程与跟鼠 MP4",
                                cx,
                            );
                            cx.notify();
                        })),
                ),
        );

    let mut history_card = panel_card(theme).child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(theme.text_heading)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(format!("历史图文教程（{}）", snap.saved_tutorials.len())),
            )
            .child(
                div()
                    .text_size(theme.text_xs)
                    .text_color(theme.muted)
                    .child("支持随时重新打开编辑、重排自动重绘编号，或导出 Png / Pdf / Word / Markdown"),
            ),
    );

    if snap.saved_tutorials.is_empty() {
        history_card = history_card.child(
            div()
                .py(px(14.0))
                .text_size(theme.text_xs)
                .text_color(theme.muted)
                .child("暂无已保存教程，点击上方「+ 新建录制」即可体验自动生成图文教程。"),
        );
    } else {
        for item in &snap.saved_tutorials {
            let id = item.id;
            history_card = history_card.child(
                div()
                    .px(px(12.0))
                    .py(px(9.0))
                    .rounded(theme.radius_ctrl)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(theme.text_sm)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(item.title.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(soft_tag(theme, format!("{} 步", item.step_count)))
                                    .when(item.ai_polished, |r| {
                                        r.child(soft_tag(theme, "AI 已整理"))
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                Button::new(SharedString::from(format!("tut-open-{id}")))
                                    .small()
                                    .label("打开编辑")
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        match view.bridge.tutorial_open(id) {
                                            Ok(opened) => {
                                                if let Some(doc) = &opened.active_tutorial {
                                                    let t = doc.title.clone();
                                                    let sum = doc.summary.clone();
                                                    view.fork.tutorial_title_input.update(
                                                        cx,
                                                        |s, cx| {
                                                            s.set_value(t, window, cx);
                                                        },
                                                    );
                                                    view.fork
                                                        .tutorial_summary_input
                                                        .update(cx, |s, cx| {
                                                            s.set_value(sum, window, cx)
                                                        });
                                                }
                                                view.fork.tutorial_editing_step_id = None;
                                                view.fork.tutorial_annotating_step_id = None;
                                                view.fork.tutorial_export_menu_open = false;
                                            }
                                            Err(err) => {
                                                view.show_notice(NoticeKind::Error, err, cx)
                                            }
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("tut-del-{id}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Trash)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        match view.bridge.tutorial_delete(id) {
                                            Ok(_) => view.show_notice(
                                                NoticeKind::Info,
                                                "已删除历史图文教程",
                                                cx,
                                            ),
                                            Err(err) => {
                                                view.show_notice(NoticeKind::Error, err, cx)
                                            }
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }
    }

    div()
        .w_full()
        .max_w(px(900.0))
        .mx_auto()
        .flex()
        .flex_col()
        .gap(px(18.0))
        .child(hero)
        .child(history_card)
        .into_any_element()
}

/// 卡片 1：高还原「录制操作」微缩桌面录制框 + 蓝青点击光圈 + 侧边小工具条示意图。
fn render_step1_mockup_card(theme: ThemeTokens) -> AnyElement {
    let preview = div()
        .relative()
        .h(px(124.0))
        .bg(rgb(0x1653A8))
        .border_b_1()
        .border_color(theme.border)
        .p(px(10.0))
        .flex()
        .items_center()
        .justify_between()
        .child(step_corner_badge("1", theme))
        .child(
            // 模拟桌面终端图标 + 高亮点击光圈
            div()
                .ml(px(26.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .relative()
                        .w(px(34.0))
                        .h(px(34.0))
                        .rounded(px(8.0))
                        .bg(rgb(0x1E242E))
                        .border_2()
                        .border_color(rgb(0x38BDF8))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::SquareTerminal)
                                .size(px(16.0))
                                .text_color(rgb(0xF8FAFC)),
                        ),
                )
                .child(
                    div()
                        .w(px(30.0))
                        .h(px(22.0))
                        .rounded(px(5.0))
                        .bg(rgb(0xFACC15)),
                ),
        )
        .child(
            // 模拟右侧悬浮录制胶囊控制条
            div()
                .w(px(32.0))
                .py(px(6.0))
                .rounded(px(8.0))
                .bg(rgb(0xFFFFFF))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(9.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(0x0F172A))
                        .child("4 步"),
                )
                .child(
                    Icon::new(IconName::Check)
                        .size(px(11.0))
                        .text_color(rgb(0x0A84FF)),
                )
                .child(
                    div()
                        .w(px(10.0))
                        .h(px(2.0))
                        .rounded_full()
                        .bg(rgb(0x94A3B8)),
                ),
        );

    wrap_intro_card(preview, "录制操作", "像平时一样完成一遍操作", theme)
}

/// 卡片 2：高还原「AI 生成教程」编辑器微缩卡片（录制编辑 [保存][导出] + 步骤 1 蓝标）。
fn render_step2_mockup_card(theme: ThemeTokens) -> AnyElement {
    let preview = div()
        .relative()
        .h(px(124.0))
        .bg(rgb(0xDBEAFE))
        .border_b_1()
        .border_color(theme.border)
        .p(px(12.0))
        .flex()
        .items_end()
        .justify_center()
        .child(step_corner_badge("2", theme))
        .child(
            div()
                .w_full()
                .h(px(96.0))
                .rounded(px(8.0))
                .bg(rgb(0xFFFFFF))
                .border_1()
                .border_color(rgb(0xCBD5E1))
                .p(px(8.0))
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0x1E293B))
                                .child("录制编辑"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .child(mini_pill("保存", rgb(0xF1F5F9), rgb(0x334155)))
                                .child(mini_pill("导出", rgb(0x0A84FF), rgb(0xFFFFFF))),
                        ),
                )
                .child(
                    div()
                        .rounded(px(6.0))
                        .bg(rgb(0xF8FAFC))
                        .border_1()
                        .border_color(rgb(0xE2E8F0))
                        .px(px(7.0))
                        .py(px(6.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .w(px(15.0))
                                .h(px(15.0))
                                .rounded_full()
                                .bg(rgb(0x0A84FF))
                                .text_color(rgb(0xFFFFFF))
                                .text_size(px(9.0))
                                .font_weight(FontWeight::BOLD)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child("1"),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0x0F172A))
                                .child("在桌面打开终端"),
                        ),
                ),
        );

    wrap_intro_card(
        preview,
        "AI 生成教程",
        "自动识别步骤，整理截图和说明",
        theme,
    )
}

/// 卡片 3：高还原「编辑并导出」2×2 四格式彩色菜单（Png / Pdf / Word / Markdown）。
fn render_step3_mockup_card(theme: ThemeTokens) -> AnyElement {
    let preview = div()
        .relative()
        .h(px(124.0))
        .bg(rgb(0xE0E7FF))
        .border_b_1()
        .border_color(theme.border)
        .p(px(12.0))
        .flex()
        .items_center()
        .justify_center()
        .child(step_corner_badge("3", theme))
        .child(
            div()
                .w_full()
                .rounded(px(8.0))
                .bg(rgb(0xFFFFFF))
                .border_1()
                .border_color(rgb(0xCBD5E1))
                .p(px(8.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(mini_format_chip("P", rgb(0xF59E0B), "导出 Png"))
                        .child(mini_format_chip("PDF", rgb(0xEF4444), "导出 Pdf")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(mini_format_chip("W", rgb(0x2563EB), "导出 Word"))
                        .child(mini_format_chip("M", rgb(0x0EA5E9), "导出 MD")),
                ),
        );

    wrap_intro_card(
        preview,
        "编辑并导出",
        "支持调整内容，导出 Word/PDF/图片",
        theme,
    )
}

fn step_corner_badge(num: &'static str, theme: ThemeTokens) -> AnyElement {
    div()
        .absolute()
        .top(px(8.0))
        .left(px(8.0))
        .w(px(22.0))
        .h(px(22.0))
        .rounded(px(6.0))
        .bg(theme.foreground)
        .text_color(theme.background)
        .text_size(px(11.5))
        .font_weight(FontWeight::BOLD)
        .flex()
        .items_center()
        .justify_center()
        .child(num)
        .into_any_element()
}

fn mini_pill(
    label: &'static str,
    bg_color: gpui_kit::Rgba,
    fg_color: gpui_kit::Rgba,
) -> AnyElement {
    div()
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(4.0))
        .bg(bg_color)
        .text_color(fg_color)
        .text_size(px(9.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
        .into_any_element()
}

fn mini_format_chip(
    badge: &'static str,
    badge_bg: gpui_kit::Rgba,
    label: &'static str,
) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .px(px(6.0))
        .py(px(4.0))
        .rounded(px(5.0))
        .bg(rgb(0xF8FAFC))
        .border_1()
        .border_color(rgb(0xE2E8F0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(
            div()
                .px(px(4.0))
                .py(px(1.5))
                .rounded(px(3.0))
                .bg(badge_bg)
                .text_color(rgb(0xFFFFFF))
                .text_size(px(8.0))
                .font_weight(FontWeight::BOLD)
                .child(badge),
        )
        .child(
            div()
                .text_size(px(9.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(0x1E293B))
                .truncate()
                .child(label),
        )
        .into_any_element()
}

fn wrap_intro_card(
    preview: impl IntoElement,
    title: &'static str,
    subtitle: &'static str,
    theme: ThemeTokens,
) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .rounded(theme.radius_panel)
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(preview)
        .child(
            div()
                .p(px(14.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(theme.text_heading)
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.foreground)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(theme.text_xs)
                        .text_color(theme.muted)
                        .child(subtitle),
                ),
        )
        .into_any_element()
}

/// 渲染录制控制与图文编辑导出工作台。
fn render_active_editor_workspace(
    view: &MainConsoleView,
    snap: &TutorialStudioSnapshot,
    doc: &TutorialDocument,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let rec_state = snap.recording_state;
    let is_recording = rec_state == TutorialRecordingState::Recording;
    let is_paused = rec_state == TutorialRecordingState::Paused;
    let is_live = is_recording || is_paused;
    let busy = view.fork.tutorial_busy;

    let top_bar = panel_card(theme)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            Button::new("tut-back")
                                .ghost()
                                .small()
                                .icon(IconName::ArrowLeft)
                                .label("返回")
                                .on_click(cx.listener(|view, _, _, cx| {
                                    let _ = view.bridge.tutorial_close_active();
                                    view.fork.tutorial_export_menu_open = false;
                                    view.fork.tutorial_editing_step_id = None;
                                    view.fork.tutorial_annotating_step_id = None;
                                    view.fork.tutorial_live_polling = false;
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&view.fork.tutorial_title_input)),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .when(is_live, |bar| {
                            bar.child(
                                Button::new("tut-manual-snap")
                                    .small()
                                    .icon(IconName::Image)
                                    .label("补截一步")
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        match view
                                            .bridge
                                            .tutorial_capture_manual_step(Some("手动抓拍关键步骤"))
                                        {
                                            Ok(_) => view.show_notice(
                                                NoticeKind::Success,
                                                "已手动补截当前画面并编号",
                                                cx,
                                            ),
                                            Err(err) => {
                                                view.show_notice(NoticeKind::Error, err, cx)
                                            }
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("tut-toggle-pause")
                                    .small()
                                    .label(if is_paused { "继续录制" } else { "暂停" })
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        if let Ok(next) = view.bridge.tutorial_toggle_pause()
                                            && next.recording_state
                                                == TutorialRecordingState::Recording
                                        {
                                            ensure_live_recording_poller(view, cx);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("tut-stop-generate")
                                    .primary()
                                    .small()
                                    .icon(IconName::Check)
                                    .label("完成并生成")
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        match view.bridge.tutorial_stop_and_generate() {
                                            Ok(next) => {
                                                view.fork.tutorial_live_polling = false;
                                                if let Some(d) = &next.active_tutorial {
                                                    let t = d.title.clone();
                                                    let sum = d.summary.clone();
                                                    view.fork
                                                        .tutorial_title_input
                                                        .update(cx, |s, cx| {
                                                            s.set_value(t, window, cx)
                                                        });
                                                    view.fork
                                                        .tutorial_summary_input
                                                        .update(cx, |s, cx| {
                                                            s.set_value(sum, window, cx)
                                                        });
                                                }
                                                view.show_notice(
                                                    NoticeKind::Success,
                                                    "录制已完成并自动整理步骤与点击标注！",
                                                    cx,
                                                );
                                            }
                                            Err(err) => {
                                                view.show_notice(NoticeKind::Error, err, cx)
                                            }
                                        }
                                        cx.notify();
                                    })),
                            )
                        })
                        .when(!is_live, |bar| {
                            bar.child(Button::new("tut-save-meta").small().label("保存").on_click(
                                cx.listener(|view, _, _, cx| {
                                    let t = view
                                        .fork
                                        .tutorial_title_input
                                        .read(cx)
                                        .value()
                                        .to_string();
                                    let sum = view
                                        .fork
                                        .tutorial_summary_input
                                        .read(cx)
                                        .value()
                                        .to_string();
                                    match view.bridge.tutorial_update_meta(&t, Some(&sum)) {
                                        Ok(_) => view.show_notice(
                                            NoticeKind::Success,
                                            "教程标题与摘要已保存",
                                            cx,
                                        ),
                                        Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(
                                Button::new("tut-add-note-step")
                                    .small()
                                    .icon(IconName::Plus)
                                    .label("补截步骤")
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        match view
                                            .bridge
                                            .tutorial_capture_manual_step(Some("补充操作说明"))
                                        {
                                            Ok(_) => view.show_notice(
                                                NoticeKind::Success,
                                                "已在末尾追加一条带截图的说明步骤",
                                                cx,
                                            ),
                                            Err(err) => {
                                                view.show_notice(NoticeKind::Error, err, cx)
                                            }
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("tut-ai-polish")
                                    .small()
                                    .disabled(busy)
                                    .icon(IconName::Sparkles)
                                    .label(if busy {
                                        "AI 整理中…"
                                    } else {
                                        "AI 生成/润色"
                                    })
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.fork.tutorial_busy = true;
                                        cx.notify();
                                        let bridge = Arc::clone(&view.bridge);
                                        let win_handle = window.window_handle();
                                        cx.spawn(async move |this, cx| {
                                            let res = cx
                                                .background_executor()
                                                .spawn(async move { bridge.tutorial_ai_polish() })
                                                .await;
                                            let _ = this.update(cx, |view, cx| {
                                                view.fork.tutorial_busy = false;
                                                match res {
                                                    Ok(next) => {
                                                        if let Some(d) = &next.active_tutorial {
                                                            let t = d.title.clone();
                                                            let sum = d.summary.clone();
                                                            let _ = win_handle.update(
                                                                cx,
                                                                |_, w, cx| {
                                                                    view.fork
                                                                        .tutorial_title_input
                                                                        .update(cx, |s, cx| {
                                                                            s.set_value(t, w, cx);
                                                                        });
                                                                    view.fork
                                                                        .tutorial_summary_input
                                                                        .update(cx, |s, cx| {
                                                                            s.set_value(sum, w, cx);
                                                                        });
                                                                },
                                                            );
                                                        }
                                                        view.show_notice(
                                                            NoticeKind::Success,
                                                            "AI 图文步骤整理完成",
                                                            cx,
                                                        );
                                                    }
                                                    Err(err) => {
                                                        view.show_notice(NoticeKind::Error, err, cx)
                                                    }
                                                }
                                                cx.notify();
                                            });
                                        })
                                        .detach();
                                    })),
                            )
                            .child(
                                Button::new("tut-export-toggle")
                                    .primary()
                                    .small()
                                    .label(if view.fork.tutorial_export_menu_open {
                                        "收起导出 ▲"
                                    } else {
                                        "导出 ▾"
                                    })
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.fork.tutorial_export_menu_open =
                                            !view.fork.tutorial_export_menu_open;
                                        cx.notify();
                                    })),
                            )
                        }),
                ),
        )
        .when(!is_live, |card| {
            card.child(
                div()
                    .w_full()
                    .child(Input::new(&view.fork.tutorial_summary_input)),
            )
        })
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
                        .gap(px(8.0))
                        .child(soft_tag(
                            theme,
                            match rec_state {
                                TutorialRecordingState::Recording => {
                                    "● 正在实时录制（点击 / 双击 / 常用快捷键）…"
                                }
                                TutorialRecordingState::Paused => "⏸ 录制已暂停",
                                TutorialRecordingState::Idle => "✓ 编辑与导出就绪",
                            },
                        ))
                        .child(soft_tag(theme, format!("共 {} 步", doc.steps.len())))
                        .when(doc.ai_polished, |r| r.child(soft_tag(theme, "AI 已整理")))
                        .child(soft_tag(
                            theme,
                            if snap.external_ai_configured {
                                "外部 LLM"
                            } else {
                                "离线智能引擎"
                            },
                        ))
                        .child({
                            let snap_for_ai = snap.clone();
                            Button::new("tut-open-ai-config-editor")
                                .ghost()
                                .xsmall()
                                .label(if view.fork.tutorial_ai_panel_open {
                                    "收起 AI 配置"
                                } else {
                                    "配置 AI"
                                })
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.fork.tutorial_ai_panel_open =
                                        !view.fork.tutorial_ai_panel_open;
                                    if view.fork.tutorial_ai_panel_open {
                                        sync_ai_inputs_from_snapshot(view, &snap_for_ai, window, cx);
                                    }
                                    cx.notify();
                                }))
                        }),
                )
                .when(is_recording, |r| {
                    r.child(
                        Button::new("tut-refresh-live")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .label("立即刷新")
                            .on_click(cx.listener(|_, _, _, cx| cx.notify())),
                    )
                }),
        );

    // 2×2 四格式导出卡片（严格对应截图：导出 Png / 导出 Pdf / 导出 Word / 导出 Markdown）
    let export_grid = (!is_live && view.fork.tutorial_export_menu_open).then(|| {
        let row1 = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(render_export_format_tile(
                TutorialExportFormat::Png,
                IconName::Image,
                "微软雅黑中文排版 · 纵向高清长图 (.png)",
                theme,
                cx,
            ))
            .child(render_export_format_tile(
                TutorialExportFormat::Pdf,
                IconName::File,
                "A4 完整中文图文分页 · 无损截图 (.pdf)",
                theme,
                cx,
            ));
        let row2 = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(render_export_format_tile(
                TutorialExportFormat::WordDocx,
                IconName::FileText,
                "原生 Word 图文文档 · 含打码标注 (.docx)",
                theme,
                cx,
            ))
            .child(render_export_format_tile(
                TutorialExportFormat::Markdown,
                IconName::SquareTerminal,
                "结构化图文 Markdown + 截图目录 (.md)",
                theme,
                cx,
            ));
        panel_card(theme)
            .child(
                div()
                    .text_size(theme.text_sm)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child("选择导出格式"),
            )
            .child(row1)
            .child(row2)
    });

    let mut steps_col = div().flex().flex_col().gap(px(14.0));
    if doc.steps.is_empty() {
        steps_col = steps_col.child(
            panel_card(theme).child(
                div()
                    .py(px(24.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(theme.text_sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(if is_live {
                                "等待捕捉你的操作步骤…"
                            } else {
                                "当前教程暂无步骤"
                            }),
                    )
                    .child(
                        div()
                            .text_size(theme.text_xs)
                            .text_color(theme.muted)
                            .child("切换到桌面或任意应用窗口点击或按快捷键（会自动过滤本录制窗），或点击上方「补截一步」。"),
                    ),
            ),
        );
    } else {
        let total_steps = doc.steps.len();
        for (idx, step) in doc.steps.iter().enumerate() {
            let step_id = step.id;
            let is_editing = view.fork.tutorial_editing_step_id == Some(step_id);
            let is_annotating = view.fork.tutorial_annotating_step_id == Some(step_id);
            let step_title_clone = step.title.clone();
            let step_desc_clone = step.description.clone();
            let raw_shot_bytes = step
                .screenshot_file
                .as_deref()
                .and_then(|f| view.bridge.tutorial_step_screenshot_png(doc.id, f));
            let has_shot = raw_shot_bytes.is_some();

            let mut card = panel_card(theme).child(
                div()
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
                                    .w(px(24.0))
                                    .h(px(24.0))
                                    .rounded_full()
                                    .flex_shrink_0()
                                    .bg(theme.accent)
                                    .text_color(theme.primary_foreground)
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::BOLD)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(step.step_no.to_string()),
                            )
                            .child(
                                div()
                                    .text_size(theme.text_heading)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(step.title.clone()),
                            )
                            .child(soft_tag(theme, step.action_kind.label()))
                            .when(!step.annotations.is_empty(), |r| {
                                r.child(soft_tag(
                                    theme,
                                    format!("已打码/标注 {}", step.annotations.len()),
                                ))
                            })
                            .when(step.crop.is_some(), |r| r.child(soft_tag(theme, "已裁剪"))),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .when(!is_live && has_shot, |row| {
                                let btn = Button::new(SharedString::from(format!(
                                    "tut-annotate-{step_id}"
                                )))
                                .xsmall()
                                .label(if is_annotating {
                                    "收起标注"
                                } else {
                                    "打码 / 标注 / 裁剪"
                                })
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if view.fork.tutorial_annotating_step_id == Some(step_id) {
                                        view.fork.tutorial_annotating_step_id = None;
                                    } else {
                                        view.fork.tutorial_annotating_step_id = Some(step_id);
                                    }
                                    view.fork.clear_annotation_drag();
                                    cx.notify();
                                }));
                                row.child(if is_annotating {
                                    btn.primary()
                                } else {
                                    btn.ghost()
                                })
                            })
                            .when(!is_live && !is_editing, |row| {
                                row.child(
                                    Button::new(SharedString::from(format!("tut-edit-{step_id}")))
                                        .ghost()
                                        .xsmall()
                                        .label("编辑")
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.fork.tutorial_editing_step_id = Some(step_id);
                                            view.fork.tutorial_step_title_input.update(
                                                cx,
                                                |s, cx| {
                                                    s.set_value(
                                                        step_title_clone.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            );
                                            view.fork.tutorial_step_desc_input.update(
                                                cx,
                                                |s, cx| {
                                                    s.set_value(
                                                        step_desc_clone.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            );
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                Button::new(SharedString::from(format!("tut-up-{step_id}")))
                                    .ghost()
                                    .xsmall()
                                    .disabled(idx == 0)
                                    .label("上移")
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let _ = view.bridge.tutorial_move_step(step_id, -1);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("tut-dn-{step_id}")))
                                    .ghost()
                                    .xsmall()
                                    .disabled(idx + 1 >= total_steps)
                                    .label("下移")
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let _ = view.bridge.tutorial_move_step(step_id, 1);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("tut-rm-{step_id}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Trash)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if view.fork.tutorial_editing_step_id == Some(step_id) {
                                            view.fork.tutorial_editing_step_id = None;
                                        }
                                        if view.fork.tutorial_annotating_step_id == Some(step_id) {
                                            view.fork.tutorial_annotating_step_id = None;
                                        }
                                        let _ = view.bridge.tutorial_remove_step(step_id);
                                        cx.notify();
                                    })),
                            ),
                    ),
            );

            if is_editing {
                card = card.child(
                    div()
                        .p(px(10.0))
                        .rounded(theme.radius_ctrl)
                        .border_1()
                        .border_color(theme.accent)
                        .bg(theme.surface_subtle)
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(Input::new(&view.fork.tutorial_step_title_input))
                        .child(Input::new(&view.fork.tutorial_step_desc_input))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(px(6.0))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "tut-cancel-step-{step_id}"
                                    )))
                                    .ghost()
                                    .xsmall()
                                    .label("取消")
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.fork.tutorial_editing_step_id = None;
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "tut-save-step-{step_id}"
                                    )))
                                    .primary()
                                    .xsmall()
                                    .icon(IconName::Check)
                                    .label("保存步骤")
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let nt = view
                                            .fork
                                            .tutorial_step_title_input
                                            .read(cx)
                                            .value()
                                            .to_string();
                                        let nd = view
                                            .fork
                                            .tutorial_step_desc_input
                                            .read(cx)
                                            .value()
                                            .to_string();
                                        match view
                                            .bridge
                                            .tutorial_update_step_text(step_id, &nt, &nd)
                                        {
                                            Ok(_) => {
                                                view.fork.tutorial_editing_step_id = None;
                                                view.show_notice(
                                                    NoticeKind::Success,
                                                    "步骤文案已保存",
                                                    cx,
                                                );
                                            }
                                            Err(err) => {
                                                view.show_notice(NoticeKind::Error, err, cx)
                                            }
                                        }
                                        cx.notify();
                                    })),
                                ),
                        ),
                );
            } else {
                card = card.child(
                    div()
                        .text_size(theme.text_sm)
                        .text_color(theme.muted)
                        .child(step.description.clone()),
                );
            }

            if let Some(shot_bytes) = raw_shot_bytes {
                if !is_live && is_annotating {
                    card = card.child(render_step_annotation_workspace(
                        view, step, shot_bytes, theme, cx,
                    ));
                } else {
                    let image_arc = Arc::new(Image::from_bytes(ImageFormat::Png, shot_bytes));
                    card = card.child(
                        div()
                            .w_full()
                            .rounded(theme.radius_ctrl)
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.hero_canvas_bg)
                            .overflow_hidden()
                            .child(
                                img(image_arc)
                                    .w_full()
                                    .h(px(280.0))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    );
                }
            }

            steps_col = steps_col.child(card);
        }
    }

    let video_banner = render_video_artifact_banner(view, snap, doc, theme, cx);

    div()
        .w_full()
        .max_w(px(900.0))
        .mx_auto()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(top_bar)
        .when(view.fork.tutorial_ai_panel_open, |col| {
            col.child(render_ai_config_panel(view, theme, cx))
        })
        .when_some(video_banner, |col, banner| col.child(banner))
        .when_some(export_grid, |col, grid| col.child(grid))
        .when_some(snap.last_export_path.clone(), |col, out_path| {
            let copy_path = out_path.clone();
            let reveal_path = out_path.clone();
            col.child(
                div()
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(theme.radius_ctrl)
                    .border_1()
                    .border_color(theme.success)
                    .bg(theme.surface_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(theme.text_xs)
                            .text_color(theme.success)
                            .truncate()
                            .child(format!("✓ 最近导出路径：{out_path}")),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                Button::new("tut-reveal-export-path")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::FolderOpen)
                                    .label("打开所在目录")
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Err(err) =
                                            view.bridge.tutorial_reveal_export(&reveal_path)
                                        {
                                            view.show_notice(NoticeKind::Error, err, cx);
                                        }
                                    })),
                            )
                            .child(
                                Button::new("tut-copy-export-path")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Copy)
                                    .label("复制路径")
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        match view.bridge.copy_to_clipboard(&copy_path) {
                                            Ok(()) => view.show_notice(
                                                NoticeKind::Info,
                                                "已复制导出文件路径",
                                                cx,
                                            ),
                                            Err(err) => {
                                                view.show_notice(NoticeKind::Error, err, cx)
                                            }
                                        }
                                    })),
                            ),
                    ),
            )
        })
        .child(steps_col)
        .into_any_element()
}

fn render_export_format_tile(
    format: TutorialExportFormat,
    icon: IconName,
    desc: &'static str,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    div()
        .id(SharedString::from(format!(
            "tut-export-{}",
            format.extension()
        )))
        .flex_1()
        .min_w_0()
        .px(px(12.0))
        .py(px(10.0))
        .rounded(theme.radius_ctrl)
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface_subtle)
        .cursor_pointer()
        .hover(move |s| s.bg(theme.hover).border_color(theme.accent))
        .on_click(cx.listener(move |view, _, _, cx| {
            if view.fork.tutorial_busy {
                return;
            }
            view.fork.tutorial_busy = true;
            view.fork.tutorial_export_menu_open = false;
            cx.notify();
            let bridge = Arc::clone(&view.bridge);
            cx.spawn(async move |this, cx| {
                let res = cx
                    .background_executor()
                    .spawn(async move { bridge.tutorial_export(format) })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    view.fork.tutorial_busy = false;
                    match res {
                        Ok((path, _)) => view.show_notice(
                            NoticeKind::Success,
                            format!("{}成功：{path}", format.label()),
                            cx,
                        ),
                        Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                    }
                    cx.notify();
                });
            })
            .detach();
        }))
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(Icon::new(icon).size(px(18.0)).text_color(theme.accent))
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(theme.text_sm)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format.label()),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .truncate()
                        .child(desc),
                ),
        )
        .into_any_element()
}
