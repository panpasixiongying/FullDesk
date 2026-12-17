//! 服务端 CLI 离线运维子命令：`user`（开号/禁用/改密/踢下线/重置2FA）、`ip`（白/黑名单）与 `audit`（链校验/AI 研判/报告导出）。

use std::{fs, path::PathBuf, str::FromStr};

use chrono::Utc;
use clap::Subcommand;

use crate::{
    config::ServerConfig,
    domain::{IpCidr, Username, validate_password},
    error::ServerError,
    ext::{
        audit_ai::{AiAuditModelConfig, run_ai_security_triage},
        audit_report::{render_audit_html, render_audit_markdown},
        audit_rules::evaluate_security_rules,
        security_audit::SecurityAuditLogger,
    },
    security::{PasswordHashParams, hash_password},
    storage::SqliteStore,
};

/// `nndesk-server` 可选运维管理子命令（省略子命令时按默认方式启动服务端守护进程）。
#[derive(Clone, Debug, Subcommand)]
pub enum OpsCommand {
    /// 账号生命周期管理（开号、列表、禁用/启用、重置密码、强制踢下线、解绑 2FA）。
    User {
        #[command(subcommand)]
        action: UserOpsAction,
    },
    /// CIDR IP 白名单 / 黑名单动态规则管理。
    Ip {
        #[command(subcommand)]
        action: IpOpsAction,
    },
    /// 安全审计日志 BLAKE3 防篡改链核验与确定性规则 + AI 五步研判报告。
    Audit {
        #[command(subcommand)]
        action: AuditOpsAction,
    },
}

#[derive(Clone, Debug, Subcommand)]
pub enum UserOpsAction {
    /// 创建新账号（支持在 `registration_mode = closed` 时离线安全开号）。
    Add {
        username: String,
        #[arg(long)]
        password: String,
        #[arg(long, default_value_t = false)]
        admin: bool,
    },
    /// 列出全部账号及其管理员、2FA、禁用状态与活跃会话数。
    List,
    /// 禁用指定账号并立即吊销全部在线会话与协助链接。
    Disable { username: String },
    /// 重新启用已禁用账号。
    Enable { username: String },
    /// 重置指定账号密码并立即吊销全部历史会话。
    ResetPassword {
        username: String,
        #[arg(long)]
        password: String,
    },
    /// 强制踢下线指定账号的全部会话与协助链接。
    RevokeSessions { username: String },
    /// 管理员应急关闭指定账号的 TOTP 2FA。
    DisableTotp { username: String },
}

#[derive(Clone, Debug, Subcommand)]
pub enum IpOpsAction {
    /// 添加 CIDR IP 白名单规则（启用白名单后未命中来源将被 Fail-Closed 拒绝）。
    Allow {
        cidr: String,
        #[arg(long, default_value = "")]
        note: String,
    },
    /// 添加 CIDR IP 黑名单规则（命中后立即拒绝并记录审计日志）。
    Block {
        cidr: String,
        #[arg(long, default_value = "")]
        note: String,
    },
    /// 列出全部持久化 CIDR IP 规则。
    List,
    /// 按规则 ID 或 CIDR 删除 IP 规则。
    Remove { id_or_cidr: String },
}

#[derive(Clone, Debug, Subcommand)]
pub enum AuditOpsAction {
    /// 核验 `<data_dir>/audit/security-*.jsonl` 全部文件的 BLAKE3 哈希链完整性。
    Verify,
    /// 执行「BLAKE3 核验 + 确定性规则检测 + AI 五步研判」，可选导出 HTML / Markdown 报告。
    Analyze {
        #[arg(long, default_value_t = 7)]
        days: u32,
        #[arg(long)]
        ai_endpoint: Option<String>,
        #[arg(long)]
        ai_model: Option<String>,
        #[arg(long)]
        ai_api_key: Option<String>,
        #[arg(long)]
        output_html: Option<PathBuf>,
        #[arg(long)]
        output_md: Option<PathBuf>,
    },
}

/// 执行服务端 CLI 运维子命令并返回人类可读的标准输出摘要。
pub async fn run_ops_command(cmd: OpsCommand, config: &ServerConfig) -> Result<String, ServerError> {
    let store = SqliteStore::open(&config.database_path())?;
    let audit = SecurityAuditLogger::open(&config.data_dir)?;
    let now = Utc::now();

    match cmd {
        OpsCommand::User { action } => match action {
            UserOpsAction::Add {
                username,
                password,
                admin,
            } => {
                let uname = Username::parse(&username)?;
                validate_password(&password)?;
                let phc = hash_password(&password, PasswordHashParams::default())?;
                let user = store
                    .create_user(uname.as_str().to_owned(), phc.to_string(), now)
                    .await?;
                if admin {
                    store.set_user_admin(user.id.clone(), true, now).await?;
                }
                Ok(format!(
                    "已创建账号 `{}`（id={}，admin={}）",
                    user.username, user.id, admin
                ))
            }
            UserOpsAction::List => {
                let users = store.list_users_admin(now).await?;
                if users.is_empty() {
                    return Ok("当前数据库暂无账号。".to_owned());
                }
                let mut lines = vec![format!(
                    "{:<20} {:<6} {:<8} {:<6} {:<8} {:<6}",
                    "USERNAME", "ADMIN", "STATUS", "2FA", "SESSIONS", "DEVICES"
                )];
                for u in users {
                    lines.push(format!(
                        "{:<20} {:<6} {:<8} {:<6} {:<8} {:<6}",
                        u.username,
                        if u.is_admin { "yes" } else { "no" },
                        if u.disabled { "disabled" } else { "active" },
                        if u.totp_enabled { "on" } else { "off" },
                        u.active_sessions,
                        u.device_count
                    ));
                }
                Ok(lines.join("\n"))
            }
            UserOpsAction::Disable { username } => {
                let uname = Username::parse(&username)?;
                let (user, rev) = store
                    .set_user_disabled_by_username(uname.as_str().to_owned(), true, now)
                    .await?;
                Ok(format!(
                    "已禁用账号 `{}`，并实时吊销 {} 条会话与 {} 条临时协助链接",
                    user.username, rev.revoked_sessions, rev.revoked_assist_links
                ))
            }
            UserOpsAction::Enable { username } => {
                let uname = Username::parse(&username)?;
                let (user, _) = store
                    .set_user_disabled_by_username(uname.as_str().to_owned(), false, now)
                    .await?;
                Ok(format!("已重新启用账号 `{}`", user.username))
            }
            UserOpsAction::ResetPassword { username, password } => {
                let uname = Username::parse(&username)?;
                validate_password(&password)?;
                let phc = hash_password(&password, PasswordHashParams::default())?;
                let (user, rev) = store
                    .reset_user_password_by_username(
                        uname.as_str().to_owned(),
                        phc.to_string(),
                        now,
                    )
                    .await?;
                Ok(format!(
                    "已重置账号 `{}` 密码，并吊销 {} 条历史会话",
                    user.username, rev.revoked_sessions
                ))
            }
            UserOpsAction::RevokeSessions { username } => {
                let uname = Username::parse(&username)?;
                let (_, rev) = store
                    .revoke_all_user_sessions_by_username(uname.as_str().to_owned(), now)
                    .await?;
                Ok(format!(
                    "已强制踢下线 `{}`：吊销 {} 条会话与 {} 条协助链接",
                    uname.as_str(),
                    rev.revoked_sessions,
                    rev.revoked_assist_links
                ))
            }
            UserOpsAction::DisableTotp { username } => {
                let uname = Username::parse(&username)?;
                let Some(user) = store.find_user_by_username(uname.as_str().to_owned()).await? else {
                    return Err(ServerError::NotFound(format!("未找到用户 `{}`", uname.as_str())));
                };
                store.disable_user_totp(user.id, now).await?;
                Ok(format!("已应急关闭账号 `{}` 的 TOTP 2FA", user.username))
            }
        },
        OpsCommand::Ip { action } => match action {
            IpOpsAction::Allow { cidr, note } => {
                let parsed = IpCidr::from_str(cidr.trim())
                    .map_err(|err| ServerError::invalid_input("cidr", format!("无效 CIDR：{err}")))?;
                let rec = store
                    .upsert_ip_rule(parsed.to_string(), "allow".to_owned(), note, None, now)
                    .await?;
                Ok(format!("已添加 IP 白名单规则：{}（id={}）", rec.cidr, rec.id))
            }
            IpOpsAction::Block { cidr, note } => {
                let parsed = IpCidr::from_str(cidr.trim())
                    .map_err(|err| ServerError::invalid_input("cidr", format!("无效 CIDR：{err}")))?;
                let rec = store
                    .upsert_ip_rule(parsed.to_string(), "block".to_owned(), note, None, now)
                    .await?;
                Ok(format!("已添加 IP 黑名单规则：{}（id={}）", rec.cidr, rec.id))
            }
            IpOpsAction::List => {
                let rules = store.list_ip_rules(now).await?;
                if rules.is_empty() {
                    return Ok("当前无动态 IP 规则。".to_owned());
                }
                let mut lines = vec![format!("{:<22} {:<8} {}", "CIDR", "ACTION", "NOTE")];
                for r in rules {
                    lines.push(format!("{:<22} {:<8} {}", r.cidr, r.action, r.note));
                }
                Ok(lines.join("\n"))
            }
            IpOpsAction::Remove { id_or_cidr } => {
                let ok = store.delete_ip_rule(id_or_cidr.clone()).await?;
                if ok {
                    Ok(format!("已删除 IP 规则 `{id_or_cidr}`"))
                } else {
                    Err(ServerError::NotFound(format!("未找到 IP 规则 `{id_or_cidr}`")))
                }
            }
        },
        OpsCommand::Audit { action } => match action {
            AuditOpsAction::Verify => {
                let v = audit.verify_all();
                if v.valid {
                    Ok(format!(
                        "BLAKE3 安全审计链校验通过：共检查 {} 个文件，验证 {} 条记录完整未被篡改。",
                        v.files_checked, v.events_verified
                    ))
                } else {
                    Err(ServerError::Storage(format!(
                        "BLAKE3 安全审计链校验失败：{}",
                        v.first_error.unwrap_or_else(|| "未知篡改错误".to_owned())
                    )))
                }
            }
            AuditOpsAction::Analyze {
                days,
                ai_endpoint,
                ai_model,
                ai_api_key,
                output_html,
                output_md,
            } => {
                let verification = audit.verify_all();
                let events = audit.load_events_within_days(days.clamp(1, 90))?;
                let summary = evaluate_security_rules(&events, verification, days.clamp(1, 90));
                let ai_cfg = AiAuditModelConfig {
                    endpoint: ai_endpoint.or_else(|| config.ai_audit_endpoint.clone()),
                    model: ai_model.or_else(|| config.ai_audit_model.clone()),
                    api_key: ai_api_key.or_else(|| config.ai_audit_api_key.clone()),
                };
                let verdict = run_ai_security_triage(&summary, Some(&ai_cfg)).await;
                let md = render_audit_markdown(&summary, &verdict);
                if let Some(md_path) = output_md {
                    fs::write(&md_path, &md).map_err(|err| {
                        ServerError::Storage(format!("写入 Markdown 报告 `{}` 失败：{err}", md_path.display()))
                    })?;
                }
                if let Some(html_path) = output_html {
                    let html = render_audit_html(&summary, &verdict);
                    fs::write(&html_path, html).map_err(|err| {
                        ServerError::Storage(format!("写入 HTML 报告 `{}` 失败：{err}", html_path.display()))
                    })?;
                }
                Ok(md)
            }
        },
    }
}
