//! NN 企业级增强引擎「链路战绩卡（Link Scorecard）与一键深度链路体检」可视化面板。
//!
//! 展示维度（全部基于真实 OS Socket / 运行态遥测数据，绝不造假）：
//! - 顶部一键「深度链路体检」按钮与综合体验评分徽章（`0..=100 · S/A/B/C/D`）；
//! - 4 格前后对比战绩条：原始丢包 vs NN 护航后残余丢包、包长黑洞护盾与 PMTU、ECMP 避坑路数、延迟/抖动；
//! - `[N11]` 12 档 UDP 包长黑洞扫描色块条（`128B` → `1420B`，绿畅通 / 红黑洞拦截 / 灰超 PMTU）；
//! - `[N12]` ECMP 4 路源端口并行健康进度条（展示各本地端口真实 RTT、丢包率与角色徽章）；
//! - 一键套用体检推荐策略横幅（支持零断流平滑切换）。
//!
//! @author kongweiguang

use gpui_kit::{
    AnyElement, Context, FontWeight, Hsla, SharedString,
    assets::IconName,
    component::{
        Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    div,
    prelude::*,
    px,
};
use nndesk_domain::{
    DeepLinkCheckupReport, EcmpPathRole, EcmpPathStatus, LinkScoreGrade, PacketSizeBucketProbe,
    PacketSizeProbeStatus,
};

use crate::{
    console::{MainConsoleView, NoticeKind},
    theme::ThemeTokens,
};

/// 异步触发「NN 企业级增强引擎 · 一键深度链路体检」，绝不阻塞 GUI 主线程。
pub(crate) fn trigger_deep_link_checkup(
    view: &mut MainConsoleView,
    cx: &mut Context<MainConsoleView>,
) {
    if view.fork.link_checkup_busy {
        return;
    }
    let Some(fork_bridge) = view.bridge.fork_bridge() else {
        view.show_notice(
            NoticeKind::Error,
            "当前运行环境未挂载 FF 数据面深度链路体检桥接",
            cx,
        );
        return;
    };
    view.fork.link_checkup_busy = true;
    cx.notify();

    cx.spawn(async move |this, cx| {
        let res = cx
            .background_executor()
            .spawn(async move { fork_bridge.run_deep_link_checkup() })
            .await;
        let _ = this.update(cx, |view, cx| {
            view.fork.link_checkup_busy = false;
            match res {
                Ok(report) => {
                    let msg = format!(
                        "深度链路体检完成（{}ms）：综合评分 {} 分（{}）",
                        report.elapsed_ms,
                        report.scorecard.score,
                        report.scorecard.grade.label()
                    );
                    view.fork.latest_link_checkup = Some(report);
                    view.show_notice(NoticeKind::Success, msg, cx);
                }
                Err(err) => {
                    view.show_notice(NoticeKind::Error, format!("深度链路体检失败：{err}"), cx);
                }
            }
            cx.notify();
        });
    })
    .detach();
}

/// 渲染嵌入传输协议控制中心的「NN 企业级增强引擎 · 链路战绩卡与深度体检」面板。
pub(super) fn render_scorecard_panel(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let busy = view.fork.link_checkup_busy;
    let report = view.fork.latest_link_checkup.as_ref();

    let mut card = div()
        .w_full()
        .min_w_0()
        .p(px(16.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(theme.border_strong)
        .bg(theme.surface)
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_wrap()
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
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(theme.text_sm)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child("Full 企业级协议 · FF 数据面战绩卡与深度体检"),
                                )
                                .child(
                                    div()
                                        .px(px(7.0))
                                        .py(px(1.5))
                                        .rounded_full()
                                        .bg(theme.accent_soft)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.accent)
                                        .child("12 档包长扫描 · ECMP 4 路并行 · 置信界 FEC"),
                                ),
                        )
                        .child(
                            div()
                                .text_size(theme.text_xs)
                                .text_color(theme.muted)
                                .child(match report {
                                    Some(r) => format!(
                                        "{} · 体检时间 {} · 耗时 {}ms",
                                        r.target_label, r.checked_at_label, r.elapsed_ms
                                    ),
                                    None => "点击右侧按钮 1~2 秒完成实测：直观看到原始丢包 vs FF 数据面护航后对比、包长黑洞区间与 ECMP 4 路健康度"
                                        .to_owned(),
                                }),
                        ),
                )
                .child(
                    Button::new("tc-run-deep-checkup-btn")
                        .primary()
                        .small()
                        .disabled(busy)
                        .icon(Icon::new(IconName::Activity).size(px(13.0)))
                        .label(if busy {
                            "正在扫描 12 档包长 & 4 路 ECMP…"
                        } else if report.is_some() {
                            "重新深度体检"
                        } else {
                            "一键深度链路体检"
                        })
                        .on_click(cx.listener(|view, _, _, cx| {
                            trigger_deep_link_checkup(view, cx);
                        })),
                ),
        );

    if let Some(report) = report {
        card = card.child(render_report_body(report, theme, cx));
    } else {
        card = card.child(render_empty_preview(theme));
    }

    card.into_any_element()
}

fn render_empty_preview(theme: ThemeTokens) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .gap(px(10.0))
        .child(preview_pillar_box(
            "[F11] UDP 包长黑洞护盾",
            "自动扫描 128B–1420B 12 档包长，精准识别运营商静默拦截区间与真实 PMTU，密文内自动 Pad-Up 绕行。",
            theme.accent,
            theme,
        ))
        .child(preview_pillar_box(
            "[F12] ECMP 4 路并行择优",
            "同时探测 4 个独立本地源端口路由，直观对比各路径丢包与 RTT，自动避开高丢包坏路由。",
            theme.success,
            theme,
        ))
        .child(preview_pillar_box(
            "[F8+] 95% 置信界 RS-FEC",
            "按统计置信上界与目标残余丢包（0.1%）平滑算冗余，无 40ms 重排拖慢，直观展示前后丢包反差。",
            theme.warning,
            theme,
        ))
        .into_any_element()
}

fn preview_pillar_box(
    title: &'static str,
    desc: &'static str,
    accent: Hsla,
    theme: ThemeTokens,
) -> AnyElement {
    div()
        .flex_1()
        .min_w(px(200.0))
        .p(px(11.0))
        .rounded(px(9.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_size(theme.text_xs)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(accent)
                .child(title),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(theme.muted)
                .line_height(px(16.0))
                .child(desc),
        )
        .into_any_element()
}

fn render_report_body(
    report: &DeepLinkCheckupReport,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let sc = &report.scorecard;
    let grade_color = match sc.grade {
        LinkScoreGrade::S | LinkScoreGrade::A => theme.success,
        LinkScoreGrade::B => theme.accent,
        LinkScoreGrade::C => theme.warning,
        LinkScoreGrade::D => theme.danger,
    };
    let raw_pct = f32::from(sc.raw_loss_pct_x10) / 10.0;
    let res_pct = f32::from(sc.residual_loss_pct_x10) / 10.0;
    let single_pct = f32::from(report.single_path_loss_pct_x10) / 10.0;
    let best_pct = f32::from(report.ecmp_best_loss_pct_x10) / 10.0;

    let drop_window_value = if let Some((lo, hi)) = sc.drop_window.detected_window {
        format!("已绕开 [{lo}–{hi}B]")
    } else {
        "全 12 档包长畅通".to_owned()
    };
    let drop_window_color = if sc.drop_window.detected_window.is_some() {
        theme.warning
    } else {
        theme.success
    };

    // 1. 顶部 4 格前后对比战绩条
    let metrics_strip = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .gap(px(8.0))
        .child(score_stat_tile(
            "综合体验评分",
            format!("{} / 100", sc.score),
            sc.grade.label().to_owned(),
            grade_color,
            theme,
        ))
        .child(score_stat_tile(
            "丢包对比（原始 → FF 数据面护航后）",
            format!("{raw_pct:.1}% → {res_pct:.1}%"),
            format!("单口 {single_pct:.1}% → ECMP 择优 {best_pct:.1}%"),
            if res_pct <= 0.5 {
                theme.success
            } else {
                theme.warning
            },
            theme,
        ))
        .child(score_stat_tile(
            "[F11] 包长黑洞护盾 & PMTU",
            drop_window_value,
            format!("有效无分片 PMTU {}B", sc.drop_window.effective_pmtu_bytes),
            drop_window_color,
            theme,
        ))
        .child(score_stat_tile(
            "实测延迟 / 抖动",
            format!("{} ms / {} ms", sc.rtt_ms, sc.jitter_ms),
            format!(
                "ECMP {} 路并发 · 避开 {} 条劣化路",
                sc.ecmp_paths.len(),
                sc.avoided_bad_paths
            ),
            theme.accent,
            theme,
        ));

    // 2. [N11] 12 档 UDP 包长黑洞可视化扫描条
    let mut buckets_row = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .gap(px(5.0));
    for bucket in &sc.drop_window.buckets {
        buckets_row = buckets_row.child(render_packet_bucket_chip(bucket, theme));
    }
    let drop_window_section = div()
        .w_full()
        .min_w_0()
        .p(px(11.0))
        .rounded(px(9.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(theme.text_xs)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("[F11] 12 档 UDP 包长黑洞与 PMTU 实测扫描条"),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.muted)
                        .child("绿=畅通 · 红=命中黑洞(自动Pad-Up绕行) · 灰=超PMTU"),
                ),
        )
        .child(buckets_row);

    // 3. [N12] ECMP 4 路并行源端口健康条
    let mut ecmp_rows = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(6.0));
    for path in &sc.ecmp_paths {
        ecmp_rows = ecmp_rows.child(render_ecmp_path_bar(path, theme));
    }
    let ecmp_section = div()
        .w_full()
        .min_w_0()
        .p(px(11.0))
        .rounded(px(9.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(theme.text_xs)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("[F12] ECMP 多源端口并行探测实况（自动避开高丢包路由）"),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.muted)
                        .child(if report.is_live_remote_probe {
                            "公网真实多源口实测"
                        } else {
                            "本机多源口基准实测（配置服务器后可测公网路由）"
                        }),
                ),
        )
        .child(ecmp_rows);

    // 4. 底部推荐策略条 + 一键套用按钮
    let rec_mode = report.recommended_mode;
    let rec_preset = report.recommended_preset;
    let recommendation_bar = div()
        .w_full()
        .min_w_0()
        .p(px(10.0))
        .rounded(px(9.0))
        .border_1()
        .border_color(theme.accent.opacity(0.35))
        .bg(theme.accent_soft)
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex_1()
                .min_w(px(220.0))
                .text_size(theme.text_xs)
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(SharedString::from(format!(
                    "体检建议：{}",
                    report.recommendation_summary
                ))),
        )
        .child(
            Button::new("tc-apply-checkup-recommendation")
                .primary()
                .small()
                .label(format!("一键套用「{}」", rec_preset.label()))
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.commit_settings_change(
                        |s| {
                            s.uu_engine.apply_preset(rec_preset);
                            s.uu_engine.link_mode = rec_mode;
                            if rec_mode == nndesk_domain::LinkAlgorithmMode::FakeTcpStealth {
                                s.uu_engine.ensure_faketcp_defaults();
                            }
                        },
                        window,
                        cx,
                    );
                    view.switch_transport_protocol_async(rec_mode, window, cx);
                })),
        );

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(metrics_strip)
        .child(drop_window_section)
        .child(ecmp_section)
        .child(recommendation_bar)
        .into_any_element()
}

fn score_stat_tile(
    label: &'static str,
    value: String,
    sub: String,
    accent: Hsla,
    theme: ThemeTokens,
) -> AnyElement {
    div()
        .flex_1()
        .min_w(px(165.0))
        .p(px(10.0))
        .rounded(px(9.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .flex()
        .flex_col()
        .gap(px(3.0))
        .child(
            div()
                .text_size(px(10.5))
                .text_color(theme.muted)
                .child(label),
        )
        .child(
            div()
                .font_family(ThemeTokens::mono_font_family())
                .text_size(theme.text_sm)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(accent)
                .child(value),
        )
        .child(
            div()
                .text_size(px(10.5))
                .text_color(theme.subtle)
                .truncate()
                .child(sub),
        )
        .into_any_element()
}

fn render_packet_bucket_chip(bucket: &PacketSizeBucketProbe, theme: ThemeTokens) -> AnyElement {
    let (bg, border, fg, sub) = match bucket.status {
        PacketSizeProbeStatus::Passed => (
            theme.success.opacity(if theme.is_dark() { 0.16 } else { 0.10 }),
            theme.success.opacity(0.45),
            theme.success,
            bucket
                .rtt_ms
                .map(|ms| format!("{ms}ms"))
                .unwrap_or_else(|| "通".to_owned()),
        ),
        PacketSizeProbeStatus::Dropped => (
            theme.danger.opacity(if theme.is_dark() { 0.18 } else { 0.12 }),
            theme.danger.opacity(0.60),
            theme.danger,
            "拦截".to_owned(),
        ),
        PacketSizeProbeStatus::OverMtu => (
            theme.surface_subtle,
            theme.border,
            theme.muted,
            "超MTU".to_owned(),
        ),
    };

    div()
        .min_w(px(58.0))
        .px(px(6.0))
        .py(px(5.0))
        .rounded(px(7.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .flex()
        .flex_col()
        .items_center()
        .gap(px(1.5))
        .child(
            div()
                .font_family(ThemeTokens::mono_font_family())
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(format!("{}B", bucket.size_bytes)),
        )
        .child(
            div()
                .text_size(px(9.5))
                .text_color(fg)
                .child(sub),
        )
        .into_any_element()
}

fn render_ecmp_path_bar(path: &EcmpPathStatus, theme: ThemeTokens) -> AnyElement {
    let health = path.health_percent();
    let loss_pct = f32::from(path.loss_pct_x10) / 10.0;
    let role_color = match path.role {
        EcmpPathRole::Primary => theme.success,
        EcmpPathRole::Active => theme.accent,
        EcmpPathRole::Standby => theme.muted,
        EcmpPathRole::Avoided => theme.danger,
    };
    let bar_fill_px = (f32::from(health) * 1.4).clamp(6.0, 140.0);

    div()
        .w_full()
        .min_w_0()
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(7.0))
        .border_1()
        .border_color(if path.role == EcmpPathRole::Primary {
            theme.success.opacity(0.45)
        } else {
            theme.border
        })
        .bg(theme.surface)
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .font_family(ThemeTokens::mono_font_family())
                        .text_size(theme.text_xs)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(format!("路径 #{} (:{})", path.slot_id, path.local_port)),
                )
                .child(
                    div()
                        .px(px(6.0))
                        .py(px(1.5))
                        .rounded_full()
                        .bg(role_color.opacity(if theme.is_dark() { 0.18 } else { 0.12 }))
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(role_color)
                        .child(path.role.label()),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(140.0))
                        .h(px(6.0))
                        .rounded_full()
                        .bg(theme.border)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(px(bar_fill_px))
                                .rounded_full()
                                .bg(role_color),
                        ),
                )
                .child(
                    div()
                        .min_w(px(116.0))
                        .font_family(ThemeTokens::mono_font_family())
                        .text_size(px(10.5))
                        .text_color(theme.muted)
                        .child(format!("丢包 {loss_pct:.1}% · {}ms", path.rtt_ms)),
                ),
        )
        .into_any_element()
}
