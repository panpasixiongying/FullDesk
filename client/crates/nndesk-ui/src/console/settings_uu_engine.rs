//! 设置页「NN 企业级网络与媒体增强引擎 & Fake-TCP 穿透」开关面板模块：
//! 提供三模式链路切换（经典原生 / NN 企业级增强 / Fake-TCP TLS 1.3 穿透）、
//! 协议互斥与协同仲裁面板、环境体检与一键复制防火墙 RST 抑制规则，以及 12 项算法热开关。

use gpui_kit::{
    AnyElement, Context, FontWeight, SharedString,
    component::{Disableable as _, switch::Switch},
    div,
    prelude::*,
    px,
};
use nndesk_domain::{FakeTcpFecOwner, LinkAlgorithmMode, TlsFingerprintPreset, UuEnginePreset};

use crate::{
    console::{
        MainConsoleView, NoticeKind,
        settings_tabs::{choice_button, setting_row},
    },
    theme::{ThemeTokens, ui_surface::panel_card},
};

/// 渲染「链路算法与企业级增强引擎」可开关设置卡片（嵌入设置 → 网络分页）。
pub(crate) fn render_uu_engine_card(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let uu = &view.settings_draft.uu_engine;
    let enabled = uu.enabled;
    let link_mode = uu.effective_link_mode();
    let faketcp_active = uu.is_faketcp_active();
    let active_count = uu.active_algorithm_count();
    let conflict_report = uu.conflict_report();
    let subtitle = if faketcp_active {
        format!(
            "当前链路：{} · SNI {} · MTU {}B · 已自动避让 {} 项互斥协议",
            link_mode.label(),
            if uu.fake_tcp.sni.trim().is_empty() {
                "www.microsoft.com"
            } else {
                uu.fake_tcp.sni.as_str()
            },
            uu.effective_mtu_bytes(),
            conflict_report.suppressed.len()
        )
    } else if uu.is_uu_link_active() {
        format!(
            "当前链路：{} · 预设：{} · 已启用 {}/12 项实战算法（随时可切回经典原生）",
            link_mode.label(),
            uu.preset.label(),
            active_count
        )
    } else {
        "当前链路：经典原生（QUIC）· 100% 保持原生 Iroh/QUIC/ABR 行为，零 FF 数据面介入"
            .to_owned()
    };

    let badge_text = if faketcp_active {
        format!("Fake-TCP · MTU {}B", uu.effective_mtu_bytes())
    } else if uu.is_uu_link_active() {
        format!("{} · {}/12 项已启用", uu.preset.label(), active_count)
    } else {
        "经典原生 · 零介入".to_owned()
    };
    let badge_active = faketcp_active || uu.is_uu_link_active();

    let header_block = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .pb(px(10.0))
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .min_w_0()
                        .text_size(theme.text_sm)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("链路算法选择与 Full 企业级协议（FF 数据面 / Fake-TCP 协议开关）"),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded_full()
                        .border_1()
                        .border_color(if badge_active {
                            theme.accent
                        } else {
                            theme.border
                        })
                        .bg(if badge_active {
                            theme.accent_soft
                        } else {
                            theme.background
                        })
                        .text_size(theme.text_xs)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if badge_active {
                            theme.accent
                        } else {
                            theme.muted
                        })
                        .child(badge_text),
                ),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .text_size(theme.text_xs)
                .text_color(theme.subtle)
                .child(SharedString::from(subtitle)),
        );

    let link_mode_block = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(choice_button(
                    "uu-link-mode-classic",
                    LinkAlgorithmMode::Classic.label(),
                    link_mode == LinkAlgorithmMode::Classic,
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.commit_settings_change(
                            |s| {
                                s.uu_engine.link_mode = LinkAlgorithmMode::Classic;
                            },
                            window,
                            cx,
                        );
                    }),
                ))
                .child(choice_button(
                    "uu-link-mode-enhanced",
                    LinkAlgorithmMode::UuEnhanced.label(),
                    link_mode == LinkAlgorithmMode::UuEnhanced,
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.commit_settings_change(
                            |s| {
                                s.uu_engine.enabled = true;
                                s.uu_engine.link_mode = LinkAlgorithmMode::UuEnhanced;
                                if s.uu_engine.preset == UuEnginePreset::Off {
                                    s.uu_engine.apply_preset(UuEnginePreset::Balanced);
                                }
                            },
                            window,
                            cx,
                        );
                    }),
                ))
                .child(choice_button(
                    "uu-link-mode-faketcp",
                    LinkAlgorithmMode::FakeTcpStealth.label(),
                    link_mode == LinkAlgorithmMode::FakeTcpStealth,
                    theme,
                    cx.listener(|view, _, window, cx| {
                        view.commit_settings_change(
                            |s| {
                                if s.uu_engine.preset == UuEnginePreset::Off {
                                    s.uu_engine.apply_preset(UuEnginePreset::Balanced);
                                }
                                s.uu_engine.enabled = true;
                                s.uu_engine.link_mode = LinkAlgorithmMode::FakeTcpStealth;
                                s.uu_engine.ensure_faketcp_defaults();
                            },
                            window,
                            cx,
                        );
                    }),
                )),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(choice_button(
                    "uu-open-transport-center-btn",
                    "打开传输控制中心",
                    false,
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.select_nav(crate::console::ConsoleNav::TransportCenter, cx);
                    }),
                ))
                .child(choice_button(
                    "uu-deep-link-checkup-btn",
                    "一键深度链路体检",
                    false,
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.select_nav(crate::console::ConsoleNav::TransportCenter, cx);
                        crate::console::transport_center::scorecard::trigger_deep_link_checkup(
                            view, cx,
                        );
                    }),
                ))
                .child(choice_button(
                    "uu-probe-best-relay-btn",
                    "一键探测最优中继",
                    false,
                    theme,
                    cx.listener(|view, _, _, cx| match view.bridge.probe_uu_best_relay() {
                        Ok(msg) => view.show_notice(NoticeKind::Success, msg, cx),
                        Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                    }),
                )),
        );

    let preset_row = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(preset_btn(
            "uu-preset-off",
            UuEnginePreset::Off,
            uu.preset == UuEnginePreset::Off || !enabled,
            theme,
            cx,
        ))
        .child(preset_btn(
            "uu-preset-balanced",
            UuEnginePreset::Balanced,
            enabled && uu.preset == UuEnginePreset::Balanced,
            theme,
            cx,
        ))
        .child(preset_btn(
            "uu-preset-weaknet",
            UuEnginePreset::WeakNetQos,
            enabled && uu.preset == UuEnginePreset::WeakNetQos,
            theme,
            cx,
        ))
        .child(preset_btn(
            "uu-preset-game",
            UuEnginePreset::ExtremeGame,
            enabled && uu.preset == UuEnginePreset::ExtremeGame,
            theme,
            cx,
        ));

    let mut card = panel_card(theme)
        .child(header_block)
        .child(stacked_setting_row(
            "链路传输协议模式",
            "自由切换「经典原生」「Full 企业级协议（FF 数据面）」或「Fake-TCP 穿透（TLS 1.3）」；互斥协议由内核自动仲裁",
            true,
            theme,
            link_mode_block.into_any_element(),
        ))
        .child(setting_row(
            "启用 Full 企业级协议（FF 数据面）总开关",
            "关闭后零开销直通原生管线；开启后支持按需逐项微调并实时在会话 HUD 展示触发状态",
            true,
            theme,
            Switch::new("uu-engine-master-switch")
                .checked(enabled)
                .on_click(cx.listener(|view, checked, window, cx| {
                    let next_on = *checked;
                    view.commit_settings_change(
                        |s| {
                            if next_on && s.uu_engine.preset == UuEnginePreset::Off {
                                s.uu_engine.apply_preset(UuEnginePreset::Balanced);
                            } else {
                                s.uu_engine.enabled = next_on;
                            }
                        },
                        window,
                        cx,
                    );
                }))
                .into_any_element(),
        ))
        .child(stacked_setting_row(
            "一键场景预设",
            "按网络与使用场景快速切换算法组合，手动修改子开关会自动转为自定义",
            uu.is_uu_link_active(),
            theme,
            preset_row.into_any_element(),
        ));

    if faketcp_active {
        let (raw_ready, fw_ready, env_summary, env_guidance) = view.bridge.faketcp_env_summary();
        let server_addr_for_rules = uu.fake_tcp.server_addr.clone();
        let fp = uu.fake_tcp.fingerprint;
        let fec_owner = uu.fake_tcp.fec_owner;

        let env_badge_color = if raw_ready && fw_ready {
            theme.success
        } else {
            theme.warning
        };

        let env_box = div()
            .mt(px(4.0))
            .p(px(10.0))
            .rounded(theme.radius_ctrl)
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface_subtle)
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(theme.text_xs)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(env_badge_color)
                            .child(format!("Fake-TCP 本机环境体检：{env_summary}")),
                    )
                    .child(choice_button(
                        "faketcp-copy-rst-rules-btn",
                        "复制防火墙 RST 抑制规则",
                        false,
                        theme,
                        cx.listener(move |view, _, _, cx| {
                            let rules = view.bridge.faketcp_rst_guard_rules(&server_addr_for_rules);
                            match view.bridge.copy_to_clipboard(&rules) {
                                Ok(()) => view.show_notice(
                                    NoticeKind::Success,
                                    "已复制出站 TCP RST 抑制防火墙命令，请以管理员身份执行"
                                        .to_owned(),
                                    cx,
                                ),
                                Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                            }
                        }),
                    )),
            )
            .child(
                div()
                    .text_size(theme.text_xs)
                    .text_color(theme.muted)
                    .child(env_guidance),
            );

        let fp_row = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(fingerprint_btn(
                "faketcp-fp-chrome",
                TlsFingerprintPreset::Chrome,
                fp == TlsFingerprintPreset::Chrome,
                theme,
                cx,
            ))
            .child(fingerprint_btn(
                "faketcp-fp-firefox",
                TlsFingerprintPreset::Firefox,
                fp == TlsFingerprintPreset::Firefox,
                theme,
                cx,
            ))
            .child(fingerprint_btn(
                "faketcp-fp-safari",
                TlsFingerprintPreset::Safari,
                fp == TlsFingerprintPreset::Safari,
                theme,
                cx,
            ));

        let fec_owner_row = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(fec_owner_btn(
                "faketcp-fec-uu",
                FakeTcpFecOwner::UuAdaptiveFec,
                fec_owner == FakeTcpFecOwner::UuAdaptiveFec,
                theme,
                cx,
            ))
            .child(fec_owner_btn(
                "faketcp-fec-carrier",
                FakeTcpFecOwner::CarrierFec,
                fec_owner == FakeTcpFecOwner::CarrierFec,
                theme,
                cx,
            ))
            .child(fec_owner_btn(
                "faketcp-fec-off",
                FakeTcpFecOwner::Disabled,
                fec_owner == FakeTcpFecOwner::Disabled,
                theme,
                cx,
            ));

        let suppressed_list = conflict_report
            .suppressed
            .iter()
            .map(|item| format!("× {}（{}）", item.module, item.reason))
            .collect::<Vec<_>>()
            .join("\n");
        let synergistic_list = conflict_report.synergistic.join(" · ");

        let conflict_box = div()
            .p(px(10.0))
            .rounded(theme.radius_ctrl)
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface_subtle)
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .text_size(theme.text_xs)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(format!(
                        "协议互斥与协同仲裁（MTU 自动钳制至 {}B，单层 FEC 防重复）",
                        conflict_report.effective_mtu_bytes
                    )),
            )
            .child(
                div()
                    .text_size(theme.text_xs)
                    .text_color(theme.warning)
                    .child(suppressed_list),
            )
            .child(
                div()
                    .text_size(theme.text_xs)
                    .text_color(theme.success)
                    .child(format!("✓ 协同保留：{synergistic_list}")),
            );

        card = card
            .child(env_box)
            .child(stacked_setting_row(
                "TLS 1.3 ClientHello 指纹伪装",
                "按真实浏览器扩展顺序构造 16 03 01 ClientHello 与 17 03 03 AppData 帧，对抗 DPI 限速",
                true,
                theme,
                fp_row.into_any_element(),
            ))
            .child(stacked_setting_row(
                "单层 FEC 归属仲裁（严禁双层叠加）",
                "避免 FF 数据面 RS-FEC 与承载层 FEC 叠加导致 40%+ 带宽膨胀，可一键择一启用",
                true,
                theme,
                fec_owner_row.into_any_element(),
            ))
            .child(conflict_box);
    }

    if uu.is_uu_link_active() {
        let alr_on = uu.alr_fast_probe;
        let rel_on = uu.relative_path_switch;
        let port_on = uu.effective_qos_port_scanner();
        let msrc_on = uu.effective_qos_multi_src_port();
        let shape_on = uu.qos_shaping_detector;
        let obfs_on = uu.effective_qos_first_packet_obfs();
        let relay_on = uu.multi_relay_score_router;
        let fec_locked = faketcp_active && uu.fake_tcp.fec_owner != FakeTcpFecOwner::UuAdaptiveFec;
        let fec_on = uu.effective_adaptive_rs_fec();
        let media_on = uu.media_enterprise_guard;
        let polish_on = uu.input_audio_polish;
        let drop_win_on = uu.effective_drop_window_avoidance();
        let ecmp_on = uu.effective_ecmp_multipath_select();

        card = card
            .child(
                div()
                    .pt(px(4.0))
                    .text_size(theme.text_xs)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted)
                    .child("FF 数据面细粒度协议开关（共 12 项，全部支持热切换，互斥项在 Fake-TCP 下自动锁定）"),
            )
            .child(algo_switch_row(
                "uu-sw-u1",
                "[F1] ALR 静态样本冻结 + 2× 有界快探测",
                "静帧期不拉低带宽估值，突然滚动画面时以 2× 安全倍率快速爬回满画质",
                alr_on,
                false,
                true,
                theme,
                cx,
                |s, v| s.uu_engine.alr_fast_probe = v,
            ))
            .child(algo_switch_row(
                "uu-sw-u2",
                "[F2] 相对判据 + 影子对照防抖",
                "仅当本路明显劣于对照路才切路（5 分同档容差 + 冷却防抖），全网波动不瞎跳",
                rel_on,
                false,
                true,
                theme,
                cx,
                |s, v| s.uu_engine.relative_path_switch = v,
            ))
            .child(algo_switch_row(
                "uu-sw-u3",
                "[F3] L1 恒速多端口探测 + 一次性热替换",
                if faketcp_active {
                    "Fake-TCP 互斥已自动关闭：固定端口伪装连接不发起 UDP 多端口探测"
                } else {
                    "按 max(50, 3.75×n) ms 恒速探测避开令牌桶，每连接仅热切钉死一次最优端口"
                },
                port_on,
                faketcp_active,
                true,
                theme,
                cx,
                |s, v| s.uu_engine.qos_port_scanner = v,
            ))
            .child(algo_switch_row(
                "uu-sw-u4",
                "[F4] L2 多源端口轮转（高级抗限速）",
                if faketcp_active {
                    "Fake-TCP 互斥已自动关闭：源端口轮转会破坏 TCP 状态机四元组触发防火墙 RST"
                } else {
                    "轮转本地源端口绕过 ISP 五元组限速，检测到对称 NAT 时自动安全退回单端口"
                },
                msrc_on,
                faketcp_active,
                true,
                theme,
                cx,
                |s, v| s.uu_engine.qos_multi_src_port = v,
            ))
            .child(algo_switch_row(
                "uu-sw-u5",
                "[F5] 旁路流量限速感知器",
                "上/下行双上下文实时区分“真实拥塞”与“运营商整形锁速”，在 HUD 明确归因",
                shape_on,
                false,
                true,
                theme,
                cx,
                |s, v| s.uu_engine.qos_shaping_detector = v,
            ))
            .child(algo_switch_row(
                "uu-sw-u6",
                "[F6] L3 首包随机长度填充混淆",
                if faketcp_active {
                    "Fake-TCP 互斥已自动关闭：TLS 1.3 记录层已负责流量伪装，严禁破坏 17 03 03 帧头"
                } else {
                    "打散首包长度分布，对抗校园网/企业网 DPI 识别限速（与旧端自动兼容）"
                },
                obfs_on,
                faketcp_active,
                true,
                theme,
                cx,
                |s, v| s.uu_engine.qos_first_packet_obfs = v,
            ))
            .child(algo_switch_row(
                "uu-sw-u7",
                "[F7] 多中继 1000 分总路径路由 + 29.3% 分摊",
                "综合计算双跳延迟、节点负载与 5 分同档概率分摊，避免挤爆单一中继机房",
                relay_on,
                false,
                true,
                theme,
                cx,
                |s, v| s.uu_engine.multi_relay_score_router = v,
            ))
            .child(algo_switch_row(
                "uu-sw-u8",
                "[F8] 95% 置信界四级自适应 RS-FEC（仅公网生效）",
                if fec_locked {
                    "单层 FEC 仲裁已锁定：当前 FEC 归属非 FF 数据面自适应层，如需启用请在上方切换归属"
                } else {
                    "局域网自动旁路省 15%~25% 带宽；公网按 95% 置信上界平滑切 直通/IDR×2/XOR/RS-GF256"
                },
                fec_on,
                fec_locked,
                true,
                theme,
                cx,
                |s, v| s.uu_engine.adaptive_rs_fec = v,
            ))
            .child(algo_switch_row(
                "uu-sw-u9",
                "[F9] 媒体稳态护栏与 GPU 兼容规则库",
                "在途上限=1 帧严格丢弃防延迟堆积 + 单脏区快路径 + 老卡/AMD 码率失控兜底",
                media_on,
                false,
                true,
                theme,
                cx,
                |s, v| s.uu_engine.media_enterprise_guard = v,
            ))
            .child(algo_switch_row(
                "uu-sw-u10",
                "[F10] 输入与音频企业级细节增强",
                "有状态拖拽手势 + Emoji UTF-16 代理对 + DPI 光标缓存 + 条件式麦克风安全还原",
                polish_on,
                false,
                true,
                theme,
                cx,
                |s, v| s.uu_engine.input_audio_polish = v,
            ))
            .child(algo_switch_row(
                "uu-sw-n11",
                "[F11] UDP 包长黑洞自动绕行 + 动态 PMTU",
                "12 档包长扫描精准识别运营商静默丢包区间并自动密文内 Pad-Up 绕过，严守无分片 PMTU",
                drop_win_on,
                false,
                true,
                theme,
                cx,
                |s, v| s.uu_engine.drop_window_avoidance = v,
            ))
            .child(algo_switch_row(
                "uu-sw-n12",
                "[F12] ECMP 4 路多源端口并行择优",
                if faketcp_active {
                    "Fake-TCP 互斥已自动关闭：固定伪装四元组不支持多源端口并发"
                } else {
                    "同时探测 4 个本地源端口路由，自动锁定低丢包主路并主动避开高丢包坏路由"
                },
                ecmp_on,
                faketcp_active,
                false,
                theme,
                cx,
                |s, v| s.uu_engine.ecmp_multipath_select = v,
            ));
    }

    card.into_any_element()
}

/// 渲染上下分层设置块（上方全宽标题+说明，下方全宽自动换行按钮组），避免多按钮把左侧标题挤成竖排单字。
fn stacked_setting_row(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    border_bottom: bool,
    theme: ThemeTokens,
    control: AnyElement,
) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .pb(if border_bottom { px(12.0) } else { px(0.0) })
        .when(border_bottom, |row| {
            row.border_b_1().border_color(theme.border)
        })
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(theme.text_sm)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(title.into()),
                )
                .child(
                    div()
                        .text_size(theme.text_xs)
                        .text_color(theme.muted)
                        .child(description.into()),
                ),
        )
        .child(div().w_full().min_w_0().child(control))
        .into_any_element()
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

fn fingerprint_btn(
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
            view.commit_settings_change(
                |s| {
                    s.uu_engine.fake_tcp.fingerprint = fp;
                },
                window,
                cx,
            );
        }),
    )
}

fn fec_owner_btn(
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
            view.commit_settings_change(
                |s| {
                    s.uu_engine.fake_tcp.fec_owner = owner;
                },
                window,
                cx,
            );
        }),
    )
}

#[allow(clippy::too_many_arguments)]
fn algo_switch_row(
    id: &'static str,
    title: &'static str,
    description: &'static str,
    checked: bool,
    disabled: bool,
    border_bottom: bool,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
    setter: impl Fn(&mut nndesk_application::ports::storage::AppSettings, bool) + Copy + 'static,
) -> AnyElement {
    setting_row(
        title,
        description,
        border_bottom,
        theme,
        Switch::new(id)
            .checked(checked)
            .disabled(disabled)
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
            }))
            .into_any_element(),
    )
}
