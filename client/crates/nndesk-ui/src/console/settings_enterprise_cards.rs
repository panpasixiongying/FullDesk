//! 设置页「安全」分页的企业级扩展卡片：
//! 1. 团队设备分组与 RBAC 角色权限（`owner`/`admin`/`operator`/`viewer`）管理；
//! 2. 防篡改 BLAKE3 会话操作审计链（`session_audit.jsonl`）实时校验与可视化浏览。
//!
//! 拆离为独立模块以保持 `settings_security_tab.rs` 精简高内聚，全部网络/磁盘操作经 `UiAppBridge` 解耦。
//!
//! @author kongweiguang

use std::sync::Arc;

use gpui_kit::{
    AnyElement, Context, FontWeight, SharedString,
    assets::IconName,
    component::{
        Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        input::Input,
    },
    div,
    prelude::*,
    px,
};

use crate::{
    console::{MainConsoleView, NoticeKind},
    theme::{
        ThemeTokens,
        ui_surface::{mono_meta_badge, panel_card, section_header, soft_tag},
    },
};

/// 渲染「团队设备分组与 RBAC 权限」卡片（`GET/POST /api/v1/groups`）。
pub(crate) fn render_team_rbac_card(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let signed_in = view.account_snapshot.signed_in;
    let busy = view.team_groups_busy;

    let mut list = div().flex().flex_col().gap(px(6.0));
    if !signed_in {
        list = list.child(
            div()
                .text_size(theme.text_xs)
                .text_color(theme.muted)
                .child("未登录自建服务器：登录后可创建团队设备分组并按 owner / admin / operator / viewer 分配权限。"),
        );
    } else if view.team_groups.is_empty() {
        list = list.child(
            div()
                .text_size(theme.text_xs)
                .text_color(theme.muted)
                .child("暂无团队设备分组，输入分组名称即可创建（创建者自动获得 owner 权限），或点击右上刷新。"),
        );
    } else {
        for group in &view.team_groups {
            let role_label = match group.my_role.as_str() {
                "owner" => "所有者 (owner)",
                "admin" => "管理员 (admin)",
                "operator" => "操作员 (operator)",
                "viewer" => "只读 (viewer)",
                other => other,
            };
            let caps = format!(
                "{}{}{}",
                if group.can_manage { "管理 · " } else { "" },
                if group.can_control { "全控 · " } else { "" },
                if group.can_view { "观看" } else { "受限" }
            );
            list = list.child(
                div()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(theme.radius_ctrl)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface_subtle)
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
                                    .text_size(theme.text_sm)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(group.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.muted)
                                    .child(format!("权限：{caps}")),
                            ),
                    )
                    .child(soft_tag(theme, role_label.to_owned())),
            );
        }
    }

    panel_card(theme)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(section_header(
                    theme,
                    "团队设备分组与 RBAC 权限",
                    Some(SharedString::from(
                        "对接自建服务端 /api/v1/groups 四级权限模型",
                    )),
                ))
                .child(
                    Button::new("settings-rbac-refresh")
                        .ghost()
                        .xsmall()
                        .disabled(!signed_in || busy)
                        .icon(IconName::RefreshCw)
                        .label(if busy { "同步中…" } else { "刷新分组" })
                        .on_click(cx.listener(|view, _, _, cx| {
                            refresh_team_groups_async(view, cx);
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&view.team_group_name_input)),
                )
                .child(
                    Button::new("settings-rbac-create")
                        .primary()
                        .small()
                        .disabled(!signed_in || busy)
                        .icon(IconName::Plus)
                        .label("新建分组")
                        .on_click(cx.listener(|view, _, window, cx| {
                            let name = view
                                .team_group_name_input
                                .read(cx)
                                .value()
                                .trim()
                                .to_owned();
                            if name.is_empty() {
                                view.show_notice(
                                    NoticeKind::Error,
                                    "请输入 1~64 字符的团队分组名称",
                                    cx,
                                );
                                return;
                            }
                            view.team_groups_busy = true;
                            view.team_group_name_input.update(cx, |s, cx| {
                                s.set_value(String::new(), window, cx);
                            });
                            cx.notify();
                            let bridge = Arc::clone(&view.bridge);
                            cx.spawn(async move |this, cx| {
                                let res = cx
                                    .background_executor()
                                    .spawn(async move { bridge.create_team_group(&name) })
                                    .await;
                                let _ = this.update(cx, |view, cx| {
                                    view.team_groups_busy = false;
                                    match res {
                                        Ok(group) => {
                                            view.team_groups.insert(0, group.clone());
                                            view.audit_report =
                                                view.bridge.inspect_session_audit_log();
                                            view.show_notice(
                                                NoticeKind::Success,
                                                format!("已创建团队分组「{}」", group.name),
                                                cx,
                                            );
                                        }
                                        Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                                    }
                                    cx.notify();
                                });
                            })
                            .detach();
                        })),
                ),
        )
        .child(list)
        .into_any_element()
}

fn refresh_team_groups_async(view: &mut MainConsoleView, cx: &mut Context<MainConsoleView>) {
    view.team_groups_busy = true;
    cx.notify();
    let bridge = Arc::clone(&view.bridge);
    cx.spawn(async move |this, cx| {
        let res = cx
            .background_executor()
            .spawn(async move { bridge.list_team_groups() })
            .await;
        let _ = this.update(cx, |view, cx| {
            view.team_groups_busy = false;
            match res {
                Ok(groups) => {
                    let count = groups.len();
                    view.team_groups = groups;
                    view.show_notice(
                        NoticeKind::Info,
                        format!("已同步 {count} 个团队设备分组"),
                        cx,
                    );
                }
                Err(err) => view.show_notice(NoticeKind::Error, err, cx),
            }
            cx.notify();
        });
    })
    .detach();
}

/// 渲染「防篡改会话审计链（BLAKE3）」卡片，实时校验 `session_audit.jsonl` 完整性并展示最近记录。
pub(crate) fn render_session_audit_card(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let report = &view.audit_report;
    let status_text = if report.chain_valid {
        format!("✓ BLAKE3 哈希链完整 · 已校验 {} 条", report.verified_count)
    } else {
        format!(
            "⚠ 审计链完整性异常：{}",
            report.error.as_deref().unwrap_or("疑似被篡改")
        )
    };
    let status_color = if report.chain_valid {
        theme.success
    } else {
        theme.danger
    };

    let mut rows = div().flex().flex_col().gap(px(5.0));
    if report.recent_entries.is_empty() {
        rows = rows.child(
            div()
                .text_size(theme.text_xs)
                .text_color(theme.muted)
                .child("尚无审计条目；发起远控、切换协议或点击「写入自检锚点」后将自动链式签发。"),
        );
    } else {
        for item in report.recent_entries.iter().take(6) {
            rows = rows.child(
                div()
                    .px(px(9.0))
                    .py(px(6.0))
                    .rounded(theme.radius_ctrl)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(theme.text_xs)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(format!(
                                        "#{} {} · {}",
                                        item.seq, item.action, item.actor
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme.muted)
                                    .truncate()
                                    .child(item.detail.clone()),
                            ),
                    )
                    .child(mono_meta_badge(
                        theme,
                        SharedString::from(format!("{}…", item.hash_prefix)),
                    )),
            );
        }
    }

    panel_card(theme)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(section_header(
                    theme,
                    "防篡改会话审计链（BLAKE3）",
                    Some(SharedString::from(
                        "每条记录绑定前驱哈希，任何事后删改立即可检出",
                    )),
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            Button::new("settings-audit-anchor")
                                .ghost()
                                .xsmall()
                                .label("写入自检锚点")
                                .on_click(cx.listener(|view, _, _, cx| {
                                    match view.bridge.record_session_audit_event(
                                        "security-audit",
                                        "local-user",
                                        "manual_integrity_anchor",
                                        "用户手动触发 BLAKE3 审计链锚点写入",
                                    ) {
                                        Ok(()) => {
                                            view.audit_report =
                                                view.bridge.inspect_session_audit_log();
                                            view.show_notice(
                                                NoticeKind::Success,
                                                "已写入签名锚点并完成全链验签",
                                                cx,
                                            );
                                        }
                                        Err(err) => view.show_notice(NoticeKind::Error, err, cx),
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("settings-audit-verify")
                                .ghost()
                                .xsmall()
                                .icon(IconName::RefreshCw)
                                .label("重新验签")
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.audit_report = view.bridge.inspect_session_audit_log();
                                    let kind = if view.audit_report.chain_valid {
                                        NoticeKind::Success
                                    } else {
                                        NoticeKind::Error
                                    };
                                    let msg = if view.audit_report.chain_valid {
                                        format!(
                                            "BLAKE3 审计链校验通过（共 {} 条）",
                                            view.audit_report.verified_count
                                        )
                                    } else {
                                        format!(
                                            "审计链校验失败：{}",
                                            view.audit_report
                                                .error
                                                .as_deref()
                                                .unwrap_or("哈希不匹配")
                                        )
                                    };
                                    view.show_notice(kind, msg, cx);
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .child(
            div()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(theme.radius_ctrl)
                .border_1()
                .border_color(status_color)
                .bg(theme.surface_subtle)
                .text_size(theme.text_xs)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(status_color)
                .child(status_text),
        )
        .child(rows)
        .into_any_element()
}
