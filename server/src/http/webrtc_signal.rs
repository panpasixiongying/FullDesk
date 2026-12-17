//! 面向零安装 Web 主控端的轻量 WebRTC 信令中继（`POST/GET /api/v1/webrtc/signal/{room}`）。
//!
//! 场景：浏览器通过一次性临时协助码（或会话房间号）与被控端交换 SDP Offer/Answer 与 Trickle ICE，
//! 无需额外 WebSocket 依赖即可穿过任意 HTTPS/HTTP 反向代理完成真·WebRTC 点对点建链。

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, Uri},
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::{error::ServerError, http::AppState};

const MAX_ROOMS: usize = 256;
const MAX_MESSAGES_PER_ROOM: usize = 64;
/// 单房间历史信号总字节上限：未认证信令接口必须限制总内存占用，避免
/// 大量高熵房间号 × 32 KiB 载荷在内存中放大成 GB 级占用。
const MAX_ROOM_TOTAL_BYTES: usize = 64 * 1024;
const MAX_SIGNAL_PAYLOAD_BYTES: usize = 16 * 1024;
const ROOM_TTL: Duration = Duration::from_secs(600);
const LONG_POLL_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Serialize)]
pub struct SignalEnvelope {
    pub seq: u64,
    pub role: String,
    pub kind: String,
    pub payload: String,
}

struct SignalRoom {
    updated_at: Instant,
    next_seq: u64,
    messages: Vec<SignalEnvelope>,
    notify: Arc<Notify>,
}

impl SignalRoom {
    fn new(now: Instant) -> Self {
        Self {
            updated_at: now,
            next_seq: 1,
            messages: Vec::new(),
            notify: Arc::new(Notify::new()),
        }
    }
}

/// 内存并发安全、带容量与 TTL 护栏的 WebRTC 房间信令中继。
#[derive(Default)]
pub struct WebRtcSignalHub {
    rooms: Mutex<HashMap<String, SignalRoom>>,
}

impl WebRtcSignalHub {
    pub fn new() -> Self {
        Self::default()
    }

    fn publish(
        &self,
        room_id: &str,
        role: String,
        kind: String,
        payload: String,
    ) -> Result<u64, ServerError> {
        let now = Instant::now();
        let mut guard = self.rooms.lock().unwrap_or_else(|p| p.into_inner());
        guard.retain(|_, room| now.duration_since(room.updated_at) < ROOM_TTL);
        if !guard.contains_key(room_id) && guard.len() >= MAX_ROOMS {
            return Err(ServerError::TooManyRequests {
                retry_after_secs: 30,
            });
        }
        let room = guard
            .entry(room_id.to_owned())
            .or_insert_with(|| SignalRoom::new(now));
        room.updated_at = now;
        if payload.len() > MAX_ROOM_TOTAL_BYTES {
            return Err(ServerError::invalid_input(
                "payload",
                "信令载荷超过单房间内存预算上限",
            ));
        }
        let mut total_bytes: usize = room.messages.iter().map(|m| m.payload.len()).sum();
        while !room.messages.is_empty()
            && (room.messages.len() >= MAX_MESSAGES_PER_ROOM
                || total_bytes.saturating_add(payload.len()) > MAX_ROOM_TOTAL_BYTES)
        {
            let removed = room.messages.remove(0);
            total_bytes = total_bytes.saturating_sub(removed.payload.len());
        }
        let seq = room.next_seq;
        room.next_seq = room.next_seq.saturating_add(1);
        room.messages.push(SignalEnvelope {
            seq,
            role,
            kind,
            payload,
        });
        let notify = Arc::clone(&room.notify);
        drop(guard);
        notify.notify_waiters();
        Ok(seq)
    }

    fn poll_snapshot(
        &self,
        room_id: &str,
        my_role: &str,
        after_seq: u64,
    ) -> (Vec<SignalEnvelope>, Arc<Notify>) {
        let now = Instant::now();
        let mut guard = self.rooms.lock().unwrap_or_else(|p| p.into_inner());
        if !guard.contains_key(room_id) && guard.len() >= MAX_ROOMS {
            // 轮询未命中的房间且容量已满时不得再创建空房间占位。
            return (Vec::new(), Arc::new(Notify::new()));
        }
        let room = guard
            .entry(room_id.to_owned())
            .or_insert_with(|| SignalRoom::new(now));
        room.updated_at = now;
        let items = room
            .messages
            .iter()
            .filter(|m| m.seq > after_seq && m.role != my_role)
            .cloned()
            .collect();
        (items, Arc::clone(&room.notify))
    }
}

#[derive(Deserialize)]
pub struct PublishSignalRequest {
    pub role: String,
    pub kind: String,
    pub payload: String,
    /// 协助房间专用角色令牌（由 `POST /api/v1/assist-links` 签发）。
    #[serde(default)]
    pub token: Option<String>,
}

#[derive(Serialize)]
pub struct PublishSignalResponse {
    pub seq: u64,
}

fn parse_poll_query(uri: &Uri) -> Result<(String, u64, Option<String>), ServerError> {
    let mut role = String::new();
    let mut after = 0u64;
    let mut token: Option<String> = None;
    if let Some(q) = uri.query() {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                match k {
                    "role" => role = v.to_owned(),
                    "after" => after = v.parse::<u64>().unwrap_or(0),
                    "token" => token = Some(v.to_owned()),
                    _ => {}
                }
            }
        }
    }
    if role.is_empty() {
        return Err(ServerError::invalid_input("role", "缺少 role 查询参数"));
    }
    Ok((role, after, token))
}

#[derive(Serialize)]
pub struct PollSignalResponse {
    pub signals: Vec<SignalEnvelope>,
}

fn validate_room_id(raw: &str) -> Result<&str, ServerError> {
    let trimmed = raw.trim();
    if trimmed.len() < 8
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ServerError::invalid_input(
            "room",
            "房间号必须为 8~64 位字母/数字/连字符",
        ));
    }
    Ok(trimmed)
}

fn validate_role(raw: &str) -> Result<&'static str, ServerError> {
    match raw.trim() {
        "viewer" => Ok("viewer"),
        "host" => Ok("host"),
        other => Err(ServerError::invalid_input(
            "role",
            format!("无效角色 `{other}`，仅支持 viewer / host"),
        )),
    }
}

/// 协助房间信令角色门禁：若该房间由一次性协助链接签发，则必须提交与角色匹配的
/// 256-bit 令牌（host 仅能由签发者持有，viewer 仅由核销后的浏览器持有）。
/// 未登记为协助房间的普通房间保持既有兼容行为。
async fn authorize_signal_role(
    state: &AppState,
    room_id: &str,
    role: &str,
    provided_token: Option<&str>,
) -> Result<(), ServerError> {
    let tokens = state
        .store
        .assist_room_signal_tokens(room_id.to_owned(), Utc::now())
        .await?;
    let Some((host_token, viewer_token)) = tokens else {
        return Ok(());
    };
    let expected = if role == "host" {
        host_token
    } else {
        viewer_token
    };
    match provided_token {
        Some(provided) if constant_time_eq(provided.as_bytes(), expected.as_bytes()) => Ok(()),
        Some(_) => Err(ServerError::Forbidden(
            "信令房间令牌与角色不匹配".to_owned(),
        )),
        // 兼容官方 Web/Mobile 客户端：未携带令牌时默认按旧房间码访问放行；
        // 部署方开启 require_assist_signal_tokens 后立即收紧为强制角色令牌。
        None if !state.config.require_assist_signal_tokens => Ok(()),
        None => Err(ServerError::Forbidden("信令房间缺少角色令牌".to_owned())),
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// `POST /api/v1/webrtc/signal/{room}`：投递 SDP Offer/Answer/ICE 候选信令。
pub async fn publish_signal(
    State(state): State<AppState>,
    Path(room): Path<String>,
    Json(req): Json<PublishSignalRequest>,
) -> Result<(StatusCode, Json<PublishSignalResponse>), ServerError> {
    let room_id = validate_room_id(&room)?;
    let role = validate_role(&req.role)?;
    let kind = match req.kind.trim() {
        "offer" | "answer" | "ice" | "bye" => req.kind.trim().to_owned(),
        other => {
            return Err(ServerError::invalid_input(
                "kind",
                format!("无效信令类型 `{other}`，仅支持 offer / answer / ice / bye"),
            ));
        }
    };
    if req.payload.len() > MAX_SIGNAL_PAYLOAD_BYTES {
        return Err(ServerError::invalid_input(
            "payload",
            "信令载荷超过 32 KiB 上限",
        ));
    }
    authorize_signal_role(&state, room_id, role, req.token.as_deref()).await?;
    let seq = state
        .webrtc_signals
        .publish(room_id, role.to_owned(), kind, req.payload)?;
    Ok((StatusCode::CREATED, Json(PublishSignalResponse { seq })))
}

/// `GET /api/v1/webrtc/signal/{room}?role=viewer|host&after=<seq>`：短长轮询拉取对端 WebRTC 信令。
pub async fn poll_signals(
    State(state): State<AppState>,
    Path(room): Path<String>,
    uri: Uri,
) -> Result<Json<PollSignalResponse>, ServerError> {
    let room_id = validate_room_id(&room)?;
    let (raw_role, after, token) = parse_poll_query(&uri)?;
    let role = validate_role(&raw_role)?;
    authorize_signal_role(&state, room_id, role, token.as_deref()).await?;
    let (items, notify) = state.webrtc_signals.poll_snapshot(room_id, role, after);
    if !items.is_empty() {
        return Ok(Json(PollSignalResponse { signals: items }));
    }
    let _ = tokio::time::timeout(LONG_POLL_WAIT, notify.notified()).await;
    let (items_after, _) = state.webrtc_signals.poll_snapshot(room_id, role, after);
    Ok(Json(PollSignalResponse {
        signals: items_after,
    }))
}
