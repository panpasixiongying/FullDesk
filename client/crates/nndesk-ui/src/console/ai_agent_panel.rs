//! `nndesk-pro` 内置原生 AI 控屏助手（Freefall 形态，本机 + 远控 + 后台窗口通吃）悬浮面板。
//!
//! 特性：
//! - 复用 `TutorialAiConfig`（DeepSeek / 通义千问 / 豆包 / OpenAI / Ollama + Vision），零重复配置；
//! - 支持三态执行模式：演练预览（默认安全）、实时操作、后台免抢鼠；
//! - 支持本机桌面、任意已连接远控设备、以及本机锁定后台窗口；
//! - 高危动作硬编码人工确认横幅 + 动鼠即停 + 双击 `Esc` 急停 + Dry-Run 落点预览卡。

use std::time::Duration;

use gpui_kit::{
    AnyElement, App, ClickEvent, Context, ElementId, FontWeight, SharedString, Window,
    assets::IconName,
    component::{
        Disableable as _, Icon,
        button::{Button, ButtonVariants as _},
        input::Input,
        switch::Switch,
    },
    div,
    prelude::*,
    px,
};
use nndesk_domain::{
    AiAgentExecMode, AiAgentPhase, AiAgentRunRequest, AiAgentStepStatus, AiAgentTargetScope,
    DEFAULT_AI_AGENT_MAX_STEPS,
};

use crate::{
    console::{ConsoleNav, MainConsoleView, NoticeKind, tutorial_studio_panels},
    theme::{
        ThemeTokens,
        ui_surface::{panel_card, soft_tag},
    },
};

/// 启动或维持 250ms 轻量后台轮询，以便 AI 任务运行期间实时刷新步骤轨迹与高危确认弹窗。
pub(crate) fn ensure_ai_agent_poller(view: &mut MainConsoleView, cx: &mut Context<MainConsoleView>) {
    if view.ai_agent_polling {
        return;
    }
    view.ai_agent_polling = true;
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let keep_going = this
                .update(cx, |view, cx| {
                    let active = view.bridge.ai_agent_snapshot().phase.is_active();
                    cx.notify();
                    if !active {
                        view.ai_agent_polling = false;
                    }
                    active && view.ai_agent_panel_open
                })
                .unwrap_or(false);
            if !keep_going {
                let _ = this.update(cx, |view, _| {
                    view.ai_agent_polling = false;
                });
                break;
            }
        }
    })
    .detach();
}

/// 触发执行当前输入框中的自然语言指令。
pub(crate) fn submit_current_ai_instruction(
    view: &mut MainConsoleView,
    cx: &mut Context<MainConsoleView>,
) {
    let instruction = view.ai_agent_input.read(cx).value().trim().to_owned();
    if instruction.is_empty() {
        view.show_notice(NoticeKind::Info, "请先输入你想让 AI 执行的指令", cx);
        return;
    }
    let snap = view.bridge.ai_agent_snapshot();
    let req = AiAgentRunRequest {
        instruction,
        exec_mode: snap.exec_mode,
        target_scope: snap.target_scope,
        max_steps: DEFAULT_AI_AGENT_MAX_STEPS,
        record_tutorial: snap.record_tutorial,
    };
    match view.bridge.ai_agent_start_task(req) {
        Ok(_) => {
            ensure_ai_agent_poller(view, cx);
            cx.notify();
        }
        Err(err) => {
            view.show_notice(NoticeKind::Error, err, cx);
            cx.notify();
        }
    }
}

/// 渲染主控制台悬浮 AI 控屏助手面板（位于底栏上方居中浮起）。
pub(crate) fn render(
    view: &mut MainConsoleView,
    theme: ThemeTokens,
    _window: &mut Window,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let snap = view.bridge.ai_agent_snapshot();
    if snap.phase.is_active() {
        ensure_ai_agent_poller(view, cx);
    }
    let is_active = snap.phase.is_active();
    let remote_targets = view.bridge.ai_agent_active_remote_targets();
    let local_windows = if snap.exec_mode == AiAgentExecMode::BackgroundWindow {
        view.bridge.tutorial_list_record_windows()
    } else {
        Vec::new()
    };

    let phase_color = match snap.phase {
        AiAgentPhase::AwaitingConfirm | AiAgentPhase::PausedByHuman => theme.warning,
        AiAgentPhase::Failed => theme.danger,
        AiAgentPhase::Completed => theme.success,
        AiAgentPhase::Observing | AiAgentPhase::Planning | AiAgentPhase::Executing => theme.accent,
        AiAgentPhase::Idle | AiAgentPhase::Stopped => theme.subtle,
    };

    // 执行模式三段等宽选择器
    let mut mode_trough = div()
        .w_full()
        .p(px(3.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface_subtle)
        .flex()
        .items_center()
        .gap(px(3.0));
    for mode in AiAgentExecMode::ALL {
        let active = snap.exec_mode == mode;
        mode_trough = mode_trough.child(render_mode_segment(
            ("ai-agent-mode", mode as usize),
            mode.label(),
            active,
            is_active,
            theme,
            cx.listener(move |view, _, _, cx| {
                let _ = view.bridge.ai_agent_set_exec_mode(mode);
                if mode == AiAgentExecMode::BackgroundWindow {
                    let wins = view.bridge.tutorial_list_record_windows();
                    if let Some(first) = wins.first()
                        && let Some(hwnd) = parse_hwnd_id(&first.id)
                    {
                        let _ = view.bridge.ai_agent_set_target_scope(
                            AiAgentTargetScope::BackgroundWindow {
                                hwnd,
                                title: first.title.clone(),
                            },
                        );
                    }
                } else if matches!(
                    view.bridge.ai_agent_snapshot().target_scope,
                    AiAgentTargetScope::BackgroundWindow { .. }
                ) {
                    let _ = view
                        .bridge
                        .ai_agent_set_target_scope(AiAgentTargetScope::LocalDesktop);
                }
                cx.notify();
            }),
        ));
    }

    // 作用目标选择芯片（本机桌面 + 活跃远控设备 + 后台窗口）
    let mut target_row = div().flex().flex_wrap().items_center().gap(px(6.0));
    let is_local = matches!(snap.target_scope, AiAgentTargetScope::LocalDesktop);
    target_row = target_row.child(render_target_chip(
        "ai-agent-target-local",
        IconName::Monitor,
        SharedString::from("本机桌面"),
        is_local,
        is_active,
        theme,
        cx.listener(|view, _, _, cx| {
            let _ = view
                .bridge
                .ai_agent_set_target_scope(AiAgentTargetScope::LocalDesktop);
            if view.bridge.ai_agent_snapshot().exec_mode == AiAgentExecMode::BackgroundWindow {
                let _ = view.bridge.ai_agent_set_exec_mode(AiAgentExecMode::DryRun);
            }
            cx.notify();
        }),
    ));
    for (idx, (dev_id, dev_name)) in remote_targets.into_iter().take(4).enumerate() {
        let selected = matches!(
            &snap.target_scope,
            AiAgentTargetScope::RemoteDevice { device_id, .. } if device_id == &dev_id
        );
        let label = format!("远控 · {dev_name}");
        target_row = target_row.child(render_target_chip(
            ("ai-agent-target-remote", idx),
            IconName::Globe,
            SharedString::from(label),
            selected,
            is_active,
            theme,
            cx.listener(move |view, _, _, cx| {
                let _ = view
                    .bridge
                    .ai_agent_set_target_scope(AiAgentTargetScope::RemoteDevice {
                        device_id: dev_id.clone(),
                        device_name: dev_name.clone(),
                    });
                if view.bridge.ai_agent_snapshot().exec_mode == AiAgentExecMode::BackgroundWindow {
                    let _ = view.bridge.ai_agent_set_exec_mode(AiAgentExecMode::DryRun);
                }
                cx.notify();
            }),
        ));
    }

    // 后台窗口选择行（仅后台免抢鼠模式显示）
    let bg_windows_section = if snap.exec_mode == AiAgentExecMode::BackgroundWindow {
        let mut row = div().flex().flex_wrap().items_center().gap(px(6.0));
        if local_windows.is_empty() {
            row = row.child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.subtle)
                    .child("未发现可锁定的本机应用窗口"),
            );
        } else {
            for (idx, win) in local_windows.into_iter().take(6).enumerate() {
                let Some(hwnd) = parse_hwnd_id(&win.id) else {
                    continue;
                };
                let selected = matches!(
                    snap.target_scope,
                    AiAgentTargetScope::BackgroundWindow { hwnd: h, .. } if h == hwnd
                );
                let title_short: String = win.title.chars().take(18).collect();
                let full_title = win.title.clone();
                row = row.child(render_target_chip(
                    ("ai-agent-bg-win", idx),
                    IconName::AppWindow,
                    SharedString::from(title_short),
                    selected,
                    is_active,
                    theme,
                    cx.listener(move |view, _, _, cx| {
                        let _ = view.bridge.ai_agent_set_target_scope(
                            AiAgentTargetScope::BackgroundWindow {
                                hwnd,
                                title: full_title.clone(),
                            },
                        );
                        cx.notify();
                    }),
                ));
            }
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .child("锁定后台操作窗口（不移动、不抢占你的主鼠标）："),
                )
                .child(row),
        )
    } else {
        None
    };

    // 快捷示例指令芯片
    let quick_prompts = [
        "帮我看一下当前窗口里有哪些主要按钮",
        "把当前页面向下滚动并定位设置入口",
        "帮我点击搜索框并输入测试内容",
    ];
    let mut prompt_chips = div().flex().flex_wrap().items_center().gap(px(6.0));
    for (idx, prompt) in quick_prompts.iter().enumerate() {
        let text = (*prompt).to_owned();
        prompt_chips = prompt_chips.child(
            div()
                .id(("ai-agent-quick-prompt", idx))
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface_subtle)
                .text_size(px(11.0))
                .text_color(theme.muted)
                .cursor_pointer()
                .hover(move |s| s.bg(theme.hover).text_color(theme.foreground))
                .on_click(cx.listener(move |view, _, window, cx| {
                    let val = text.clone();
                    view.ai_agent_input
                        .update(cx, |s, cx| s.set_value(val, window, cx));
                    cx.notify();
                }))
                .child(*prompt),
        );
    }

    // 步骤轨迹区
    let mut steps_list = div()
        .id("ai-agent-steps-scroll")
        .w_full()
        .max_h(px(196.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(6.0));
    if snap.steps.is_empty() {
        steps_list = steps_list.child(
            div()
                .px(px(10.0))
                .py(px(12.0))
                .rounded(px(8.0))
                .bg(theme.surface_subtle)
                .text_size(px(11.5))
                .text_color(theme.subtle)
                .child("输入一句话，AI 将自动读取当前画面 + UIA 控件树并按步规划执行。默认开启「演练预览」，不会误点任何内容。"),
        );
    } else {
        for step in &snap.steps {
            let (badge_text, badge_color) = match step.status {
                AiAgentStepStatus::Executed => ("已执行", theme.success),
                AiAgentStepStatus::DryRunPreview => ("演练预览", theme.accent),
                AiAgentStepStatus::AwaitingConfirm => ("待确认", theme.warning),
                AiAgentStepStatus::Planned => ("已规划", theme.muted),
                AiAgentStepStatus::Rejected => ("已拒绝", theme.warning),
                AiAgentStepStatus::Blocked => ("安全拦截", theme.danger),
                AiAgentStepStatus::Failed => ("失败", theme.danger),
            };
            let coord_text = step
                .preview_coords
                .map(|(x, y)| format!("({x}, {y})"))
                .unwrap_or_default();
            steps_list = steps_list.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface)
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .py(px(1.5))
                                            .rounded(px(4.0))
                                            .bg(badge_color.opacity(0.14))
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(badge_color)
                                            .child(format!("#{} {badge_text}", step.step_index)),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .truncate()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child(step.action_summary.clone()),
                                    ),
                            )
                            .when(!coord_text.is_empty(), |row| {
                                row.child(
                                    div()
                                        .font_family(ThemeTokens::mono_font_family())
                                        .text_size(px(10.5))
                                        .text_color(theme.subtle)
                                        .child(coord_text),
                                )
                            }),
                    )
                    .when_some(step.risk_note.clone(), |card, note| {
                        card.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.warning)
                                .child(format!("⚠ {note}")),
                        )
                    }),
            );
        }
    }

    let card = panel_card(theme)
        .id("ai-agent-floating-card")
        .w(px(680.0))
        .max_w(px(760.0))
        .p(px(16.0))
        .gap(px(12.0))
        .shadow_lg()
        // 顶部标题行
        .child(
            div()
                .pb(px(10.0))
                .border_b_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .w(px(32.0))
                                .h(px(32.0))
                                .flex_shrink_0()
                                .rounded(px(8.0))
                                .bg(theme.accent.opacity(if theme.is_dark() { 0.2 } else { 0.1 }))
                                .border_1()
                                .border_color(theme.accent.opacity(0.25))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::Sparkles)
                                        .size(px(15.0))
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
                                                .text_size(px(13.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.foreground)
                                                .child("AI 控屏助手"),
                                        )
                                        .child(
                                            div()
                                                .px(px(7.0))
                                                .py(px(1.5))
                                                .rounded(px(99.0))
                                                .bg(phase_color.opacity(0.14))
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(phase_color)
                                                .child(snap.phase.label()),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(theme.subtle)
                                        .child("本机 + 远控通吃 · 动鼠即停 · 双击 Esc 急停 · 高危操作强制确认"),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("ai-agent-open-model-config")
                                .px(px(8.0))
                                .py(px(4.0))
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(if snap.model_configured {
                                    theme.border
                                } else {
                                    theme.warning
                                })
                                .bg(theme.surface_subtle)
                                .text_size(px(11.0))
                                .text_color(if snap.model_configured {
                                    theme.muted
                                } else {
                                    theme.warning
                                })
                                .cursor_pointer()
                                .hover(move |s| s.bg(theme.hover).text_color(theme.foreground))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.ai_agent_panel_open = false;
                                    view.active_nav = ConsoleNav::TutorialStudio;
                                    view.fork.tutorial_ai_panel_open = true;
                                    let tut_snap = view.bridge.tutorial_studio_snapshot();
                                    tutorial_studio_panels::sync_ai_inputs_from_snapshot(
                                        view, &tut_snap, window, cx,
                                    );
                                    cx.notify();
                                }))
                                .child(snap.active_model_label.clone()),
                        )
                        .child(
                            div()
                                .id("ai-agent-close-btn")
                                .w(px(26.0))
                                .h(px(26.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .hover(move |s| s.bg(theme.hover))
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.ai_agent_panel_open = false;
                                    cx.notify();
                                }))
                                .child(
                                    Icon::new(IconName::X)
                                        .size(px(13.0))
                                        .text_color(theme.muted),
                                ),
                        ),
                ),
        )
        // 目标与模式控制区
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(8.0))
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
                                .child(target_row),
                        )
                        .child(div().w(px(248.0)).flex_shrink_0().child(mode_trough)),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.subtle)
                        .child(format!(
                            "当前目标：{} · {}",
                            snap.target_scope.display_label(),
                            snap.exec_mode.short_hint()
                        )),
                )
                .when_some(bg_windows_section, |col, sec| col.child(sec)),
        )
        // AI 控屏 ↔ 图文教程工作室联动开关（「边做边录图文 + 跟鼠 MP4 教程」）
        .child({
            let rec_on = snap.record_tutorial;
            div()
                .id("ai-agent-record-tutorial-row")
                .w_full()
                .px(px(11.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(if rec_on {
                    theme.accent.opacity(0.6)
                } else {
                    theme.border
                })
                .bg(if rec_on {
                    theme.accent.opacity(if theme.is_dark() { 0.14 } else { 0.06 })
                } else {
                    theme.surface_subtle
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .when(!is_active, |el| {
                    el.cursor_pointer().on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(fb) = view.bridge.fork_bridge() {
                            let _ = fb.ai_agent_set_record_tutorial(!rec_on);
                        }
                        cx.notify();
                    }))
                })
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            Icon::new(IconName::Video)
                                .size(px(14.0))
                                .text_color(if rec_on { theme.accent } else { theme.muted }),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child("边做边录图文 + 跟鼠 MP4 教程"),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(theme.muted)
                                        .child(if rec_on {
                                            "已开启：AI 每执行一步将自动截图画光圈并同步跟鼠录屏，任务结束可一键打开打码/导出"
                                        } else {
                                            "开启后，让 AI 帮你操作一遍即可顺手产出带截图图文教程与跟鼠 MP4"
                                        }),
                                ),
                        ),
                )
                .child(
                    Switch::new("ai-agent-record-tutorial-switch")
                        .checked(rec_on)
                        .disabled(is_active)
                        .on_click(cx.listener(|view, checked: &bool, _, cx| {
                            if let Some(fb) = view.bridge.fork_bridge() {
                                let _ = fb.ai_agent_set_record_tutorial(*checked);
                            }
                            cx.notify();
                        })),
                )
        })
        // 自然语言指令输入行
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&view.ai_agent_input)),
                        )
                        .child(if is_active {
                            Button::new("ai-agent-stop-btn")
                                .danger()
                                .label("急停 (Esc×2)")
                                .on_click(cx.listener(|view, _, _, cx| {
                                    let _ = view.bridge.ai_agent_stop();
                                    cx.notify();
                                }))
                                .into_any_element()
                        } else {
                            Button::new("ai-agent-run-btn")
                                .primary()
                                .label(if snap.exec_mode == AiAgentExecMode::DryRun {
                                    "演练规划"
                                } else {
                                    "立即执行"
                                })
                                .on_click(cx.listener(|view, _, _, cx| {
                                    submit_current_ai_instruction(view, cx);
                                }))
                                .into_any_element()
                        })
                        .when(!snap.steps.is_empty() && !is_active, |row| {
                            row.child(
                                Button::new("ai-agent-clear-btn")
                                    .ghost()
                                    .label("清空")
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        let _ = view.bridge.ai_agent_clear_history();
                                        cx.notify();
                                    })),
                            )
                        }),
                )
                .child(prompt_chips),
        )
        // 高危动作硬编码确认横幅
        .when_some(snap.pending_confirm.clone(), |col, confirm| {
            let cid_ok = confirm.confirm_id.clone();
            let cid_no = confirm.confirm_id.clone();
            col.child(
                div()
                    .id("ai-agent-confirm-banner")
                    .w_full()
                    .p(px(12.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(theme.warning)
                    .bg(theme.warning.opacity(if theme.is_dark() { 0.16 } else { 0.1 }))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(format!("高危动作待确认：{}", confirm.action_summary)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.muted)
                                    .child(confirm.reason),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                Button::new("ai-agent-confirm-reject")
                                    .danger()
                                    .label("拒绝拦截")
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let _ =
                                            view.bridge.ai_agent_confirm_pending(&cid_no, false);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("ai-agent-confirm-approve")
                                    .primary()
                                    .label("允许执行")
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let _ = view.bridge.ai_agent_confirm_pending(&cid_ok, true);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
        })
        // Dry-Run 落点预览卡
        .when_some(snap.last_dry_run_marker.clone(), |col, marker| {
            col.child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.accent.opacity(0.4))
                    .bg(theme.accent.opacity(if theme.is_dark() { 0.14 } else { 0.07 }))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(soft_tag(theme, format!("演练落点 · {}", marker.action_kind)))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(ThemeTokens::mono_font_family())
                                    .text_size(px(11.5))
                                    .text_color(theme.foreground)
                                    .child(format!(
                                        "{} @ ({}, {}) / {}×{}",
                                        marker.label,
                                        marker.x,
                                        marker.y,
                                        marker.screen_width,
                                        marker.screen_height
                                    )),
                            ),
                    )
                    .when(snap.exec_mode == AiAgentExecMode::DryRun && !is_active, |row| {
                        row.child(
                            Button::new("ai-agent-promote-live")
                                .primary()
                                .label("切实时执行")
                                .disabled(snap.human_paused)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    let _ = view
                                        .bridge
                                        .ai_agent_set_exec_mode(AiAgentExecMode::Live);
                                    submit_current_ai_instruction(view, cx);
                                })),
                        )
                    }),
            )
        })
        // 总结或报错条
        .when_some(snap.error.clone(), |col, err| {
            col.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(7.0))
                    .bg(theme.danger.opacity(0.12))
                    .text_size(px(11.5))
                    .text_color(theme.danger)
                    .child(err),
            )
        })
        .when_some(snap.summary.clone(), |col, summary| {
            col.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(7.0))
                    .bg(theme.surface_subtle)
                    .text_size(px(11.5))
                    .text_color(theme.foreground)
                    .child(summary),
            )
        })
        // AI 边做边录完成后一键直达图文教程工作室（编辑 / 打码 / 导出）
        .when_some(
            (!is_active)
                .then_some(snap.last_recorded_tutorial_id)
                .flatten(),
            |col, tid| {
                col.child(
                    div()
                        .id("ai-agent-recorded-tutorial-banner")
                        .w_full()
                        .px(px(12.0))
                        .py(px(9.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(theme.success)
                        .bg(theme.success.opacity(if theme.is_dark() { 0.16 } else { 0.08 }))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    Icon::new(IconName::Check)
                                        .size(px(14.0))
                                        .text_color(theme.success),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child("已自动生成本次实操图文教程（含步骤截图与跟鼠 MP4）"),
                                ),
                        )
                        .child(
                            Button::new("ai-agent-open-recorded-tutorial")
                                .primary()
                                .label("打开教程编辑 / 导出 →")
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    let opened = if let Some(fb) = view.bridge.fork_bridge() {
                                        fb.tutorial_open(tid)
                                    } else {
                                        view.bridge.tutorial_open(tid)
                                    };
                                    match opened {
                                        Ok(next) => {
                                            if let Some(doc) = &next.active_tutorial {
                                                let t = doc.title.clone();
                                                let sum = doc.summary.clone();
                                                view.fork.tutorial_title_input.update(cx, |s, cx| {
                                                    s.set_value(t, window, cx);
                                                });
                                                view.fork.tutorial_summary_input.update(
                                                    cx,
                                                    |s, cx| {
                                                        s.set_value(sum, window, cx);
                                                    },
                                                );
                                            }
                                            view.fork.tutorial_editing_step_id = None;
                                            view.fork.tutorial_annotating_step_id = None;
                                            view.fork.tutorial_export_menu_open = false;
                                            view.ai_agent_panel_open = false;
                                            view.active_nav = ConsoleNav::TutorialStudio;
                                        }
                                        Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                                    }
                                    cx.notify();
                                })),
                        ),
                )
            },
        )
        // 步骤轨迹
        .child(steps_list);

    div()
        .id("ai-agent-overlay-backdrop")
        .absolute()
        .inset_0()
        .bottom(px(30.0))
        .bg(theme.background.opacity(0.32))
        .flex()
        .items_end()
        .justify_center()
        .pb(px(16.0))
        .px(px(16.0))
        .on_click(cx.listener(|view, _, _, cx| {
            view.ai_agent_panel_open = false;
            cx.notify();
        }))
        .child(
            div()
                .id("ai-agent-floating-stop-prop")
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(card),
        )
        .into_any_element()
}

fn parse_hwnd_id(id: &str) -> Option<u64> {
    let hex = id.strip_prefix("hwnd:")?;
    u64::from_str_radix(hex, 16).ok()
}

fn render_mode_segment(
    id: impl Into<ElementId>,
    label: &'static str,
    selected: bool,
    disabled: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .h(px(26.0))
        .px(px(6.0))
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
        .when(disabled, |el| el.cursor_not_allowed().opacity(0.55))
        .when(!disabled, |el| {
            el.cursor_pointer()
                .hover(move |s| if selected { s } else { s.bg(theme.hover) })
                .on_click(on_click)
        })
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.0))
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(if selected { theme.accent } else { theme.muted })
        .child(label)
        .into_any_element()
}

fn render_target_chip(
    id: impl Into<ElementId>,
    icon: IconName,
    label: SharedString,
    selected: bool,
    disabled: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .px(px(9.0))
        .py(px(4.0))
        .rounded(px(7.0))
        .border_1()
        .border_color(if selected { theme.accent } else { theme.border })
        .bg(if selected {
            theme.accent.opacity(if theme.is_dark() { 0.18 } else { 0.1 })
        } else {
            theme.surface_subtle
        })
        .when(disabled, |el| el.cursor_not_allowed().opacity(0.55))
        .when(!disabled, |el| {
            el.cursor_pointer()
                .hover(move |s| if selected { s } else { s.bg(theme.hover) })
                .on_click(on_click)
        })
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(
            Icon::new(icon)
                .size(px(11.5))
                .text_color(if selected { theme.accent } else { theme.muted }),
        )
        .child(
            div()
                .text_size(px(11.0))
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if selected {
                    theme.accent
                } else {
                    theme.foreground
                })
                .child(label),
        )
        .into_any_element()
}
