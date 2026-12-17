//! 可选抗扫描隐身敲门中间件（借鉴 LDQ 公网隐身防扫理念）：
//! - 当服务端配置 `--stealth-knock-token <SECRET>` 时，所有访问 `/api/v1/*` 的请求必须在请求头携带
//!   `X-NNDesk-Knock: <SECRET>`（常量时间比对）；
//! - 未携带或错误的探测请求直接返回空体 `404 Not Found`，对 Shodan / Censys / 僵尸网络扫描器完全隐身；
//! - 未配置敲门密钥时默认完全放行，100% 兼容原版客户端。

use axum::{
    body::Body,
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::Response,
};

use crate::http::{AppState, ClientIp};

pub const STEALTH_KNOCK_HEADER: &str = "x-nndesk-knock";

pub async fn stealth_knock_middleware(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    req: Request,
    next: Next,
) -> Response {
    let Some(expected) = state.config.stealth_knock_token.as_deref() else {
        return next.run(req).await;
    };
    let path = req.uri().path().to_owned();
    if !path.starts_with("/api/v1/") {
        return next.run(req).await;
    }

    let provided = req
        .headers()
        .get(STEALTH_KNOCK_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
        next.run(req).await
    } else {
        state.audit.record(
            "stealth_knock_rejected",
            crate::ext::security_audit::AuditSeverity::Medium,
            &client_ip,
            "anonymous",
            &path,
            "deny",
            "缺少或错误的 X-NNDesk-Knock 隐身敲门密钥，已返回空 404",
        );
        Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::empty())
            .unwrap_or_else(|_| Response::new(Body::empty()))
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
