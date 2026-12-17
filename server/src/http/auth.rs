//! 账号认证 HTTP 处理函数：注册（open/closed/invite）、登录（含防爆破）、注销与当前用户信息。
//!
//! @author kongweiguang

use axum::{Json, extract::State, http::StatusCode};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::task;
use zeroize::Zeroizing;

use crate::{
    config::RegistrationMode,
    domain::{Username, validate_password},
    error::ServerError,
    http::{AppState, AuthenticatedSession, ClientIp},
    security::{constant_time_eq, hash_password, issue_bearer_token, verify_password},
};

/// 邀请码防爆破专用限流主体键；带独立命名空间前缀，与登录账号键严格物理隔离。
const INVITE_RATE_LIMIT_SUBJECT: &str = "invite:__invite__";
/// 非法格式登录用户名共用固定限流桶，既防跨命名空间投毒，也防超长随机用户名放大限流表内存。
const INVALID_LOGIN_RATE_LIMIT_SUBJECT: &str = "login:__invalid__";

/// 为合法登录用户名构造带命名空间前缀的限流主体键，避免与邀请码等非登录桶发生键碰撞。
fn login_rate_limit_subject(username: &Username) -> String {
    format!("login:{}", username.as_str())
}

/// 账号注册请求载荷。
#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub invite_code: Option<String>,
}

/// 账号登录请求载荷（支持可选 6 位 TOTP 2FA 动态码，完全向后兼容旧版客户端）。
#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub totp_code: Option<String>,
}

/// 登录与注册响应中的精简用户视图。
#[derive(Debug, Serialize)]
pub struct AuthUserView {
    pub id: String,
    pub username: String,
}

/// 登录与注册成功响应载荷。
#[derive(Debug, Serialize)]
pub struct AuthResponse {
    pub token: String,
    pub expires_at: String,
    pub user: AuthUserView,
}

/// `GET /api/v1/auth/me` 响应载荷。
///
/// 语义约定：`device_count` 统计名下受控主机（`role == 'host'`）数量，与默认 `GET /api/v1/devices`
/// 的 `devices` 条数一致；`controller_count` 统计名下主控端节点（`role == 'controller'`）数量。
#[derive(Debug, Serialize)]
pub struct MeResponse {
    pub id: String,
    pub username: String,
    pub device_count: u64,
    pub controller_count: u64,
}

/// 通用成功确认载荷。
#[derive(Debug, Serialize)]
pub struct StatusOkResponse {
    pub status: &'static str,
}

/// `POST /api/v1/auth/register`：校验注册模式、邀请码防爆破与单 IP 注册速率，Argon2id 哈希密码并签发 Token。
pub async fn register(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Json(payload): Json<RegisterRequest>,
) -> Result<(StatusCode, Json<AuthResponse>), ServerError> {
    let now = Utc::now();
    match state.config.registration_mode {
        RegistrationMode::Open => {
            state.register_limiter.check_allowed(&client_ip, now)?;
        }
        RegistrationMode::Closed => {
            state.audit.record(
                "register_denied",
                crate::ext::security_audit::AuditSeverity::Low,
                &client_ip,
                &payload.username,
                "/api/v1/auth/register",
                "deny",
                "服务器已关闭公网注册",
            );
            return Err(ServerError::Forbidden(
                "当前服务器已关闭新账号注册".to_owned(),
            ));
        }
        RegistrationMode::Invite => {
            state
                .rate_limiter
                .check_allowed(INVITE_RATE_LIMIT_SUBJECT, &client_ip, now)?;
            let expected = state.config.invite_code.as_deref().unwrap_or_default();
            let provided = payload.invite_code.as_deref().map(str::trim).unwrap_or("");
            if expected.is_empty() || !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
                state
                    .rate_limiter
                    .record_failure(INVITE_RATE_LIMIT_SUBJECT, &client_ip, now);
                state.audit.record(
                    "invite_probe_failed",
                    crate::ext::security_audit::AuditSeverity::Medium,
                    &client_ip,
                    &payload.username,
                    "/api/v1/auth/register",
                    "deny",
                    "注册邀请码无效或缺失",
                );
                return Err(ServerError::Forbidden("邀请码无效或缺失".to_owned()));
            }
            state
                .rate_limiter
                .record_success(INVITE_RATE_LIMIT_SUBJECT, &client_ip);
        }
    }

    let username = Username::parse(&payload.username)?;
    validate_password(&payload.password)?;

    // 先检查单 IP 窗口是否已满，再做轻量索引重名预检：正常用户遇到 409 重名改名不消耗每小时注册配额，
    // 只有即将进入昂贵 Argon2id 哈希与写库的有效新用户名才实际扣减单 IP 注册配额。
    state.register_limiter.check_allowed(&client_ip, now)?;
    if state
        .store
        .find_user_by_username(username.as_str().to_owned())
        .await?
        .is_some()
    {
        return Err(ServerError::Conflict("用户名已被占用".to_owned()));
    }

    // 在进入昂贵的 Argon2id 哈希线程池前扣除单 IP 窗口配额，阻断并发注册 CPU 洪泛与恶意灌库。
    state.register_limiter.check_and_record(&client_ip, now)?;

    let password_plain = Zeroizing::new(payload.password);
    let params = state.password_params;
    let phc_hash = task::spawn_blocking(move || hash_password(password_plain.as_str(), params))
        .await
        .map_err(|err| ServerError::Internal(format!("密码哈希后台任务异常：{err}")))??;

    let user = state
        .store
        .create_user(username.as_str().to_owned(), phc_hash.to_string(), now)
        .await?;

    let (token, token_hash) = issue_bearer_token()?;
    let session = state
        .store
        .create_session(user.id.clone(), token_hash, now, state.config.session_ttl)
        .await?;
    let _ = state
        .store
        .record_session_meta(session.id.clone(), client_ip.clone(), "password".to_owned(), now)
        .await;
    state.audit.record(
        "register_success",
        crate::ext::security_audit::AuditSeverity::Info,
        &client_ip,
        &user.username,
        "/api/v1/auth/register",
        "allow",
        "新账号注册并签发会话令牌",
    );

    Ok((
        StatusCode::CREATED,
        Json(AuthResponse {
            token: token.to_string(),
            expires_at: session.expires_at.to_rfc3339(),
            user: AuthUserView {
                id: user.id,
                username: user.username,
            },
        }),
    ))
}

/// `POST /api/v1/auth/login`：执行 `(username, client_ip)` 防爆破限流、Argon2id 核验并签发 Bearer Token。
pub async fn login(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Json(payload): Json<LoginRequest>,
) -> Result<Json<AuthResponse>, ServerError> {
    let now = Utc::now();
    let username = match Username::parse(&payload.username) {
        Ok(u) => u,
        Err(_) => {
            state
                .rate_limiter
                .check_allowed(INVALID_LOGIN_RATE_LIMIT_SUBJECT, &client_ip, now)?;
            state
                .rate_limiter
                .record_failure(INVALID_LOGIN_RATE_LIMIT_SUBJECT, &client_ip, now);
            return Err(ServerError::Unauthorized("用户名或密码错误".to_owned()));
        }
    };

    let subject = login_rate_limit_subject(&username);
    state
        .rate_limiter
        .check_allowed(&subject, &client_ip, now)?;

    let user_opt = state
        .store
        .find_user_by_username(username.as_str().to_owned())
        .await?;

    // 无论用户名是否存在均执行同等参数的 Argon2id 校验，消除 ~30ms 用户名枚举时序侧信道。
    let candidate_password = Zeroizing::new(payload.password);
    let target_hash = match &user_opt {
        Some(user) => user.password_hash.clone(),
        None => state.dummy_password_hash.as_ref().clone(),
    };
    let verified =
        task::spawn_blocking(move || verify_password(candidate_password.as_str(), &target_hash))
            .await
            .map_err(|err| ServerError::Internal(format!("密码校验后台任务异常：{err}")))??;

    let Some(user) = user_opt else {
        state.rate_limiter.record_failure(&subject, &client_ip, now);
        state.audit.record(
            "login_failed",
            crate::ext::security_audit::AuditSeverity::Medium,
            &client_ip,
            username.as_str(),
            "/api/v1/auth/login",
            "deny",
            "未知用户名或口令错误",
        );
        return Err(ServerError::Unauthorized("用户名或密码错误".to_owned()));
    };

    // 先核验口令正确性再检查禁用状态，避免未授权攻击者在不知密码的情况下枚举已禁用账号。
    if !verified {
        state.rate_limiter.record_failure(&subject, &client_ip, now);
        state.audit.record(
            "login_failed",
            crate::ext::security_audit::AuditSeverity::Medium,
            &client_ip,
            &user.username,
            "/api/v1/auth/login",
            "deny",
            "账号密码校验失败",
        );
        return Err(ServerError::Unauthorized("用户名或密码错误".to_owned()));
    }

    if user.disabled {
        state.rate_limiter.record_failure(&subject, &client_ip, now);
        state.audit.record(
            "login_disabled_account",
            crate::ext::security_audit::AuditSeverity::High,
            &client_ip,
            &user.username,
            "/api/v1/auth/login",
            "deny",
            "尝试登录已被禁用的账号",
        );
        return Err(ServerError::Unauthorized("账号已被禁用".to_owned()));
    }

    // 零信任 2FA 校验：已启用 TOTP 的账号必须携带有效 6 位动态码方可签发会话。
    let sec_profile = state
        .store
        .get_user_security_profile(user.id.clone())
        .await?;
    let mut auth_method = "password";
    if sec_profile.totp_enabled {
        let secret = sec_profile.totp_secret_b32.as_deref().unwrap_or_default();
        let candidate = payload.totp_code.as_deref().unwrap_or("");
        let unix_secs = now.timestamp().max(0) as u64;
        let totp_ok = !secret.is_empty()
            && crate::ext::totp::verify_totp_code(secret, candidate, unix_secs).unwrap_or(false);
        if !totp_ok {
            state.rate_limiter.record_failure(&subject, &client_ip, now);
            state.audit.record(
                "login_totp_failed",
                crate::ext::security_audit::AuditSeverity::Critical,
                &client_ip,
                &user.username,
                "/api/v1/auth/login",
                "deny",
                "主密码已通过但 TOTP 2FA 动态码缺失或校验失败",
            );
            return Err(ServerError::Unauthorized(
                "该账号已启用 2FA 双因素认证，请提供有效的 6 位 TOTP 验证码".to_owned(),
            ));
        }
        auth_method = "password+totp";
    }

    state.rate_limiter.record_success(&subject, &client_ip);
    let (token, token_hash) = issue_bearer_token()?;
    let session = state
        .store
        .create_session(user.id.clone(), token_hash, now, state.config.session_ttl)
        .await?;
    let _ = state
        .store
        .record_session_meta(
            session.id.clone(),
            client_ip.clone(),
            auth_method.to_owned(),
            now,
        )
        .await;
    state.audit.record(
        "login_success",
        crate::ext::security_audit::AuditSeverity::Info,
        &client_ip,
        &user.username,
        "/api/v1/auth/login",
        "allow",
        &format!("登录成功（auth_method={auth_method}）"),
    );

    Ok(Json(AuthResponse {
        token: token.to_string(),
        expires_at: session.expires_at.to_rfc3339(),
        user: AuthUserView {
            id: user.id,
            username: user.username,
        },
    }))
}

/// `POST /api/v1/auth/logout`：吊销当前请求携带的会话 Token。
pub async fn logout(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    auth: AuthenticatedSession,
) -> Result<Json<StatusOkResponse>, ServerError> {
    let _ = state
        .store
        .revoke_session(auth.session.token_hash, Utc::now())
        .await?;
    state.audit.record(
        "logout",
        crate::ext::security_audit::AuditSeverity::Info,
        &client_ip,
        &auth.user.username,
        &auth.session.id,
        "allow",
        "用户主动注销会话令牌",
    );
    Ok(Json(StatusOkResponse { status: "ok" }))
}

/// `GET /api/v1/auth/me`：返回当前登录账号信息及名下受控主机数与主控端节点数。
pub async fn me(
    State(state): State<AppState>,
    auth: AuthenticatedSession,
) -> Result<Json<MeResponse>, ServerError> {
    let Some((user, counts)) = state
        .store
        .get_user_with_device_counts(auth.user.id)
        .await?
    else {
        return Err(ServerError::Unauthorized(
            "当前会话所属用户不存在".to_owned(),
        ));
    };
    Ok(Json(MeResponse {
        id: user.id,
        username: user.username,
        device_count: counts.host_count,
        controller_count: counts.controller_count,
    }))
}
