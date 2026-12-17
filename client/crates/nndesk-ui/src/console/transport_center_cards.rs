//! 传输协议控制中心可复用卡片组件：
//! 1. 顶部实时承载状态 Hero 卡 + 5 阶段「先建后切（Make-Before-Break）」可视化步进条；
//! 2. 三大传输协议（经典原生 / NN 企业级增强 / Fake-TCP TLS 1.3）立体主选卡片；
//! 3. 右栏协议互斥/协同实时仲裁卡与平滑切流审计轨迹卡。
//!
//! 全部色值严格消费 `ThemeTokens`，适配浅/深双主题，零硬编码色值。

use gpui_kit::{
    AnyElement, Context, FontWeight, Hsla, SharedString, assets::IconName, component::Icon, div,
    prelude::*, px,
};
use nndesk_domain::{
    CarrierHandoffPhase, CarrierHandoffSnapshot, LinkAlgorithmMode, ProtocolConflictReport,
};

use crate::{console::MainConsoleView, theme::ThemeTokens};

/// 渲染顶部实时承载 Hero 卡 + 5 阶段 Make-Before-Break 步进条。
pub(super) fn render_live_hero_card(
    view: &MainConsoleView,
    handoff: &CarrierHandoffSnapshot,
    report: &ProtocolConflictReport,
    active_sessions: usize,
    theme: ThemeTokens,
) -> AnyElement {
    let active_mode = view.settings_draft.uu_engine.effective_link_mode();
    let is_switching = view.carrier_handoff_busy || handoff.phase.is_in_progress();
    let is_rolled_back = handoff.phase == CarrierHandoffPhase::RolledBack;
    let dot_color = if is_rolled_back {
        theme.danger
    } else if is_switching {
        theme.warning
    } else {
        theme.success
    };

    let mode_headline = match active_mode {
        LinkAlgorithmMode::Classic => "经典原生（Iroh QUIC 原生直通）",
        LinkAlgorithmMode::UuEnhanced => "Full 企业级协议（QUIC + FF 数据面）",
        LinkAlgorithmMode::FakeTcpStealth => "Fake-TCP 穿透（TLS 1.3 指纹伪装）",
    };

    let status_sub = if is_switching {
        let target_label = handoff
            .target_mode
            .map(LinkAlgorithmMode::label)
            .unwrap_or("目标协议");
        format!(
            "正在平滑切换至「{target_label}」· 当前阶段：{}（旧链路保持 100% 推流，零断线）",
            handoff.phase.label()
        )
    } else if is_rolled_back {
        handoff
            .last_error
            .clone()
            .unwrap_or_else(|| "目标协议探测失败，已零断帧自动回滚至原协议".to_owned())
    } else if active_sessions > 0 {
        format!(
            "当前有 {active_sessions} 个活跃远控会话受「先建后切」保护 · 切换协议时自动对齐 IDR 关键帧，不黑屏、不断连"
        )
    } else {
        "随时点击下方任意协议卡片即可一键切换；若远控会话进行中，系统自动执行 5 阶段无感热切与失败回滚"
            .to_owned()
    };

    let switch_ms_text = handoff
        .last_switch_ms
        .map(|ms| format!("{ms}ms"))
        .unwrap_or_else(|| "--".to_owned());

    let metrics_row = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(hero_metric_pill(
            "活跃会话",
            format!("{active_sessions}"),
            if active_sessions > 0 {
                theme.success
            } else {
                theme.foreground
            },
            theme,
        ))
        .child(hero_metric_pill(
            "生效 MTU",
            format!("{}B", report.effective_mtu_bytes),
            theme.foreground,
            theme,
        ))
        .child(hero_metric_pill(
            "互斥避让",
            format!("{} 项", report.suppressed.len()),
            if report.suppressed.is_empty() {
                theme.success
            } else {
                theme.warning
            },
            theme,
        ))
        .child(hero_metric_pill(
            "上次切流",
            switch_ms_text,
            theme.accent,
            theme,
        ));

    let active_step = if is_switching {
        handoff.phase.step_index()
    } else if is_rolled_back {
        2
    } else {
        6 // 全部稳态完成
    };

    let step_titles = [
        (1u8, "1. 预热核验"),
        (2u8, "2. 并行建链"),
        (3u8, "3. 互斥仲裁"),
        (4u8, "4. IDR 切流"),
        (5u8, "5. 200ms 排空"),
    ];

    let mut stepper = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .pt(px(2.0));
    for (idx, label) in step_titles {
        let (bg, border, fg) = if is_rolled_back && idx == 2 {
            (theme.danger.opacity(0.14), theme.danger, theme.danger)
        } else if is_switching && idx == active_step {
            (theme.accent, theme.accent, theme.primary_foreground)
        } else if idx < active_step {
            (
                theme
                    .success
                    .opacity(if theme.is_dark() { 0.14 } else { 0.10 }),
                theme.success.opacity(0.45),
                theme.success,
            )
        } else {
            (theme.surface_subtle, theme.border, theme.muted)
        };
        stepper = stepper.child(
            div()
                .flex_1()
                .min_w(px(108.0))
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(7.0))
                .border_1()
                .border_color(border)
                .bg(bg)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .font_weight(if is_switching && idx == active_step {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(fg)
                .child(label),
        );
    }

    div()
        .w_full()
        .p(px(16.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(if is_rolled_back {
            theme.danger.opacity(0.6)
        } else if is_switching {
            theme.accent
        } else {
            theme.border_strong
        })
        .bg(theme.surface)
        .shadow_sm()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(10.0))
                        .min_w_0()
                        .child(
                            div().pt(px(5.0)).child(
                                div()
                                    .w(px(9.0))
                                    .h(px(9.0))
                                    .rounded_full()
                                    .bg(dot_color)
                                    .flex_shrink_0(),
                            ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .text_size(theme.text_body)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.foreground)
                                                .child(format!("当前主承载：{mode_headline}")),
                                        )
                                        .child(
                                            div()
                                                .px(px(8.0))
                                                .py(px(2.0))
                                                .rounded(px(999.0))
                                                .bg(theme.accent_soft)
                                                .border_1()
                                                .border_color(theme.accent.opacity(0.35))
                                                .font_family(ThemeTokens::mono_font_family())
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.accent)
                                                .child(format!(
                                                    "Epoch #{} · 零断流",
                                                    handoff.epoch
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(theme.text_xs)
                                        .text_color(if is_rolled_back {
                                            theme.danger
                                        } else {
                                            theme.muted
                                        })
                                        .child(status_sub),
                                ),
                        ),
                )
                .child(metrics_row),
        )
        .child(
            div()
                .p(px(10.0))
                .rounded(px(9.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(11.0))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("Make-Before-Break 平滑切流管线（先建后切 · 失败自动回滚）"),
                        )
                        .child(
                            div()
                                .font_family(ThemeTokens::mono_font_family())
                                .text_color(if is_rolled_back {
                                    theme.danger
                                } else if is_switching {
                                    theme.accent
                                } else {
                                    theme.success
                                })
                                .child(handoff.phase.label()),
                        ),
                )
                .child(stepper),
        )
        .into_any_element()
}

/// 渲染三大主传输协议卡片网格（点击即触发平滑切换）。
pub(super) fn render_protocol_cards_row(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let active_mode = view.settings_draft.uu_engine.effective_link_mode();
    let busy = view.carrier_handoff_busy;

    div()
        .w_full()
        .flex()
        .flex_wrap()
        .gap(px(12.0))
        .child(protocol_card(
            ProtocolCardSpec {
                id: "tc-proto-classic",
                mode: LinkAlgorithmMode::Classic,
                icon: IconName::Wifi,
                icon_tint: theme.os_macos,
                title: "经典原生（QUIC）",
                description:
                    "不额外改包、不跑增强算法，直接使用原生 Iroh QUIC / P2P 与 ABR；延迟最低、CPU 最省。",
                scenario: "局域网 / 稳定宽带 / 正常 UDP",
                carrier: "Iroh QUIC (UDP)",
                requirement: "零额外系统权限",
                requirement_color: theme.success,
            },
            active_mode == LinkAlgorithmMode::Classic,
            busy,
            theme,
            cx,
        ))
        .child(protocol_card(
            ProtocolCardSpec {
                id: "tc-proto-uu",
                mode: LinkAlgorithmMode::UuEnhanced,
                icon: IconName::Rocket,
                icon_tint: theme.accent,
                title: "Full 企业级协议",
                description:
                    "在 QUIC 上叠加 FF 数据面包长黑洞绕行、ECMP 4 路并行择优、95% 置信界 RS-FEC 与多中继评分；专治跨网弱网丢包，局域网带宽充足时体感接近原生。",
                scenario: "跨公网 / 丢包 / 晚高峰 / 高刷",
                carrier: "QUIC + FF 数据面 [F1~F12]",
                requirement: "零额外系统权限",
                requirement_color: theme.success,
            },
            active_mode == LinkAlgorithmMode::UuEnhanced,
            busy,
            theme,
            cx,
        ))
        .child(protocol_card(
            ProtocolCardSpec {
                id: "tc-proto-faketcp",
                mode: LinkAlgorithmMode::FakeTcpStealth,
                icon: IconName::ShieldKeyhole,
                icon_tint: theme.warning,
                title: "Fake-TCP 穿透（TLS 1.3）",
                description:
                    "真实原始 IPv4/TCP 帧 + TLS 1.3 伪装（零内核重传，绕过 UDP 封锁与 DPI）；优先走 Npcap/SOCK_RAW，缺驱动时自动回退 TLS-over-TCP。",
                scenario: "UDP 封锁 / 企业严苛防火墙 / DPI",
                carrier: "Raw Fake-TCP + TLS 1.3",
                requirement: "Npcap / RST 抑制（缺省自动回退）",
                requirement_color: theme.warning,
            },
            active_mode == LinkAlgorithmMode::FakeTcpStealth,
            busy,
            theme,
            cx,
        ))
        .into_any_element()
}

struct ProtocolCardSpec {
    id: &'static str,
    mode: LinkAlgorithmMode,
    icon: IconName,
    icon_tint: Hsla,
    title: &'static str,
    description: &'static str,
    scenario: &'static str,
    carrier: &'static str,
    requirement: &'static str,
    requirement_color: Hsla,
}

fn protocol_card(
    spec: ProtocolCardSpec,
    active: bool,
    busy: bool,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let mode = spec.mode;
    let pill = if active {
        div()
            .flex_shrink_0()
            .whitespace_nowrap()
            .px(px(8.0))
            .py(px(2.5))
            .rounded(px(999.0))
            .bg(theme.accent)
            .text_color(theme.primary_foreground)
            .text_size(px(10.5))
            .font_weight(FontWeight::SEMIBOLD)
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(Icon::new(IconName::CircleCheck).size(px(11.0)))
            .child("使用中")
    } else {
        div()
            .flex_shrink_0()
            .whitespace_nowrap()
            .px(px(8.0))
            .py(px(2.5))
            .rounded(px(999.0))
            .bg(theme.surface_subtle)
            .border_1()
            .border_color(theme.border)
            .text_color(theme.muted)
            .text_size(px(10.5))
            .font_weight(FontWeight::MEDIUM)
            .child(if busy { "切流中…" } else { "平滑切入" })
    };

    div()
        .id(spec.id)
        .flex_1()
        .min_w(px(208.0))
        .overflow_hidden()
        .p(px(14.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(if active { theme.accent } else { theme.border })
        // 选中态使用 100% 不透明的 `theme.selected` 表面且不叠加半透明底 + shadow_sm，
        // 彻底根治 Windows D3D11 下投影透底灰斑与重绘闪烁问题。
        .bg(if active {
            theme.selected
        } else {
            theme.surface
        })
        .when(!active && !busy, |el| {
            el.cursor_pointer()
                .hover(move |s| s.border_color(theme.accent).bg(theme.hover))
        })
        .when(busy && !active, |el| el.opacity(0.65).cursor_not_allowed())
        .on_click(cx.listener(move |view, _, window, cx| {
            if !active && !view.carrier_handoff_busy {
                view.switch_transport_protocol_async(mode, window, cx);
            }
        }))
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .w(px(28.0))
                                        .h(px(28.0))
                                        .flex_shrink_0()
                                        .rounded(px(8.0))
                                        .bg(spec.icon_tint.opacity(if theme.is_dark() {
                                            0.18
                                        } else {
                                            0.12
                                        }))
                                        .text_color(spec.icon_tint)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(Icon::new(spec.icon).size(px(15.0))),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(theme.text_sm)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .line_height(px(17.0))
                                        .text_color(theme.foreground)
                                        .child(spec.title),
                                ),
                        )
                        .child(pill),
                )
                .child(
                    div()
                        .text_size(theme.text_xs)
                        .text_color(theme.muted)
                        .line_height(px(17.0))
                        .child(spec.description),
                ),
        )
        .child(
            div()
                .pt(px(10.0))
                .border_t_1()
                .border_color(theme.border)
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(spec_line(
                    "适用场景",
                    spec.scenario,
                    theme.foreground,
                    false,
                    theme,
                ))
                .child(spec_line(
                    "承载协议",
                    spec.carrier,
                    theme.foreground,
                    true,
                    theme,
                ))
                .child(spec_line(
                    "系统要求",
                    spec.requirement,
                    spec.requirement_color,
                    false,
                    theme,
                )),
        )
        .into_any_element()
}

/// 渲染右栏：协议互斥/协同实时仲裁卡 + 平滑切换审计轨迹卡。
pub(super) fn render_arbiter_and_audit_column(
    handoff: &CarrierHandoffSnapshot,
    report: &ProtocolConflictReport,
    theme: ThemeTokens,
) -> AnyElement {
    let suppressed_count = report.suppressed.len();
    let badge_color = if suppressed_count == 0 {
        theme.success
    } else {
        theme.warning
    };

    let mut suppressed_box = div().flex().flex_col().gap(px(6.0));
    if report.suppressed.is_empty() {
        suppressed_box = suppressed_box.child(
            div()
                .p(px(10.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .text_size(theme.text_xs)
                .text_color(theme.muted)
                .child("当前协议下无互斥冲突项，所选算法与上层平面均正交协同工作。"),
        );
    } else {
        for item in &report.suppressed {
            suppressed_box = suppressed_box.child(
                div()
                    .p(px(9.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.warning.opacity(0.35))
                    .bg(theme
                        .warning
                        .opacity(if theme.is_dark() { 0.10 } else { 0.06 }))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(theme.text_xs)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.warning)
                            .child(format!("× {}", item.module)),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.muted)
                            .child(item.reason.clone()),
                    ),
            );
        }
    }

    let mut synergy_pills = div().flex().flex_wrap().gap(px(5.0));
    for item in &report.synergistic {
        synergy_pills = synergy_pills.child(
            div()
                .px(px(8.0))
                .py(px(3.5))
                .rounded(px(6.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .text_size(px(11.0))
                .text_color(theme.foreground)
                .child(format!("✓ {item}")),
        );
    }
    if report.synergistic.is_empty() {
        synergy_pills = synergy_pills.child(
            div()
                .px(px(8.0))
                .py(px(3.5))
                .rounded(px(6.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .text_size(px(11.0))
                .text_color(theme.muted)
                .child("✓ 原生 Iroh QUIC / P2P / 全部业务平面"),
        );
    }

    let arbiter_card = div()
        .p(px(14.0))
        .rounded(px(12.0))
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
                .pb(px(8.0))
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(theme.text_sm)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(
                            Icon::new(if suppressed_count == 0 {
                                IconName::ShieldCheck
                            } else {
                                IconName::ShieldAlert
                            })
                            .size(px(15.0)),
                        )
                        .child("协议互斥与协同仲裁"),
                )
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(999.0))
                        .bg(badge_color.opacity(if theme.is_dark() { 0.16 } else { 0.10 }))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(badge_color)
                        .child(if suppressed_count == 0 {
                            "零冲突".to_owned()
                        } else {
                            format!("已避让 {suppressed_count} 项")
                        }),
                ),
        )
        .child(
            div()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.warning)
                .child(format!("自动互斥避让（{suppressed_count} 项）")),
        )
        .child(suppressed_box)
        .child(
            div()
                .pt(px(6.0))
                .border_t_1()
                .border_color(theme.border)
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.success)
                        .child("正交协同生效"),
                )
                .child(synergy_pills),
        )
        .child(
            div()
                .mt(px(2.0))
                .p(px(9.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("零断流平滑切换安全承诺"),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .child("• 目标协议握手失败或超时 → 自动回滚保留原载体"),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .child("• 切流严格对齐 IDR 关键帧，键鼠/文件/终端不断开"),
                ),
        );

    let mut events_box = div().flex().flex_col().gap(px(6.0));
    for ev in handoff.recent_events.iter().take(5) {
        let ev_color = if ev.rolled_back {
            theme.danger
        } else {
            theme.success
        };
        events_box = events_box.child(
            div()
                .p(px(8.0))
                .rounded(px(7.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .font_family(ThemeTokens::mono_font_family())
                        .text_size(px(10.5))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ev_color)
                                .child(if ev.rolled_back {
                                    format!("ROLLBACK · Epoch #{}", ev.epoch)
                                } else {
                                    format!("EPOCH #{}", ev.epoch)
                                }),
                        )
                        .child(
                            div()
                                .text_color(theme.muted)
                                .child(format!("{}ms", ev.elapsed_ms)),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .child(ev.detail.clone()),
                ),
        );
    }

    let audit_card = div()
        .p(px(14.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .text_size(theme.text_sm)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child("平滑切换审计轨迹"),
        )
        .child(events_box);

    div()
        .w(px(308.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(arbiter_card)
        .child(audit_card)
        .into_any_element()
}

fn hero_metric_pill(
    label: &'static str,
    value: String,
    value_color: Hsla,
    theme: ThemeTokens,
) -> AnyElement {
    div()
        .px(px(10.0))
        .py(px(5.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(11.0))
                .text_color(theme.muted)
                .child(label),
        )
        .child(
            div()
                .font_family(ThemeTokens::mono_font_family())
                .text_size(theme.text_xs)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(value_color)
                .child(SharedString::from(value)),
        )
        .into_any_element()
}

fn spec_line(
    label: &'static str,
    value: &'static str,
    value_color: Hsla,
    mono: bool,
    theme: ThemeTokens,
) -> AnyElement {
    let mut val_el = div()
        .min_w_0()
        .flex_1()
        .text_right()
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .line_height(px(15.0))
        .text_color(value_color)
        .child(value);
    if mono {
        val_el = val_el.font_family(ThemeTokens::mono_font_family());
    }
    div()
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(11.0))
                .text_color(theme.muted)
                .child(label),
        )
        .child(val_el)
        .into_any_element()
}
