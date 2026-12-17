//! 零信任管理员控制面 API、用户 TOTP 2FA 接口、AI 安全审计接口与内置轻量 `/admin/` Web 管理台。

use std::str::FromStr;

use axum::{
    Json,
    extract::{FromRequestParts, Path, State},
    http::{StatusCode, Uri, header::{AUTHORIZATION, CONTENT_TYPE}, request::Parts},
    response::{Html, IntoResponse, Redirect, Response},
};
use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{
    domain::{IpCidr, Username, validate_password},
    error::ServerError,
    ext::{
        account_store::{AdminSessionSummary, AdminUserSummary, IpRuleRecord, RevocationSummary},
        audit_ai::{AiAuditModelConfig, AiSecurityVerdict, run_ai_security_triage},
        audit_report::{render_audit_html, render_audit_markdown},
        audit_rules::{DeterministicAuditSummary, evaluate_security_rules},
        security_audit::{AuditChainVerification, AuditSeverity, SecurityAuditEvent},
        totp::{build_otpauth_uri, generate_totp_secret_b32, verify_totp_code},
    },
    http::{AppState, AuthenticatedSession, ClientIp, auth::StatusOkResponse},
    security::{constant_time_eq, hash_password},
};

/// 管理员请求守卫：支持通过 `X-Admin-Token`（配置 `--admin-api-token`）或具备 `is_admin = true` 的已登录管理员会话鉴权。
#[derive(Clone, Debug)]
pub struct AdminIdentity {
    pub actor: String,
}

impl FromRequestParts<AppState> for AdminIdentity {
    type Rejection = ServerError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        if let Some(expected) = state.config.admin_api_token.as_deref().filter(|s| !s.is_empty()) {
            let header_token = parts
                .headers
                .get("x-admin-token")
                .and_then(|v| v.to_str().ok())
                .or_else(|| {
                    parts
                        .headers
                        .get(AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| {
                            s.strip_prefix("Bearer ")
                                .or_else(|| s.strip_prefix("bearer "))
                        })
                })
                .map(str::trim)
                .unwrap_or("");
            if !header_token.is_empty()
                && constant_time_eq(header_token.as_bytes(), expected.as_bytes())
            {
                return Ok(Self {
                    actor: "admin-token".to_owned(),
                });
            }
        }

        let auth = AuthenticatedSession::from_request_parts(parts, state).await?;
        let profile = state
            .store
            .get_user_security_profile(auth.user.id.clone())
            .await?;
        if !profile.is_admin {
            return Err(ServerError::Forbidden(
                "仅服务器管理员可执行该运维操作".to_owned(),
            ));
        }
        Ok(Self {
            actor: auth.user.username,
        })
    }
}

// ==================== 用户 TOTP 2FA 自助接口 ====================

#[derive(Serialize)]
pub struct TotpSetupResponse {
    pub secret_base32: String,
    pub otpauth_uri: String,
    pub period_secs: u64,
    pub digits: u32,
}

#[derive(Deserialize)]
pub struct TotpCodeRequest {
    pub code: String,
}

/// `POST /api/v1/auth/totp/setup`：为当前登录用户生成待确认的 TOTP Base32 密钥与扫码 URI。
pub async fn totp_setup(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    auth: AuthenticatedSession,
) -> Result<Json<TotpSetupResponse>, ServerError> {
    let secret = generate_totp_secret_b32()?;
    let uri = build_otpauth_uri("nnDesk-Pro", &auth.user.username, &secret);
    state
        .store
        .store_pending_totp_secret(auth.user.id.clone(), secret.clone(), Utc::now())
        .await?;
    state.audit.record(
        "totp_setup_initiated",
        AuditSeverity::Info,
        &client_ip,
        &auth.user.username,
        &auth.user.username,
        "allow",
        "已生成待确认 TOTP 2FA 密钥",
    );
    Ok(Json(TotpSetupResponse {
        secret_base32: secret,
        otpauth_uri: uri,
        period_secs: crate::ext::totp::TOTP_PERIOD_SECS,
        digits: crate::ext::totp::TOTP_DIGITS,
    }))
}

/// `POST /api/v1/auth/totp/confirm`：校验首个 6 位动态码并正式激活该账号的 2FA 双因素认证。
pub async fn totp_confirm(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    auth: AuthenticatedSession,
    Json(req): Json<TotpCodeRequest>,
) -> Result<Json<StatusOkResponse>, ServerError> {
    let profile = state
        .store
        .get_user_security_profile(auth.user.id.clone())
        .await?;
    let Some(secret) = profile.totp_secret_b32.as_deref() else {
        return Err(ServerError::invalid_input(
            "totp",
            "尚未初始化 TOTP 密钥，请先调用 /api/v1/auth/totp/setup",
        ));
    };
    let unix_secs = Utc::now().timestamp().max(0) as u64;
    if !verify_totp_code(secret, &req.code, unix_secs)? {
        return Err(ServerError::Unauthorized(
            "6 位 TOTP 验证码错误或已过期，请核对手机认证器时间".to_owned(),
        ));
    }
    state
        .store
        .enable_user_totp(auth.user.id.clone(), Utc::now())
        .await?;
    state.audit.record(
        "totp_enabled",
        AuditSeverity::Info,
        &client_ip,
        &auth.user.username,
        &auth.user.username,
        "allow",
        "用户已启用 TOTP 2FA 双因素认证",
    );
    Ok(Json(StatusOkResponse { status: "ok" }))
}

/// `POST /api/v1/auth/totp/disable`：核验当前有效动态码后关闭当前用户的 2FA。
pub async fn totp_disable(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    auth: AuthenticatedSession,
    Json(req): Json<TotpCodeRequest>,
) -> Result<Json<StatusOkResponse>, ServerError> {
    let profile = state
        .store
        .get_user_security_profile(auth.user.id.clone())
        .await?;
    if !profile.totp_enabled {
        return Ok(Json(StatusOkResponse { status: "ok" }));
    }
    let Some(secret) = profile.totp_secret_b32.as_deref() else {
        return Err(ServerError::Internal("TOTP 状态不一致".to_owned()));
    };
    let unix_secs = Utc::now().timestamp().max(0) as u64;
    if !verify_totp_code(secret, &req.code, unix_secs)? {
        return Err(ServerError::Unauthorized("当前 6 位 TOTP 验证码无效".to_owned()));
    }
    state
        .store
        .disable_user_totp(auth.user.id.clone(), Utc::now())
        .await?;
    state.audit.record(
        "totp_disabled",
        AuditSeverity::Medium,
        &client_ip,
        &auth.user.username,
        &auth.user.username,
        "allow",
        "用户已自助关闭 TOTP 2FA 双因素认证",
    );
    Ok(Json(StatusOkResponse { status: "ok" }))
}

// ==================== 管理员账号 / 会话 / IP 规则 / 安全审计接口 ====================

#[derive(Serialize)]
pub struct AdminUsersListResponse {
    pub users: Vec<AdminUserSummary>,
}

#[derive(Deserialize)]
pub struct AdminCreateUserRequest {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub is_admin: bool,
}

#[derive(Deserialize)]
pub struct AdminResetPasswordRequest {
    pub password: String,
}

#[derive(Serialize)]
pub struct AdminUserActionResponse {
    pub status: &'static str,
    pub username: String,
    pub revocation: RevocationSummary,
}

/// `GET /api/v1/admin/users`：列出全服账号与安全状态。
pub async fn admin_list_users(
    State(state): State<AppState>,
    _admin: AdminIdentity,
) -> Result<Json<AdminUsersListResponse>, ServerError> {
    let users = state.store.list_users_admin(Utc::now()).await?;
    Ok(Json(AdminUsersListResponse { users }))
}

/// `POST /api/v1/admin/users`：管理员直接开号（即使公网 `registration_mode = closed` 也可开号）。
pub async fn admin_create_user(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    admin: AdminIdentity,
    Json(req): Json<AdminCreateUserRequest>,
) -> Result<(StatusCode, Json<AdminUserSummary>), ServerError> {
    let username = Username::parse(&req.username)?;
    validate_password(&req.password)?;
    let password_plain = Zeroizing::new(req.password);
    let params = state.password_params;
    let phc = tokio::task::spawn_blocking(move || hash_password(password_plain.as_str(), params))
        .await
        .map_err(|err| ServerError::Internal(format!("管理员建号哈希任务异常：{err}")))??;
    let now = Utc::now();
    let user = state
        .store
        .create_user(username.as_str().to_owned(), phc.to_string(), now)
        .await?;
    if req.is_admin {
        state
            .store
            .set_user_admin(user.id.clone(), true, now)
            .await?;
    }
    state.audit.record(
        "admin_user_create",
        AuditSeverity::Info,
        &client_ip,
        &admin.actor,
        &user.username,
        "allow",
        &format!("管理员创建账号（is_admin={}）", req.is_admin),
    );
    Ok((
        StatusCode::CREATED,
        Json(AdminUserSummary {
            id: user.id,
            username: user.username,
            disabled: false,
            is_admin: req.is_admin,
            totp_enabled: false,
            oidc_issuer: None,
            oidc_subject: None,
            active_sessions: 0,
            device_count: 0,
            created_at: user.created_at.to_rfc3339(),
        }),
    ))
}

/// `POST /api/v1/admin/users/{username}/disable`：禁用账号并实时吊销全部会话与临时协助链接。
pub async fn admin_disable_user(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    admin: AdminIdentity,
    Path(username): Path<String>,
) -> Result<Json<AdminUserActionResponse>, ServerError> {
    let uname = Username::parse(&username)?;
    let (user, revocation) = state
        .store
        .set_user_disabled_by_username(uname.as_str().to_owned(), true, Utc::now())
        .await?;
    state.audit.record(
        "admin_user_disable",
        AuditSeverity::Medium,
        &client_ip,
        &admin.actor,
        &user.username,
        "allow",
        &format!(
            "管理员禁用账号并实时吊销 {} 条会话、{} 条协助链接",
            revocation.revoked_sessions, revocation.revoked_assist_links
        ),
    );
    Ok(Json(AdminUserActionResponse {
        status: "ok",
        username: user.username,
        revocation,
    }))
}

/// `POST /api/v1/admin/users/{username}/enable`：重新启用账号。
pub async fn admin_enable_user(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    admin: AdminIdentity,
    Path(username): Path<String>,
) -> Result<Json<AdminUserActionResponse>, ServerError> {
    let uname = Username::parse(&username)?;
    let (user, revocation) = state
        .store
        .set_user_disabled_by_username(uname.as_str().to_owned(), false, Utc::now())
        .await?;
    state.audit.record(
        "admin_user_enable",
        AuditSeverity::Info,
        &client_ip,
        &admin.actor,
        &user.username,
        "allow",
        "管理员重新启用账号",
    );
    Ok(Json(AdminUserActionResponse {
        status: "ok",
        username: user.username,
        revocation,
    }))
}

/// `POST /api/v1/admin/users/{username}/reset-password`：重置用户密码并立即踢出全部旧会话。
pub async fn admin_reset_password(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    admin: AdminIdentity,
    Path(username): Path<String>,
    Json(req): Json<AdminResetPasswordRequest>,
) -> Result<Json<AdminUserActionResponse>, ServerError> {
    let uname = Username::parse(&username)?;
    validate_password(&req.password)?;
    let plain = Zeroizing::new(req.password);
    let params = state.password_params;
    let phc = tokio::task::spawn_blocking(move || hash_password(plain.as_str(), params))
        .await
        .map_err(|err| ServerError::Internal(format!("重置密码哈希任务异常：{err}")))??;
    let (user, revocation) = state
        .store
        .reset_user_password_by_username(uname.as_str().to_owned(), phc.to_string(), Utc::now())
        .await?;
    state.audit.record(
        "admin_password_reset",
        AuditSeverity::Medium,
        &client_ip,
        &admin.actor,
        &user.username,
        "allow",
        &format!(
            "管理员重置密码并立即吊销 {} 条历史会话",
            revocation.revoked_sessions
        ),
    );
    Ok(Json(AdminUserActionResponse {
        status: "ok",
        username: user.username,
        revocation,
    }))
}

/// `POST /api/v1/admin/users/{username}/revoke-sessions`：一键强制踢下线该用户全部设备会话与协助链接。
pub async fn admin_revoke_user_sessions(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    admin: AdminIdentity,
    Path(username): Path<String>,
) -> Result<Json<AdminUserActionResponse>, ServerError> {
    let uname = Username::parse(&username)?;
    let (_, revocation) = state
        .store
        .revoke_all_user_sessions_by_username(uname.as_str().to_owned(), Utc::now())
        .await?;
    state.audit.record(
        "admin_revoke_sessions",
        AuditSeverity::Medium,
        &client_ip,
        &admin.actor,
        uname.as_str(),
        "allow",
        &format!(
            "管理员强制踢下线：吊销 {} 条会话、{} 条协助链接",
            revocation.revoked_sessions, revocation.revoked_assist_links
        ),
    );
    Ok(Json(AdminUserActionResponse {
        status: "ok",
        username: uname.as_str().to_owned(),
        revocation,
    }))
}

/// `POST /api/v1/admin/users/{username}/disable-totp`：管理员应急解绑用户丢失的 TOTP 2FA。
pub async fn admin_disable_user_totp(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    admin: AdminIdentity,
    Path(username): Path<String>,
) -> Result<Json<StatusOkResponse>, ServerError> {
    let uname = Username::parse(&username)?;
    let Some(user) = state
        .store
        .find_user_by_username(uname.as_str().to_owned())
        .await?
    else {
        return Err(ServerError::NotFound(format!("未找到用户 `{}`", uname.as_str())));
    };
    state
        .store
        .disable_user_totp(user.id, Utc::now())
        .await?;
    state.audit.record(
        "admin_totp_reset",
        AuditSeverity::Medium,
        &client_ip,
        &admin.actor,
        &user.username,
        "allow",
        "管理员应急重置该用户的 TOTP 2FA",
    );
    Ok(Json(StatusOkResponse { status: "ok" }))
}

#[derive(Serialize)]
pub struct AdminSessionsListResponse {
    pub sessions: Vec<AdminSessionSummary>,
    pub active_relay_tunnels: u64,
    pub active_relay_ips: usize,
}

/// `GET /api/v1/admin/sessions`：查看全服活跃会话及实时中继并发统计。
pub async fn admin_list_sessions(
    State(state): State<AppState>,
    _admin: AdminIdentity,
) -> Result<Json<AdminSessionsListResponse>, ServerError> {
    let sessions = state.store.list_active_sessions_admin(Utc::now()).await?;
    let (active_relay_tunnels, active_relay_ips) = state.access_guard.relay_concurrency_stats();
    Ok(Json(AdminSessionsListResponse {
        sessions,
        active_relay_tunnels,
        active_relay_ips,
    }))
}

/// `DELETE /api/v1/admin/sessions/{session_id}`：精确踢出单条在线会话。
pub async fn admin_revoke_single_session(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    admin: AdminIdentity,
    Path(session_id): Path<String>,
) -> Result<Json<StatusOkResponse>, ServerError> {
    let revoked = state
        .store
        .revoke_session_by_id(session_id.clone(), Utc::now())
        .await?;
    if !revoked {
        return Err(ServerError::NotFound("指定会话不存在或已吊销".to_owned()));
    }
    state.audit.record(
        "admin_kick_session",
        AuditSeverity::Info,
        &client_ip,
        &admin.actor,
        &session_id,
        "allow",
        "管理员精确踢出单条会话",
    );
    Ok(Json(StatusOkResponse { status: "ok" }))
}

#[derive(Serialize)]
pub struct IpRulesListResponse {
    pub rules: Vec<IpRuleRecord>,
}

#[derive(Deserialize)]
pub struct UpsertIpRuleRequest {
    pub cidr: String,
    pub action: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub ttl_secs: Option<u64>,
}

/// `GET /api/v1/admin/ip-rules`：列出当前所有生效的动态 CIDR IP 白/黑名单规则。
pub async fn admin_list_ip_rules(
    State(state): State<AppState>,
    _admin: AdminIdentity,
) -> Result<Json<IpRulesListResponse>, ServerError> {
    let rules = state.store.list_ip_rules(Utc::now()).await?;
    Ok(Json(IpRulesListResponse { rules }))
}

/// `POST /api/v1/admin/ip-rules`：新增或更新动态 CIDR IP 规则并立即热刷新内存守卫。
pub async fn admin_upsert_ip_rule(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    admin: AdminIdentity,
    Json(req): Json<UpsertIpRuleRequest>,
) -> Result<(StatusCode, Json<IpRuleRecord>), ServerError> {
    let normalized_cidr = IpCidr::from_str(req.cidr.trim())
        .map_err(|err| ServerError::invalid_input("cidr", format!("无效的 IP 或 CIDR：{err}")))?;
    let action = match req.action.trim().to_ascii_lowercase().as_str() {
        "allow" => "allow".to_owned(),
        "block" | "deny" => "block".to_owned(),
        other => {
            return Err(ServerError::invalid_input(
                "action",
                format!("不支持的规则动作 `{other}`，仅支持 allow / block"),
            ));
        }
    };
    let now = Utc::now();
    let expires_at = req
        .ttl_secs
        .filter(|&s| s > 0)
        .map(|s| now + Duration::seconds(s.min(365 * 86_400) as i64));
    let record = state
        .store
        .upsert_ip_rule(
            normalized_cidr.to_string(),
            action.clone(),
            req.note.chars().take(128).collect(),
            expires_at,
            now,
        )
        .await?;
    let all = state.store.list_ip_rules(now).await?;
    state.access_guard.refresh_dynamic_rules(&all);
    state.audit.record(
        "admin_ip_rule_upsert",
        AuditSeverity::Medium,
        &client_ip,
        &admin.actor,
        &record.cidr,
        "allow",
        &format!("管理员配置 IP 规则 action={action}"),
    );
    Ok((StatusCode::CREATED, Json(record)))
}

/// `DELETE /api/v1/admin/ip-rules/{id}`：删除动态 CIDR 规则并立即热刷新内存守卫。
pub async fn admin_delete_ip_rule(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    admin: AdminIdentity,
    Path(id): Path<String>,
) -> Result<Json<StatusOkResponse>, ServerError> {
    let deleted = state.store.delete_ip_rule(id.clone()).await?;
    if !deleted {
        return Err(ServerError::NotFound("未找到指定的 IP 规则".to_owned()));
    }
    let all = state.store.list_ip_rules(Utc::now()).await?;
    state.access_guard.refresh_dynamic_rules(&all);
    state.audit.record(
        "admin_ip_rule_delete",
        AuditSeverity::Info,
        &client_ip,
        &admin.actor,
        &id,
        "allow",
        "管理员删除动态 IP 规则",
    );
    Ok(Json(StatusOkResponse { status: "ok" }))
}

// ==================== 服务端安全审计与 AI 研判接口 ====================

#[derive(Deserialize)]
pub struct AuditEventsQuery {
    #[serde(default = "default_audit_days")]
    pub days: u32,
    #[serde(default = "default_audit_limit")]
    pub limit: usize,
}

fn default_audit_days() -> u32 {
    7
}

fn default_audit_limit() -> usize {
    100
}

#[derive(Serialize)]
pub struct AuditEventsResponse {
    pub chain_verification: AuditChainVerification,
    pub total_in_window: usize,
    pub events: Vec<SecurityAuditEvent>,
}

/// `GET /api/v1/admin/audit/events`：返回 BLAKE3 链完整性核验结果与最近脱敏安全事件。
pub async fn admin_audit_events(
    State(state): State<AppState>,
    _admin: AdminIdentity,
    uri: Uri,
) -> Result<Json<AuditEventsResponse>, ServerError> {
    let mut days = default_audit_days();
    let mut limit = default_audit_limit();
    if let Some(q) = uri.query() {
        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
            match k.as_ref() {
                "days" => {
                    if let Ok(parsed) = v.parse::<u32>() {
                        days = parsed;
                    }
                }
                "limit" => {
                    if let Ok(parsed) = v.parse::<usize>() {
                        limit = parsed;
                    }
                }
                _ => {}
            }
        }
    }
    let days = days.clamp(1, 90);
    let limit = limit.clamp(1, 1000);
    let audit = state.audit.clone();
    let (verification, mut events) = tokio::task::spawn_blocking(move || {
        let verification = audit.verify_all();
        let events = audit.load_events_within_days(days)?;
        Ok::<_, ServerError>((verification, events))
    })
    .await
    .map_err(|err| ServerError::Internal(format!("读取安全审计日志任务异常：{err}")))??;
    let total_in_window = events.len();
    if events.len() > limit {
        events = events.split_off(events.len() - limit);
    }
    events.reverse();
    Ok(Json(AuditEventsResponse {
        chain_verification: verification,
        total_in_window,
        events,
    }))
}

#[derive(Deserialize, Default)]
pub struct AuditAnalyzeRequest {
    #[serde(default = "default_audit_days")]
    pub days: u32,
    #[serde(default)]
    pub ai_endpoint: Option<String>,
    #[serde(default)]
    pub ai_model: Option<String>,
    #[serde(default)]
    pub ai_api_key: Option<String>,
    #[serde(default)]
    pub include_html: bool,
}

#[derive(Serialize)]
pub struct AuditAnalyzeResponse {
    pub summary: DeterministicAuditSummary,
    pub verdict: AiSecurityVerdict,
    pub markdown_report: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html_report: Option<String>,
}

/// `POST /api/v1/admin/audit/analyze`：一键执行「BLAKE3 核验 → 确定性规则计算 → AI 5 步研判 → 生成报告」。
pub async fn admin_audit_analyze(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    admin: AdminIdentity,
    Json(req): Json<AuditAnalyzeRequest>,
) -> Result<Json<AuditAnalyzeResponse>, ServerError> {
    let days = req.days.clamp(1, 90);
    let audit = state.audit.clone();
    let (verification, events) = tokio::task::spawn_blocking(move || {
        let verification = audit.verify_all();
        let events = audit.load_events_within_days(days)?;
        Ok::<_, ServerError>((verification, events))
    })
    .await
    .map_err(|err| ServerError::Internal(format!("执行安全审计分析任务异常：{err}")))??;

    let summary = evaluate_security_rules(&events, verification, days);
    let ai_cfg = AiAuditModelConfig {
        endpoint: req.ai_endpoint.or_else(|| state.config.ai_audit_endpoint.clone()),
        model: req.ai_model.or_else(|| state.config.ai_audit_model.clone()),
        api_key: req.ai_api_key.or_else(|| state.config.ai_audit_api_key.clone()),
    };
    let verdict = run_ai_security_triage(&summary, Some(&ai_cfg)).await;
    let markdown_report = render_audit_markdown(&summary, &verdict);
    let html_report = req
        .include_html
        .then(|| render_audit_html(&summary, &verdict));

    state.audit.record(
        "admin_audit_analyze",
        AuditSeverity::Info,
        &client_ip,
        &admin.actor,
        "audit",
        "allow",
        &format!(
            "完成安全审计研判（窗口 {} 天，告警 {} 条，风险={}，模式={}）",
            days,
            summary.findings.len(),
            verdict.overall_risk,
            verdict.mode
        ),
    );

    Ok(Json(AuditAnalyzeResponse {
        summary,
        verdict,
        markdown_report,
        html_report,
    }))
}

/// `GET /admin` 重定向至 `/admin/`。
pub async fn redirect_admin_root() -> Redirect {
    Redirect::permanent("/admin/")
}

/// `GET /admin/`：提供零外部 CDN、开箱即用的轻量零信任账号管理与 AI 安全审计控制台单页。
pub async fn serve_admin_console() -> Response {
    let mut resp = Html(ADMIN_CONSOLE_HTML).into_response();
    resp.headers_mut().insert(
        CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/html; charset=utf-8"),
    );
    resp
}

const ADMIN_CONSOLE_HTML: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>nnDesk-Pro 零信任账号与 AI 安全审计控制台</title>
<style>
body{font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif;background:#0f172a;color:#e2e8f0;margin:0;padding:24px}
.wrap{max-width:1160px;margin:0 auto}
.card{background:#1e293b;border:1px solid #334155;border-radius:12px;padding:18px;margin-bottom:18px}
h1,h2{margin-top:0} input,select,button{padding:8px 12px;border-radius:8px;border:1px solid #475569;background:#0f172a;color:#f8fafc;margin-right:6px;margin-bottom:6px}
button{background:#2563eb;border-color:#2563eb;cursor:pointer;font-weight:600} button.danger{background:#dc2626;border-color:#dc2626}
button.secondary{background:#334155;border-color:#475569}
table{width:100%;border-collapse:collapse;font-size:13px;margin-top:10px} th,td{text-align:left;padding:8px 10px;border-bottom:1px solid #334155}
pre{background:#020617;padding:14px;border-radius:8px;overflow:auto;max-height:420px;font-size:12px;white-space:pre-wrap}
.row{display:flex;flex-wrap:wrap;gap:8px;align-items:center}
.tag{display:inline-block;padding:2px 8px;border-radius:999px;font-size:11px;background:#334155}
.tag.ok{background:#065f46;color:#a7f3d0} .tag.bad{background:#7f1d1d;color:#fecaca}
</style>
</head>
<body>
<div class="wrap">
  <h1>nnDesk-Pro 零信任账号与 AI 安全审计控制台</h1>
  <div class="card">
    <h2>1. 管理员认证（支持管理员 Token 或管理员账号 Bearer Token）</h2>
    <div class="row">
      <input id="tok" type="password" placeholder="输入 X-Admin-Token 或管理员 Bearer Token" style="min-width:340px">
      <button onclick="refreshAll()">连接并加载全部状态</button>
      <span id="status" class="tag">待连接</span>
    </div>
  </div>
  <div class="card">
    <h2>2. 账号管理（关停开放注册后在此开号、禁用、一键踢下线）</h2>
    <div class="row">
      <input id="nu" placeholder="用户名 (3-32位)">
      <input id="np" type="password" placeholder="密码 (>=8位)">
      <label><input id="na" type="checkbox"> 管理员</label>
      <button onclick="createUser()">创建账号</button>
    </div>
    <table><thead><tr><th>用户名</th><th>角色</th><th>状态</th><th>2FA</th><th>外部IAM</th><th>在线会话</th><th>操作</th></tr></thead><tbody id="usersTbody"></tbody></table>
  </div>
  <div class="card">
    <h2>3. CIDR IP 白/黑名单规则（实时生效）</h2>
    <div class="row">
      <input id="cidr" placeholder="如 1.2.3.4/32 或 10.0.0.0/8">
      <select id="act"><option value="block">拉黑 (block)</option><option value="allow">白名单 (allow)</option></select>
      <input id="note" placeholder="备注">
      <button onclick="addIp()">添加规则</button>
    </div>
    <table><thead><tr><th>CIDR</th><th>策略</th><th>备注</th><th>创建时间</th><th>操作</th></tr></thead><tbody id="ipTbody"></tbody></table>
  </div>
  <div class="card">
    <h2>4. 「确定性规则 + AI 五步研判」服务器安全审计</h2>
    <div class="row">
      <input id="days" type="number" value="7" min="1" max="90" style="width:72px"> 天
      <button onclick="runAudit(false)">执行安全审计研判</button>
      <button class="secondary" onclick="runAudit(true)">导出可视化 HTML 审计报告</button>
    </div>
    <pre id="auditOut">点击上方按钮运行 BLAKE3 审计链校验 + 确定性规则引擎 + AI 五步安全研判...</pre>
  </div>
</div>
<script>
const h = () => ({ 'Content-Type': 'application/json', 'X-Admin-Token': document.getElementById('tok').value.trim(), 'Authorization': 'Bearer ' + document.getElementById('tok').value.trim() });
async function api(path, opt={}) {
  const r = await fetch(path, { ...opt, headers: { ...h(), ...(opt.headers||{}) } });
  const j = await r.json().catch(()=>({}));
  if (!r.ok) throw new Error((j.error && j.error.message) || ('HTTP ' + r.status));
  return j;
}
async function refreshAll() {
  try {
    const [u, ip] = await Promise.all([api('/api/v1/admin/users'), api('/api/v1/admin/ip-rules')]);
    document.getElementById('status').textContent = '已连接'; document.getElementById('status').className = 'tag ok';
    document.getElementById('usersTbody').innerHTML = u.users.map(x => `<tr>
      <td><b>${x.username}</b></td><td>${x.is_admin?'管理员':'普通'}</td>
      <td>${x.disabled?'<span class="tag bad">已禁用</span>':'<span class="tag ok">正常</span>'}</td>
      <td>${x.totp_enabled?'已开':'未开'}</td><td>${x.oidc_subject?'OIDC':'本地'}</td><td>${x.active_sessions}</td>
      <td>
        <button class="secondary" onclick="actUser('${x.username}','revoke-sessions')">踢下线</button>
        <button class="${x.disabled?'':'danger'}" onclick="actUser('${x.username}','${x.disabled?'enable':'disable'}')">${x.disabled?'启用':'禁用'}</button>
      </td></tr>`).join('');
    document.getElementById('ipTbody').innerHTML = ip.rules.map(r => `<tr>
      <td><code>${r.cidr}</code></td><td>${r.action}</td><td>${r.note||''}</td><td>${r.created_at}</td>
      <td><button class="danger" onclick="delIp('${r.id}')">删除</button></td></tr>`).join('');
  } catch(e) { document.getElementById('status').textContent = e.message; document.getElementById('status').className = 'tag bad'; }
}
async function createUser() {
  try { await api('/api/v1/admin/users', { method:'POST', body: JSON.stringify({ username:nu.value, password:np.value, is_admin:na.checked }) }); nu.value=''; np.value=''; refreshAll(); }
  catch(e) { alert(e.message); }
}
async function actUser(u, action) {
  try { await api(`/api/v1/admin/users/${encodeURIComponent(u)}/${action}`, { method:'POST' }); refreshAll(); } catch(e) { alert(e.message); }
}
async function addIp() {
  try { await api('/api/v1/admin/ip-rules', { method:'POST', body: JSON.stringify({ cidr:cidr.value, action:act.value, note:note.value }) }); cidr.value=''; note.value=''; refreshAll(); }
  catch(e) { alert(e.message); }
}
async function delIp(id) {
  try { await api(`/api/v1/admin/ip-rules/${encodeURIComponent(id)}`, { method:'DELETE' }); refreshAll(); } catch(e) { alert(e.message); }
}
async function runAudit(downloadHtml) {
  auditOut.textContent = '正在核验 BLAKE3 链并执行确定性规则 + AI 五步安全研判...';
  try {
    const res = await api('/api/v1/admin/audit/analyze', { method:'POST', body: JSON.stringify({ days: Number(days.value)||7, include_html: downloadHtml }) });
    auditOut.textContent = res.markdown_report;
    if (downloadHtml && res.html_report) {
      const blob = new Blob([res.html_report], { type:'text/html;charset=utf-8' });
      const a = document.createElement('a'); a.href = URL.createObjectURL(blob); a.download = 'nndesk-security-audit-report.html'; a.click();
    }
  } catch(e) { auditOut.textContent = '审计失败：' + e.message; }
}
</script>
</body></html>"#;
