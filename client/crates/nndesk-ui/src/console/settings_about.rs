//! 设置页「关于」分页视图：产品身份信息卡（品牌图标、版本标签、一键复制版本信息、开源协议与安全校验）
//! 与独立的应用内签名自更新卡片（`settings_update::render_update_card`）。
//!
//! 严格遵循 `gpui-kit-design-guides` 与 `design.md`：只读信息克制排布，零硬编码色值，所有操作均经 `UiAppBridge`。
//!
//! @author kongweiguang

use gpui_kit::{
    AnyElement, Context, FontWeight, SharedString,
    assets::IconName,
    component::{
        Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        input::Input,
        switch::Switch,
    },
    div,
    prelude::*,
    px,
};
use nndesk_domain::{DeviceOs, current_product_version_info};

use crate::{
    console::{MainConsoleView, NoticeKind, settings_update},
    session::input_bridge::current_local_os,
    theme::{
        ThemeTokens,
        ui_surface::{brand_mark, mono_meta_badge, panel_card, soft_tag},
    },
};

/// 渲染「关于」分页：上方展示产品品牌与可核验元信息卡片（以内部主版本为主，并同步标明已合并上游版本），下方展示应用内签名自更新卡片。
pub(crate) fn render_about_tab(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let ver_info = current_product_version_info();
    let internal_tag = if view.update_status.current_version.trim().is_empty() {
        ver_info.internal_tag()
    } else {
        settings_update::format_version_tag(&view.update_status.current_version)
    };
    let upstream_tag = ver_info.upstream_tag();
    let upstream_display = ver_info.upstream_display_label();
    let platform_label = match current_local_os() {
        DeviceOs::Windows => "Windows",
        DeviceOs::MacOs => "macOS",
        DeviceOs::Linux => "Linux",
        DeviceOs::Unknown => "Desktop",
    };
    let copy_payload = ver_info.format_about_copy_text(platform_label);

    let about_card = panel_card(theme)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(14.0))
                .pb(px(12.0))
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .min_w_0()
                        .child(brand_mark(40.0))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .text_size(theme.text_heading)
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(theme.foreground)
                                                .child(ver_info.product_name),
                                        )
                                        .child(mono_meta_badge(
                                            theme,
                                            SharedString::from(internal_tag.clone()),
                                        ))
                                        .child(soft_tag(
                                            theme,
                                            format!("上游基线 {upstream_tag}"),
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(theme.text_xs)
                                        .text_color(theme.muted)
                                        .truncate()
                                        .child(nndesk_domain::FORK_PRODUCT_TAGLINE),
                                ),
                        ),
                )
                .child(
                    Button::new("settings-about-copy-version")
                        .ghost()
                        .small()
                        .icon(IconName::Copy)
                        .label("复制版本信息")
                        .on_click(cx.listener(move |view, _, _, cx| {
                            match view.bridge.copy_to_clipboard(&copy_payload) {
                                Ok(()) => view.show_notice(
                                    NoticeKind::Success,
                                    format!("已复制版本信息：{copy_payload}"),
                                    cx,
                                ),
                                Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                            }
                        })),
                ),
        )
        .child(about_meta_row(
            "内部版本（主线）",
            internal_tag,
            true,
            true,
            theme,
        ))
        .child(about_meta_row(
            "已合并上游版本",
            upstream_display,
            true,
            true,
            theme,
        ))
        .child(about_meta_row(
            "运行平台",
            platform_label,
            false,
            true,
            theme,
        ))
        .child(about_meta_row(
            "开源协议",
            "GPL-3.0-or-later",
            true,
            false,
            theme,
        ));

    let diagnostics_card = panel_card(theme).child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(14.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .min_w_0()
                    .child(
                        div()
                            .text_size(theme.text_sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("故障排查与全链路诊断日志"),
                    )
                    .child(
                        div()
                            .text_size(theme.text_xs)
                            .text_color(theme.muted)
                            .child(
                                "一键打包系统/显卡/网卡/防火墙、中继与 P2P 状态、后台服务版本及最近运行日志（已自动脱敏密码、PIN 与票据）",
                            ),
                    ),
            )
            .child(
                Button::new("settings-about-export-diagnostics")
                    .small()
                    .icon(IconName::FileText)
                    .label("导出诊断日志")
                    .on_click(cx.listener(|view, _, _, cx| {
                        match view.bridge.export_console_diagnostics() {
                            Ok(message) => {
                                let _ = view.bridge.copy_to_clipboard(&message);
                                view.show_notice(NoticeKind::Success, message, cx);
                            }
                            Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                        }
                    })),
            ),
    );

    let dev_log_enabled = view.settings_draft.fork.dev_log_enabled;
    let dev_log_mode = view.settings_draft.fork.dev_log_target_mode;
    let dev_log_busy = view.dev_log_test_busy;
    let server_url_hint = (!view.ui_prefs.server_url.trim().is_empty())
        .then_some(view.ui_prefs.server_url.as_str());
    let resolved_cloud_sink = nndesk_application::fork::resolve_effective_dev_log_sink(
        &view.settings_draft.relay_policy,
        &nndesk_application::fork::ForkSettings {
            dev_log_target_mode: nndesk_application::fork::DevLogTargetMode::CloudServer,
            ..view.settings_draft.fork.clone()
        },
        server_url_hint,
    );
    let is_cloud_mode = dev_log_mode == nndesk_application::fork::DevLogTargetMode::CloudServer;
    let status_tag_label = if !dev_log_enabled {
        "已关闭"
    } else if is_cloud_mode {
        "云端实时上报中"
    } else {
        "局域网实时上报中"
    };

    let dev_log_expanded = view.dev_log_panel_expanded;
    let dev_log_card = panel_card(theme)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(14.0))
                .when(dev_log_expanded, |hdr| {
                    hdr.pb(px(10.0)).border_b_1().border_color(theme.border)
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(theme.text_sm)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child("开发者实时日志转发（高级排障）"),
                                )
                                .child(soft_tag(theme, status_tag_label)),
                        )
                        .child(
                            div()
                                .text_size(theme.text_xs)
                                .text_color(theme.muted)
                                .child(if dev_log_expanded {
                                    "开启后将本机主控端与后台被控端日志、全部功能点击生效轨迹及链路遥测非阻塞推送至收集端（已自动脱敏；跨公网推荐使用云端服务器 HTTP 批量模式）"
                                } else {
                                    "普通用户无需开启；仅在配合远程排障或内测定位时展开配置局域网 / 云端实时日志收集端"
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .flex_shrink_0()
                        .child(
                            Button::new("settings-about-dev-log-expand-toggle")
                                .small()
                                .ghost()
                                .label(if dev_log_expanded { "收起" } else { "展开配置" })
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.dev_log_panel_expanded = !view.dev_log_panel_expanded;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Switch::new("settings-about-dev-log-enabled")
                                .checked(dev_log_enabled)
                                .on_click(cx.listener(|view, checked: &bool, window, cx| {
                                    let enabled = *checked;
                                    if enabled {
                                        view.dev_log_panel_expanded = true;
                                    }
                                    let sink_input = view.dev_log_sink_input.read(cx).value().trim().to_owned();
                                    let token_input = view.dev_log_token_input.read(cx).value().trim().to_owned();
                                    let mode = view.settings_draft.fork.dev_log_target_mode;
                                    let server_hint = (!view.ui_prefs.server_url.trim().is_empty())
                                        .then_some(view.ui_prefs.server_url.as_str());
                                    let mut probe_fork = view.settings_draft.fork.clone();
                                    probe_fork.dev_log_sink_addr = sink_input.clone();
                                    let effective = nndesk_application::fork::resolve_effective_dev_log_sink(
                                        &view.settings_draft.relay_policy,
                                        &probe_fork,
                                        server_hint,
                                    );
                                    if enabled && effective.is_empty() {
                                        view.show_notice(
                                            NoticeKind::Error,
                                            if mode == nndesk_application::fork::DevLogTargetMode::CloudServer {
                                                "未检测到自建中继或服务器地址，请先配置自定义中继，或切换到「局域网 / 自定义地址」填写目标"
                                            } else {
                                                "请先在下方填写日志收集端地址（如 192.0.2.10:19888 或 http://log.example.com:19889）再开启实时转发"
                                            },
                                            cx,
                                        );
                                        return;
                                    }
                                    if view.commit_settings_change(
                                        |draft| {
                                            draft.fork.dev_log_enabled = enabled;
                                            draft.fork.dev_log_sink_addr = sink_input.clone();
                                            draft.fork.dev_log_token = token_input.clone();
                                        },
                                        window,
                                        cx,
                                    ) {
                                        view.show_notice(
                                            NoticeKind::Success,
                                            if enabled {
                                                format!("已开启双端实时日志转发 -> {effective}")
                                            } else {
                                                "已关闭开发者实时日志转发".to_owned()
                                            },
                                            cx,
                                        );
                                    } else if let Some(err) = view.settings_save_error.clone() {
                                        view.show_notice(NoticeKind::Error, format!("保存失败：{err}"), cx);
                                    }
                                })),
                        ),
                ),
        )
        .when(dev_log_expanded, |card| {
            card.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .pt(px(6.0))
                .child(
                    {
                        let btn = Button::new("settings-about-dev-log-mode-cloud")
                            .small()
                            .label("云端服务器（HTTP 批量，跨网免配）");
                        let btn = if is_cloud_mode {
                            btn.primary()
                        } else {
                            btn.ghost()
                        };
                        btn.on_click(cx.listener(|view, _, window, cx| {
                            let sink_input = view.dev_log_sink_input.read(cx).value().trim().to_owned();
                            let token_input = view.dev_log_token_input.read(cx).value().trim().to_owned();
                            let server_hint = (!view.ui_prefs.server_url.trim().is_empty())
                                .then_some(view.ui_prefs.server_url.as_str());
                            let mut preview_fork = view.settings_draft.fork.clone();
                            preview_fork.dev_log_target_mode =
                                nndesk_application::fork::DevLogTargetMode::CloudServer;
                            preview_fork.dev_log_sink_addr = sink_input.clone();
                            let resolved = nndesk_application::fork::resolve_effective_dev_log_sink(
                                &view.settings_draft.relay_policy,
                                &preview_fork,
                                server_hint,
                            );
                            if view.commit_settings_change(
                                |draft| {
                                    draft.fork.dev_log_target_mode =
                                        nndesk_application::fork::DevLogTargetMode::CloudServer;
                                    draft.fork.dev_log_sink_addr = sink_input.clone();
                                    draft.fork.dev_log_token = token_input.clone();
                                },
                                window,
                                cx,
                            ) {
                                let msg = if resolved.is_empty() {
                                    "已切换至云端服务器模式（请先配置自建中继或服务器地址）".to_owned()
                                } else {
                                    format!("已切换至云端服务器批量上报模式 -> {resolved}")
                                };
                                view.show_notice(NoticeKind::Success, msg, cx);
                            } else if let Some(err) = view.settings_save_error.clone() {
                                view.show_notice(NoticeKind::Error, format!("切换失败：{err}"), cx);
                            }
                        }))
                    },
                )
                .child(
                    {
                        let btn = Button::new("settings-about-dev-log-mode-lan")
                            .small()
                            .label("局域网 / 自定义地址（UDP / HTTP）");
                        let btn = if !is_cloud_mode {
                            btn.primary()
                        } else {
                            btn.ghost()
                        };
                        btn.on_click(cx.listener(|view, _, window, cx| {
                            let sink_input = view.dev_log_sink_input.read(cx).value().trim().to_owned();
                            let token_input = view.dev_log_token_input.read(cx).value().trim().to_owned();
                            if view.commit_settings_change(
                                |draft| {
                                    draft.fork.dev_log_target_mode =
                                        nndesk_application::fork::DevLogTargetMode::LanOrCustom;
                                    draft.fork.dev_log_sink_addr = sink_input.clone();
                                    draft.fork.dev_log_token = token_input.clone();
                                },
                                window,
                                cx,
                            ) {
                                view.show_notice(
                                    NoticeKind::Success,
                                    "已切换至局域网 / 自定义收集端地址模式".to_owned(),
                                    cx,
                                );
                            } else if let Some(err) = view.settings_save_error.clone() {
                                view.show_notice(NoticeKind::Error, format!("切换失败：{err}"), cx);
                            }
                        }))
                    },
                ),
        )
        .when(is_cloud_mode, |this| {
            let cloud_hint_text = if resolved_cloud_sink.is_empty() {
                "当前尚未配置自建中继或账号服务器，可先在「网络与中继」配置服务器，或切回自定义地址填写。".to_owned()
            } else {
                format!("自动跟随自建服务器 -> {resolved_cloud_sink}（跨公网 HTTP 批量上报，免填 IP）")
            };
            this.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .pt(px(4.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme.text_xs)
                            .text_color(theme.muted)
                            .child(cloud_hint_text),
                    )
                    .child(
                        Button::new("settings-about-dev-log-cloud-test")
                            .small()
                            .ghost()
                            .disabled(dev_log_busy || resolved_cloud_sink.is_empty())
                            .label(if dev_log_busy { "探测中…" } else { "测试云端连通" })
                            .on_click(cx.listener(move |view, _, _, cx| {
                                let server_hint = (!view.ui_prefs.server_url.trim().is_empty())
                                    .then_some(view.ui_prefs.server_url.as_str());
                                let target = nndesk_application::fork::resolve_effective_dev_log_sink(
                                    &view.settings_draft.relay_policy,
                                    &view.settings_draft.fork,
                                    server_hint,
                                );
                                if target.is_empty() {
                                    view.show_notice(
                                        NoticeKind::Error,
                                        "未解析到云端服务器地址，请先配置自定义中继",
                                        cx,
                                    );
                                    return;
                                }
                                let token = view.dev_log_token_input.read(cx).value().trim().to_owned();
                                view.dev_log_test_busy = true;
                                cx.notify();
                                let bridge = std::sync::Arc::clone(&view.bridge);
                                cx.spawn(async move |weak, cx| {
                                    let res = cx
                                        .background_executor()
                                        .spawn(async move {
                                            bridge.test_dev_log_sink_with_token(&target, &token)
                                        })
                                        .await;
                                    let _ = weak.update(cx, |view, cx| {
                                        view.dev_log_test_busy = false;
                                        match res {
                                            Ok(ok_msg) => {
                                                view.show_notice(NoticeKind::Success, ok_msg, cx)
                                            }
                                            Err(err_msg) => {
                                                view.show_notice(NoticeKind::Error, err_msg, cx)
                                            }
                                        }
                                    });
                                })
                                .detach();
                            })),
                    ),
            )
        })
        .when(!is_cloud_mode, |this| {
            this.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .pt(px(4.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&view.dev_log_sink_input).small()),
                    )
                    .child(
                        Button::new("settings-about-dev-log-save")
                            .small()
                            .primary()
                            .label("保存地址")
                            .on_click(cx.listener(|view, _, window, cx| {
                                let sink = view.dev_log_sink_input.read(cx).value().trim().to_owned();
                                let token = view.dev_log_token_input.read(cx).value().trim().to_owned();
                                let enabled = view.settings_draft.fork.dev_log_enabled;
                                if view.commit_settings_change(
                                    |draft| {
                                        draft.fork.dev_log_sink_addr = sink.clone();
                                        draft.fork.dev_log_token = token.clone();
                                        if sink.is_empty() {
                                            draft.fork.dev_log_enabled = false;
                                        }
                                    },
                                    window,
                                    cx,
                                ) {
                                    let msg = if sink.is_empty() {
                                        "已清空收集端地址并关闭实时转发".to_owned()
                                    } else if enabled {
                                        format!("已更新并同步双端实时日志地址：{sink}")
                                    } else {
                                        format!("已保存日志收集端地址：{sink}（打开上方开关即可开始实时上报）")
                                    };
                                    view.show_notice(NoticeKind::Success, msg, cx);
                                } else if let Some(err) = view.settings_save_error.clone() {
                                    view.show_notice(NoticeKind::Error, format!("保存失败：{err}"), cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("settings-about-dev-log-test")
                            .small()
                            .ghost()
                            .disabled(dev_log_busy)
                            .label(if dev_log_busy { "探测中…" } else { "测试连通" })
                            .on_click(cx.listener(|view, _, _, cx| {
                                let sink = view.dev_log_sink_input.read(cx).value().trim().to_owned();
                                let token = view.dev_log_token_input.read(cx).value().trim().to_owned();
                                if sink.is_empty() {
                                    view.show_notice(
                                        NoticeKind::Error,
                                        "请先填写日志收集端地址（如 192.0.2.10:19888 或 http://log.example.com:19889）",
                                        cx,
                                    );
                                    return;
                                }
                                view.dev_log_test_busy = true;
                                cx.notify();
                                let bridge = std::sync::Arc::clone(&view.bridge);
                                cx.spawn(async move |weak, cx| {
                                    let res = cx
                                        .background_executor()
                                        .spawn(async move {
                                            bridge.test_dev_log_sink_with_token(&sink, &token)
                                        })
                                        .await;
                                    let _ = weak.update(cx, |view, cx| {
                                        view.dev_log_test_busy = false;
                                        match res {
                                            Ok(ok_msg) => {
                                                view.show_notice(NoticeKind::Success, ok_msg, cx)
                                            }
                                            Err(err_msg) => {
                                                view.show_notice(NoticeKind::Error, err_msg, cx)
                                            }
                                        }
                                    });
                                })
                                .detach();
                            })),
                    ),
            )
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .pt(px(4.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&view.dev_log_token_input).small()),
                )
                .child(
                    Button::new("settings-about-dev-log-token-save")
                        .small()
                        .ghost()
                        .label("保存令牌")
                        .on_click(cx.listener(|view, _, window, cx| {
                            let token = view.dev_log_token_input.read(cx).value().trim().to_owned();
                            if view.commit_settings_change(
                                |draft| {
                                    draft.fork.dev_log_token = token.clone();
                                },
                                window,
                                cx,
                            ) {
                                view.show_notice(
                                    NoticeKind::Success,
                                    if token.is_empty() {
                                        "已清空日志收集端令牌（免密模式）".to_owned()
                                    } else {
                                        "已保存并同步双端日志收集鉴权令牌".to_owned()
                                    },
                                    cx,
                                );
                            } else if let Some(err) = view.settings_save_error.clone() {
                                view.show_notice(NoticeKind::Error, format!("保存失败：{err}"), cx);
                            }
                        })),
                ),
        )
        });

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(about_card)
        .child(diagnostics_card)
        .child(dev_log_card)
        .child(settings_update::render_update_card(view, theme, cx))
        .into_any_element()
}

/// 渲染「关于」产品信息卡片中的单条对齐键值行，保持标签与数值稳定列对齐。
fn about_meta_row(
    label: &'static str,
    value: impl Into<SharedString>,
    mono: bool,
    border_bottom: bool,
    theme: ThemeTokens,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .pb(if border_bottom { px(10.0) } else { px(0.0) })
        .when(border_bottom, |row| {
            row.border_b_1().border_color(theme.border)
        })
        .child(
            div()
                .text_size(theme.text_sm)
                .text_color(theme.muted)
                .child(label),
        )
        .child(
            div()
                .text_size(if mono { theme.text_xs } else { theme.text_sm })
                .text_color(theme.foreground)
                .when(mono, |el| el.font_family(ThemeTokens::mono_font_family()))
                .child(value.into()),
        )
        .into_any_element()
}
