//! 主控制台「传输协议控制中心」顶级页面（Apple HIG / macOS Pro 工作台美学）：
//! - 顶部实时主承载 Hero 卡 + 5 阶段「先建后切（Make-Before-Break）」可视化管线；
//! - NN 企业级增强引擎「链路战绩卡与一键深度链路体检」（12 档包长扫描 + ECMP 4 路健康条 + 置信界 FEC 对比）；
//! - 三大传输协议（经典原生 / NN 企业级增强 / Fake-TCP TLS 1.3）立体主选卡片，点击即刻平滑切换；
//! - 下半区双栏工作台：左侧当前协议专属参数（Fake-TCP 地址/SNI/PSK/指纹/单层 FEC/环境体检与 RST 规则、
//!   NN 四档预设与 12 项热开关卡片网格），右侧实时协议互斥/协同仲裁面板与平滑切流审计轨迹。

#[path = "transport_center_cards.rs"]
mod cards;
#[path = "transport_scorecard.rs"]
pub(crate) mod scorecard;

use gpui_kit::{
    AnyElement, Context, FontWeight, SharedString,
    assets::IconName,
    component::{
        Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        input::Input,
        switch::Switch,
    },
    div,
    prelude::*,
    px,
};
use nndesk_domain::{FakeTcpFecOwner, LinkAlgorithmMode, TlsFingerprintPreset, UuEnginePreset};

use crate::{
    console::{
        ConsoleNav, MainConsoleView, NoticeKind, settings_tabs::choice_button,
        settings_view::SettingsTab,
    },
    theme::ThemeTokens,
};

/// 渲染主控制台「传输协议控制中心」全屏工作区。
pub fn render(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let uu = &view.settings_draft.uu_engine;
    let active_mode = uu.effective_link_mode();
    let faketcp_active = uu.is_faketcp_active();
    let report = uu.conflict_report();
    let handoff = view.bridge.carrier_handoff_snapshot();
    let active_sessions = view.bridge.active_total_session_count();

    let header = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .pb(px(14.0))
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(32.0))
                        .h(px(32.0))
                        .rounded(px(9.0))
                        .bg(theme.accent_soft)
                        .text_color(theme.accent)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Icon::new(IconName::Network).size(px(17.0))),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(theme.text_heading)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("传输协议控制中心"),
                        )
                        .child(
                            div()
                                .text_size(theme.text_xs)
                                .text_color(theme.muted)
                                .child("自由切换主承载协议 · Make-Before-Break 先建后切 · 零断流平滑切线"),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    Button::new("tc-probe-best-relay")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::RefreshCw).size(px(13.0)))
                        .label("探测最优中继")
                        .on_click(cx.listener(|view, _, _, cx| {
                            match view.bridge.probe_uu_best_relay() {
                                Ok(msg) => view.show_notice(NoticeKind::Success, msg, cx),
                                Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                            }
                        })),
                )
                .child(
                    Button::new("tc-open-network-settings")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::SlidersHorizontal).size(px(13.0)))
                        .label("网络高级设置")
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.settings_tab = SettingsTab::Network;
                            view.select_nav(ConsoleNav::Settings, cx);
                        })),
                ),
        );

    let left_config_column = render_config_column(view, active_mode, faketcp_active, theme, cx);
    let right_arbiter_column = cards::render_arbiter_and_audit_column(&handoff, &report, theme);

    div()
        .id("transport-control-center-page")
        .flex_1()
        .min_w_0()
        .min_h_0()
        .h_full()
        .overflow_y_scroll()
        .bg(theme.background)
        .p(px(20.0))
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(header)
        .child(cards::render_live_hero_card(
            view,
            &handoff,
            &report,
            active_sessions,
            theme,
        ))
        .child(scorecard::render_scorecard_panel(view, theme, cx))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(theme.text_sm)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("1. 选择主传输协议（点击即刻平滑切换，无需断开重连）"),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.muted)
                                .child("自动同步至所有活跃会话窗口"),
                        ),
                )
                .child(cards::render_protocol_cards_row(view, theme, cx))
                .child(
                    div()
                        .px(px(2.0))
                        .pt(px(2.0))
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .line_height(px(17.0))
                        .child(
                            "怎么选：局域网/稳定宽带优先「经典原生」（最省资源、延迟最低）；跨公网丢包、晚高峰限速选「Full 企业级协议」（FF 数据面包长黑洞绕行 + ECMP 4 路择优 + 置信界 FEC）；UDP 被封或企业防火墙 DPI 拦截才用「Fake-TCP」（伪装 TLS/TCP 443，需要 Npcap 与 RST 抑制）。局域网下三者体感接近是正常的。",
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_start()
                .gap(px(14.0))
                .child(left_config_column)
                .child(right_arbiter_column),
        )
        .into_any_element()
}

fn render_config_column(
    view: &MainConsoleView,
    active_mode: LinkAlgorithmMode,
    faketcp_active: bool,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let uu = &view.settings_draft.uu_engine;

    let mut card = div()
        .flex_1()
        .min_w(px(340.0))
        .p(px(16.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pb(px(10.0))
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_size(theme.text_sm)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!("2. 当前协议细粒度配置（{}）", active_mode.label())),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .child("全部支持运行期热生效"),
                ),
        );

    if active_mode == LinkAlgorithmMode::Classic {
        card = card
            .child(
                div()
                    .p(px(12.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(theme.text_sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("纯净直通模式（零 FF 数据面介入）"),
                    )
                    .child(
                        div()
                            .text_size(theme.text_xs)
                            .text_color(theme.muted)
                            .line_height(px(18.0))
                            .child(
                                "当前 100% 沿用原生 Iroh QUIC / P2P 打洞与默认码率控制。若遇到跨网丢包、运营商 UDP 限速或企业防火墙拦截，可随时点击下方或上方卡片平滑切换，远控画面不会黑屏重连。",
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Button::new("tc-classic-upgrade-uu")
                            .primary()
                            .small()
                            .icon(Icon::new(IconName::Rocket).size(px(13.0)))
                            .label("平滑升级至 Full 企业级协议")
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.switch_transport_protocol_async(
                                    LinkAlgorithmMode::UuEnhanced,
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("tc-classic-upgrade-faketcp")
                            .small()
                            .icon(Icon::new(IconName::ShieldKeyhole).size(px(13.0)))
                            .label("平滑切入 Fake-TCP 穿透")
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.switch_transport_protocol_async(
                                    LinkAlgorithmMode::FakeTcpStealth,
                                    window,
                                    cx,
                                );
                            })),
                    ),
            );
        return card.into_any_element();
    }

    if faketcp_active {
        let (raw_ready, fw_ready, env_summary, env_guidance) = view.bridge.faketcp_env_summary();
        let env_color = if raw_ready && fw_ready {
            theme.success
        } else {
            theme.warning
        };
        let server_for_rules = uu.fake_tcp.server_addr.clone();
        let fp = uu.fake_tcp.fingerprint;
        let fec_owner = uu.fake_tcp.fec_owner;

        let (carrier_raw_ready, carrier_label) = view.bridge.faketcp_live_carrier_badge();
        let carrier_color = if carrier_raw_ready {
            theme.success
        } else {
            theme.warning
        };
        let server_for_apply = server_for_rules.clone();

        let env_card = div()
            .p(px(12.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(env_color.opacity(0.4))
            .bg(env_color.opacity(if theme.is_dark() { 0.10 } else { 0.06 }))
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
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(theme.text_xs)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(env_color)
                                    .child(format!("本机 Fake-TCP 环境体检：{env_summary}")),
                            )
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(999.0))
                                    .border_1()
                                    .border_color(carrier_color.opacity(0.45))
                                    .bg(carrier_color.opacity(if theme.is_dark() { 0.18 } else { 0.12 }))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(carrier_color)
                                    .child(carrier_label),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                Button::new("tc-apply-rst-rules")
                                    .primary()
                                    .small()
                                    .label("一键应用 RST 规则")
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let live_addr = view
                                            .faketcp_server_input
                                            .read(cx)
                                            .value()
                                            .trim()
                                            .to_owned();
                                        let target = if live_addr.is_empty() {
                                            server_for_apply.clone()
                                        } else {
                                            live_addr
                                        };
                                        match view.bridge.apply_faketcp_rst_guard(&target) {
                                            Ok(msg) => view.show_notice(NoticeKind::Success, msg, cx),
                                            Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                                        }
                                    })),
                            )
                            .child(
                                Button::new("tc-remove-rst-rules")
                                    .ghost()
                                    .small()
                                    .label("移除规则")
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        match view.bridge.remove_faketcp_rst_guard() {
                                            Ok(msg) => view.show_notice(NoticeKind::Success, msg, cx),
                                            Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                                        }
                                    })),
                            )
                            .child(
                                Button::new("tc-copy-rst-rules")
                                    .small()
                                    .icon(Icon::new(IconName::Copy).size(px(12.0)))
                                    .label("复制命令")
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let rules =
                                            view.bridge.faketcp_rst_guard_rules(&server_for_rules);
                                        match view.bridge.copy_to_clipboard(&rules) {
                                            Ok(()) => view.show_notice(
                                                NoticeKind::Success,
                                                "已复制出站 TCP RST 抑制防火墙命令，请以管理员身份执行",
                                                cx,
                                            ),
                                            Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                                        }
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.muted)
                    .child(env_guidance),
            );

        let inputs_grid = div()
            .p(px(12.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme.text_xs)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("Fake-TCP 服务端与 TLS 1.3 鉴权参数"),
                    )
                    .child(
                        Button::new("tc-save-faketcp-params")
                            .primary()
                            .small()
                            .label("保存参数")
                            .on_click(cx.listener(|view, _, window, cx| {
                                let addr =
                                    view.faketcp_server_input.read(cx).value().trim().to_owned();
                                let sni = view.faketcp_sni_input.read(cx).value().trim().to_owned();
                                let psk = view.faketcp_psk_input.read(cx).value().trim().to_owned();
                                if view.commit_settings_change(
                                    |s| {
                                        s.uu_engine.fake_tcp.server_addr = addr;
                                        s.uu_engine.fake_tcp.sni = if sni.is_empty() {
                                            "www.microsoft.com".to_owned()
                                        } else {
                                            sni
                                        };
                                        s.uu_engine.fake_tcp.psk = psk;
                                    },
                                    window,
                                    cx,
                                ) {
                                    view.show_notice(
                                        NoticeKind::Success,
                                        "已保存 Fake-TCP 服务端与 TLS 1.3 伪装参数",
                                        cx,
                                    );
                                } else if let Some(err) = view.settings_save_error.clone() {
                                    view.show_notice(NoticeKind::Error, err, cx);
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(labeled_input(
                        "Fake-TCP 服务端（IP:Port，留空为本地预演）",
                        Input::new(&view.faketcp_server_input).into_any_element(),
                        theme,
                    ))
                    .child(labeled_input(
                        "TLS 1.3 伪装域名（SNI 白名单）",
                        Input::new(&view.faketcp_sni_input).into_any_element(),
                        theme,
                    )),
            )
            .child(labeled_input(
                "预共享密钥 PSK（须与服务端 --faketcp-psk 一致，抗主动探测）",
                Input::new(&view.faketcp_psk_input).into_any_element(),
                theme,
            ));

        let fp_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(theme.text_xs)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child("TLS 1.3 ClientHello 浏览器指纹"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(fp_btn(
                        "tc-fp-chrome",
                        TlsFingerprintPreset::Chrome,
                        fp == TlsFingerprintPreset::Chrome,
                        theme,
                        cx,
                    ))
                    .child(fp_btn(
                        "tc-fp-firefox",
                        TlsFingerprintPreset::Firefox,
                        fp == TlsFingerprintPreset::Firefox,
                        theme,
                        cx,
                    ))
                    .child(fp_btn(
                        "tc-fp-safari",
                        TlsFingerprintPreset::Safari,
                        fp == TlsFingerprintPreset::Safari,
                        theme,
                        cx,
                    )),
            );

        let fec_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(theme.text_xs)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child("单层 FEC 归属（杜绝双层叠加）"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(fec_btn(
                        "tc-fec-uu",
                        FakeTcpFecOwner::UuAdaptiveFec,
                        fec_owner == FakeTcpFecOwner::UuAdaptiveFec,
                        theme,
                        cx,
                    ))
                    .child(fec_btn(
                        "tc-fec-carrier",
                        FakeTcpFecOwner::CarrierFec,
                        fec_owner == FakeTcpFecOwner::CarrierFec,
                        theme,
                        cx,
                    ))
                    .child(fec_btn(
                        "tc-fec-off",
                        FakeTcpFecOwner::Disabled,
                        fec_owner == FakeTcpFecOwner::Disabled,
                        theme,
                        cx,
                    )),
            );

        card = card
            .child(env_card)
            .child(inputs_grid)
            .child(fp_row)
            .child(fec_row);
    }

    // NN 场景预设 + 2 列紧凑算法热开关卡片网格（共 12 项，Fake-TCP 互斥项自动锁定）
    let preset_row = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .pt(px(4.0))
        .child(
            div()
                .text_size(theme.text_xs)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child("一键场景预设"),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(preset_btn(
                    "tc-pre-balanced",
                    UuEnginePreset::Balanced,
                    uu.preset == UuEnginePreset::Balanced,
                    theme,
                    cx,
                ))
                .child(preset_btn(
                    "tc-pre-weaknet",
                    UuEnginePreset::WeakNetQos,
                    uu.preset == UuEnginePreset::WeakNetQos,
                    theme,
                    cx,
                ))
                .child(preset_btn(
                    "tc-pre-game",
                    UuEnginePreset::ExtremeGame,
                    uu.preset == UuEnginePreset::ExtremeGame,
                    theme,
                    cx,
                )),
        );

    let fec_locked = faketcp_active && uu.fake_tcp.fec_owner != FakeTcpFecOwner::UuAdaptiveFec;
    let switches_grid = div()
        .flex()
        .flex_wrap()
        .gap(px(8.0))
        .child(compact_algo_tile(
            "tc-sw-u1",
            "[F1] ALR 快探测",
            "静帧冻结 + 2× 快爬坡",
            uu.alr_fast_probe,
            false,
            theme,
            cx,
            |s, v| s.uu_engine.alr_fast_probe = v,
        ))
        .child(compact_algo_tile(
            "tc-sw-u2",
            "[F2] 相对判据防抖",
            "5 分同档容差防瞎切",
            uu.relative_path_switch,
            false,
            theme,
            cx,
            |s, v| s.uu_engine.relative_path_switch = v,
        ))
        .child(compact_algo_tile(
            "tc-sw-u3",
            "[F3] 多端口 UDP 探测",
            if faketcp_active {
                "Fake-TCP 互斥已锁定"
            } else {
                "恒速探测一次钉死"
            },
            uu.effective_qos_port_scanner(),
            faketcp_active,
            theme,
            cx,
            |s, v| s.uu_engine.qos_port_scanner = v,
        ))
        .child(compact_algo_tile(
            "tc-sw-u4",
            "[F4] 多源端口轮转",
            if faketcp_active {
                "Fake-TCP 互斥已锁定"
            } else {
                "绕过五元组限速"
            },
            uu.effective_qos_multi_src_port(),
            faketcp_active,
            theme,
            cx,
            |s, v| s.uu_engine.qos_multi_src_port = v,
        ))
        .child(compact_algo_tile(
            "tc-sw-u5",
            "[F5] 运营商限速感知",
            "区分拥塞与锁速整形",
            uu.qos_shaping_detector,
            false,
            theme,
            cx,
            |s, v| s.uu_engine.qos_shaping_detector = v,
        ))
        .child(compact_algo_tile(
            "tc-sw-u6",
            "[F6] 首包随机填充",
            if faketcp_active {
                "Fake-TCP 互斥已锁定"
            } else {
                "打散首包长度抗 DPI"
            },
            uu.effective_qos_first_packet_obfs(),
            faketcp_active,
            theme,
            cx,
            |s, v| s.uu_engine.qos_first_packet_obfs = v,
        ))
        .child(compact_algo_tile(
            "tc-sw-u7",
            "[F7] 多中继 1000 分路由",
            "综合延迟与 29.3% 分摊",
            uu.multi_relay_score_router,
            false,
            theme,
            cx,
            |s, v| s.uu_engine.multi_relay_score_router = v,
        ))
        .child(compact_algo_tile(
            "tc-sw-u8",
            "[F8] 95% 置信界 RS-FEC",
            if fec_locked {
                "单层 FEC 仲裁锁定"
            } else {
                "局域网旁路 / 公网平滑抗丢包"
            },
            uu.effective_adaptive_rs_fec(),
            fec_locked,
            theme,
            cx,
            |s, v| s.uu_engine.adaptive_rs_fec = v,
        ))
        .child(compact_algo_tile(
            "tc-sw-u9",
            "[F9] 媒体稳态护栏",
            "在途 1 帧 + GPU 兼容规则",
            uu.media_enterprise_guard,
            false,
            theme,
            cx,
            |s, v| s.uu_engine.media_enterprise_guard = v,
        ))
        .child(compact_algo_tile(
            "tc-sw-u10",
            "[F10] 输入与音频增强",
            "手势 + Emoji + 光标缓存",
            uu.input_audio_polish,
            false,
            theme,
            cx,
            |s, v| s.uu_engine.input_audio_polish = v,
        ))
        .child(compact_algo_tile(
            "tc-sw-n11",
            "[F11] 包长黑洞绕行 + PMTU",
            "扫描拦截区间并密文内 Pad-Up 绕过",
            uu.effective_drop_window_avoidance(),
            false,
            theme,
            cx,
            |s, v| s.uu_engine.drop_window_avoidance = v,
        ))
        .child(compact_algo_tile(
            "tc-sw-n12",
            "[F12] ECMP 4 路并行择优",
            if faketcp_active {
                "Fake-TCP 互斥已锁定"
            } else {
                "多源端口并发 · 自动躲开高丢包路由"
            },
            uu.effective_ecmp_multipath_select(),
            faketcp_active,
            theme,
            cx,
            |s, v| s.uu_engine.ecmp_multipath_select = v,
        ));

    card.child(preset_row)
        .child(switches_grid)
        .into_any_element()
}

fn labeled_input(label: &'static str, input: AnyElement, theme: ThemeTokens) -> AnyElement {
    div()
        .flex_1()
        .min_w(px(200.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(11.0))
                .text_color(theme.muted)
                .child(label),
        )
        .child(input)
        .into_any_element()
}

fn fp_btn(
    id: &'static str,
    fp: TlsFingerprintPreset,
    active: bool,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    choice_button(
        id,
        fp.label(),
        active,
        theme,
        cx.listener(move |view, _, window, cx| {
            view.commit_settings_change(|s| s.uu_engine.fake_tcp.fingerprint = fp, window, cx);
        }),
    )
}

fn fec_btn(
    id: &'static str,
    owner: FakeTcpFecOwner,
    active: bool,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    choice_button(
        id,
        owner.label(),
        active,
        theme,
        cx.listener(move |view, _, window, cx| {
            view.commit_settings_change(|s| s.uu_engine.fake_tcp.fec_owner = owner, window, cx);
        }),
    )
}

fn preset_btn(
    id: &'static str,
    preset: UuEnginePreset,
    active: bool,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    choice_button(
        id,
        preset.label(),
        active,
        theme,
        cx.listener(move |view, _, window, cx| {
            view.commit_settings_change(
                |s| {
                    let was_faketcp = s.uu_engine.link_mode == LinkAlgorithmMode::FakeTcpStealth;
                    s.uu_engine.apply_preset(preset);
                    if was_faketcp && preset != UuEnginePreset::Off {
                        s.uu_engine.link_mode = LinkAlgorithmMode::FakeTcpStealth;
                        s.uu_engine.ensure_faketcp_defaults();
                    }
                },
                window,
                cx,
            );
        }),
    )
}

#[allow(clippy::too_many_arguments)]
fn compact_algo_tile(
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    checked: bool,
    locked: bool,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
    setter: impl Fn(&mut nndesk_application::ports::storage::AppSettings, bool) + Copy + 'static,
) -> AnyElement {
    div()
        .flex_1()
        .min_w(px(210.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if locked {
            theme.border
        } else if checked {
            theme.accent.opacity(0.35)
        } else {
            theme.border
        })
        .bg(theme.background)
        .when(locked, |el| el.opacity(0.60))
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
                        .gap(px(4.0))
                        .text_size(theme.text_xs)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .when(locked, |row| {
                            row.child(
                                Icon::new(IconName::Lock)
                                    .size(px(11.0))
                                    .text_color(theme.warning),
                            )
                        })
                        .child(SharedString::from(title)),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(if locked { theme.warning } else { theme.muted })
                        .truncate()
                        .child(subtitle),
                ),
        )
        .child(
            Switch::new(id)
                .checked(checked)
                .disabled(locked)
                .on_click(cx.listener(move |view, next_val, window, cx| {
                    let v = *next_val;
                    view.commit_settings_change(
                        |s| {
                            setter(s, v);
                            s.uu_engine.preset = UuEnginePreset::Custom;
                        },
                        window,
                        cx,
                    );
                })),
        )
        .into_any_element()
}
