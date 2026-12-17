//! 主控制台底部「AI MCP 人机协同安全授权条」与内置「AI 控屏助手 (Ctrl+K)」入口：
//! - 直观呈现本地回环认证 MCP 网关实时状态（只读观察 / 后台终端 / 全控协助 / 人工已暂停）；
//! - 一键唤起 Freefall 形态内置 AI 控屏助手（支持本机桌面、活跃远控设备与后台窗口免抢鼠标）；
//! - 严格遵循人机在环安全铁律：仅允许本地人工在此处点击授权或恢复，绝不向模型提供提权/解冻工具。

use gpui_kit::{
    AnyElement, Context, FontWeight, assets::IconName, component::Icon, div, prelude::*, px,
};
use nndesk_domain::{AiAgentPhase, McpControlLevel};

use crate::{console::MainConsoleView, theme::ThemeTokens};

/// 底部授权区的实际高度，供提示层避让。
pub(super) const BAR_HEIGHT: f32 = 38.0;

/// 预留最低窗宽下暂停与授权操作的完整命中区，将认证细节收进状态提示。
pub fn render(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let level = view.bridge.mcp_control_level();
    let paused = view.bridge.mcp_is_paused();
    let agent_snap = view.bridge.ai_agent_snapshot();
    let agent_active = agent_snap.phase.is_active();
    let agent_confirm = agent_snap.phase == AiAgentPhase::AwaitingConfirm;
    let dot_color = if paused {
        theme.warning
    } else if level == McpControlLevel::Operate {
        theme.accent
    } else {
        theme.success
    };
    let status_text = if paused {
        "MCP 已暂停"
    } else {
        "MCP 网关就绪"
    };

    div()
        .id("console-ai-mcp-bar")
        .h(px(BAR_HEIGHT))
        .flex_shrink_0()
        .px(px(14.0))
        .border_t_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .id("console-mcp-status")
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(7.0))
                .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("本地 256-bit 回环认证 · 移动鼠标可中止 AI 操作").build(window, cx))
                .child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(dot_color))
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(status_text),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(
                    div()
                        .id("ai-agent-bar-launcher")
                        .mr(px(4.0))
                        .px(px(9.0))
                        .py(px(2.0))
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(if agent_confirm {
                            theme.warning
                        } else if view.ai_agent_panel_open || agent_active {
                            theme.accent
                        } else {
                            theme.accent.opacity(0.45)
                        })
                        .bg(if agent_confirm {
                            theme.warning.opacity(0.2)
                        } else if view.ai_agent_panel_open || agent_active {
                            theme.accent
                        } else {
                            theme.accent.opacity(if theme.is_dark() { 0.16 } else { 0.1 })
                        })
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.ai_agent_panel_open = !view.ai_agent_panel_open;
                            if view.ai_agent_panel_open
                                && view.bridge.ai_agent_snapshot().phase.is_active()
                            {
                                crate::console::ai_agent_panel::ensure_ai_agent_poller(view, cx);
                            }
                            cx.notify();
                        }))
                        .child(
                            Icon::new(IconName::Sparkles)
                                .size(px(11.0))
                                .text_color(if agent_confirm {
                                    theme.warning
                                } else if view.ai_agent_panel_open || agent_active {
                                    theme.primary_foreground
                                } else {
                                    theme.accent
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if agent_confirm {
                                    theme.warning
                                } else if view.ai_agent_panel_open || agent_active {
                                    theme.primary_foreground
                                } else {
                                    theme.accent
                                })
                                .child(if agent_confirm {
                                    "AI 待确认"
                                } else if agent_active {
                                    "AI 运行中"
                                } else {
                                    "AI 控屏助手  Ctrl+K"
                                }),
                        ),
                )
                .child(level_pill(
                    "mcp-level-view",
                    McpControlLevel::View,
                    level == McpControlLevel::View,
                    theme,
                    cx,
                ))
                .child(level_pill(
                    "mcp-level-bg",
                    McpControlLevel::Background,
                    level == McpControlLevel::Background,
                    theme,
                    cx,
                ))
                .child(level_pill(
                    "mcp-level-operate",
                    McpControlLevel::Operate,
                    level == McpControlLevel::Operate,
                    theme,
                    cx,
                ))
                .child(
                    div()
                        .id("mcp-copy-config-json")
                        .ml(px(6.0))
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.surface)
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .cursor_pointer()
                        .on_click(cx.listener(|view, _, _, cx| {
                            let cfg = view.bridge.mcp_client_config_json();
                            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(cfg));
                            view.show_notice(
                                crate::console::NoticeKind::Success,
                                "已复制 MCP 客户端 JSON 配置（可直接粘贴至 Claude / Cursor / Codex）",
                                cx,
                            );
                        }))
                        .child("复制 MCP 配置"),
                )
                .child(
                    div()
                        .id("mcp-pause-toggle")
                        .ml(px(6.0))
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(if paused { theme.warning } else { theme.border })
                        .bg(if paused {
                            theme.warning.opacity(0.2)
                        } else {
                            theme.surface
                        })
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if paused {
                            theme.warning
                        } else {
                            theme.foreground
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |view, _, _, cx| {
                            let next = !paused;
                            if let Err(error) = view.bridge.set_mcp_paused(next) {
                                view.show_notice(crate::console::NoticeKind::Error, error, cx);
                            }
                            cx.notify();
                        }))
                        .child(if paused { "恢复 AI" } else { "暂停 AI" }),
                ),
        )
        .into_any_element()
}

/// 根据网关返回的权限渲染选中状态，授权失败时向操作者展示原因。
fn level_pill(
    id: &'static str,
    target: McpControlLevel,
    active: bool,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    div()
        .id(id)
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(if active {
            theme.accent.opacity(0.28)
        } else {
            theme.surface
        })
        .bg(if active {
            theme.accent_soft
        } else {
            theme.surface
        })
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if active { theme.accent } else { theme.muted })
        .cursor_pointer()
        .hover(move |style| style.bg(theme.hover).text_color(theme.foreground))
        .on_click(cx.listener(move |view, _, _, cx| {
            if let Err(error) = view.bridge.set_mcp_control_level(target) {
                view.show_notice(crate::console::NoticeKind::Error, error, cx);
            }
            cx.notify();
        }))
        .child(target.label())
        .into_any_element()
}
