//! 一次性限时临时协助链接（`POST /api/v1/assist-links` & `GET /api/v1/assist-links/{code}`）。
//!
//! 场景：远程协助同事/客户/家人时，无需对方注册账号，生成一条带有效期与次数上限的一次性链接
//! （如 `/web/?assist=<code>`），可精确限定 `view_only` 或 `full_control` 权限，用完或过期立即失效。

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::{
    error::ServerError,
    http::{AppState, AuthenticatedSession, ClientIp},
};

const MIN_TTL_SECS: u64 = 60;
const MAX_TTL_SECS: u64 = 24 * 3600;
const MAX_STORED_LINKS: usize = 2_048;

/// 内存兼容占位（真实数据已持久化至 SQLite `assist_links` 表，重启不丢失）。
#[derive(Default)]
pub struct AssistLinkStore;

impl AssistLinkStore {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
pub struct CreateAssistLinkRequest {
    pub device_name: String,
    pub ticket: String,
    #[serde(default = "default_access_mode")]
    pub access_mode: String,
    #[serde(default = "default_ttl_secs")]
    pub ttl_secs: u64,
    #[serde(default = "default_max_uses")]
    pub max_uses: u32,
}

fn default_access_mode() -> String {
    "view_only".to_owned()
}

fn default_ttl_secs() -> u64 {
    600
}

fn default_max_uses() -> u32 {
    1
}

#[derive(Serialize)]
pub struct CreateAssistLinkResponse {
    pub code: String,
    pub share_path: String,
    pub access_mode: String,
    pub remaining_uses: u32,
    pub expires_at: String,
    /// 主控端专用信令令牌（仅创建者可见，绑定 host 角色）。
    pub host_signal_token: String,
    /// 观看端专用信令令牌（随核销响应下发给浏览器，绑定 viewer 角色）。
    pub viewer_signal_token: String,
}

#[derive(Serialize)]
pub struct RedeemAssistLinkResponse {
    pub code: String,
    pub owner_user_id: String,
    pub device_name: String,
    pub ticket: String,
    pub access_mode: String,
    pub remaining_uses: u32,
    pub expires_at: String,
    /// 浏览器观看端信令令牌（用于后续 `/api/v1/webrtc/signal/{room}` 绑定角色与房间）。
    pub viewer_signal_token: Option<String>,
}

/// `POST /api/v1/assist-links`：已登录用户签发限时、限次临时协助链接。
pub async fn create_assist_link(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    auth: AuthenticatedSession,
    Json(req): Json<CreateAssistLinkRequest>,
) -> Result<(StatusCode, Json<CreateAssistLinkResponse>), ServerError> {
    let device_name = req.device_name.trim().to_owned();
    let ticket = req.ticket.trim().to_owned();
    if device_name.is_empty() || device_name.len() > 128 {
        return Err(ServerError::invalid_input(
            "device_name",
            "device_name 不能为空且不超过 128 字符",
        ));
    }
    if ticket.is_empty() || ticket.len() > 2048 {
        return Err(ServerError::invalid_input(
            "ticket",
            "ticket 不能为空且不超过 2048 字符",
        ));
    }
    let access_mode = match req.access_mode.as_str() {
        "view_only" | "full_control" => req.access_mode,
        other => {
            return Err(ServerError::invalid_input(
                "access_mode",
                format!("无效的 access_mode `{other}`，仅支持 view_only / full_control"),
            ));
        }
    };
    let ttl_secs = req.ttl_secs.clamp(MIN_TTL_SECS, MAX_TTL_SECS);
    let max_uses = req.max_uses.clamp(1, 10);

    let now = Utc::now();
    let expires_at = now + Duration::seconds(ttl_secs as i64);
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes)
        .map_err(|err| ServerError::Internal(format!("生成临时协助随机码失败：{err}")))?;
    let mut code = String::with_capacity(24);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut code, "{b:02x}");
    }
    let host_signal_token = random_hex_256()
        .map_err(|err| ServerError::Internal(format!("生成主控信令令牌失败：{err}")))?;
    let viewer_signal_token = random_hex_256()
        .map_err(|err| ServerError::Internal(format!("生成观看信令令牌失败：{err}")))?;
    state
        .store
        .create_assist_link(crate::storage::NewAssistLinkRow {
            code: code.clone(),
            owner_user_id: auth.user.id,
            device_name,
            ticket,
            access_mode: access_mode.clone(),
            remaining_uses: max_uses,
            expires_at,
            now,
            max_stored: MAX_STORED_LINKS,
            host_signal_token: host_signal_token.clone(),
            viewer_signal_token: viewer_signal_token.clone(),
        })
        .await?;
    state.audit.record(
        "assist_link_create",
        crate::ext::security_audit::AuditSeverity::Info,
        &client_ip,
        &auth.user.username,
        &code,
        "allow",
        &format!("签发临时协助链接（mode={access_mode}，max_uses={max_uses}）"),
    );
    let share_path = format!("/web/?assist={code}");
    Ok((
        StatusCode::CREATED,
        Json(CreateAssistLinkResponse {
            code,
            share_path,
            access_mode,
            remaining_uses: max_uses,
            expires_at: expires_at.to_rfc3339(),
            host_signal_token,
            viewer_signal_token,
        }),
    ))
}

/// `GET /api/v1/assist-links/{code}`：核销并消费一次临时协助链接（用尽即焚，SQLite 持久化防重启丢失）。
pub async fn redeem_assist_link(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Path(code): Path<String>,
) -> Result<Json<RedeemAssistLinkResponse>, ServerError> {
    let trimmed = code.trim();
    if trimmed.len() != 24 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        state.audit.record(
            "assist_link_redeem_failed",
            crate::ext::security_audit::AuditSeverity::Low,
            &client_ip,
            "anonymous",
            "/api/v1/assist-links",
            "deny",
            "临时协助链接格式无效",
        );
        return Err(ServerError::NotFound(
            "临时协助链接格式无效或已失效".to_owned(),
        ));
    }
    let Some((owner_user_id, device_name, ticket, access_mode, remaining_uses, expires_at)) = state
        .store
        .redeem_assist_link(trimmed.to_owned(), Utc::now())
        .await?
    else {
        state.audit.record(
            "assist_link_redeem_failed",
            crate::ext::security_audit::AuditSeverity::Medium,
            &client_ip,
            "anonymous",
            "/api/v1/assist-links",
            "deny",
            "尝试核销不存在或已失效的临时协助码",
        );
        return Err(ServerError::NotFound(
            "临时协助链接不存在、已过期或已使用完毕".to_owned(),
        ));
    };
    let viewer_signal_token = state
        .store
        .assist_room_signal_tokens(trimmed.to_owned(), Utc::now())
        .await?
        .map(|(_, viewer)| viewer);
    Ok(Json(RedeemAssistLinkResponse {
        code: trimmed.to_owned(),
        owner_user_id,
        device_name,
        ticket,
        access_mode,
        remaining_uses,
        expires_at: expires_at.to_rfc3339(),
        viewer_signal_token,
    }))
}

fn random_hex_256() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)?;
    let mut out = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}
