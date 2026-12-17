//! 标准 OIDC / OAuth2 外部统一身份认证模块（原生兼容国产开源 IAM **MaxKey** 及 Casdoor / Authentik）。
//!
//! 架构特点：
//! - **双模式共存**：`nndesk-server` 内置 Rust + SQLite 账号开箱即用；启用 OIDC 后可直接对接 MaxKey 统一登录；
//! - **安全基线**：强制使用一次性 CSRF `state` + RFC 7636 PKCE `S256`，`state` 持久化于 SQLite 用完即焚；
//! - **登出联动**：提供 `POST /api/v1/auth/oidc/backchannel-logout`，MaxKey 侧注销/禁用时立即吊销该用户在
//!   `nndesk-server` 的全部活跃会话与临时协助链接。

use std::time::Duration;

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Redirect, Response},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    domain::Username,
    error::ServerError,
    ext::{
        security_audit::AuditSeverity,
        totp::pkce_s256_challenge,
    },
    http::{AppState, ClientIp, auth::{AuthResponse, AuthUserView}},
    security::{constant_time_eq, hash_password, issue_bearer_token},
};

/// OIDC / MaxKey 外部身份源配置。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OidcConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_provider_name")]
    pub provider_name: String,
    pub issuer: Option<String>,
    pub authorization_endpoint: Option<String>,
    pub token_endpoint: Option<String>,
    pub userinfo_endpoint: Option<String>,
    pub client_id: Option<String>,
    #[serde(skip_serializing)]
    pub client_secret: Option<String>,
    pub redirect_uri: Option<String>,
    #[serde(default = "default_oidc_scopes")]
    pub scopes: String,
    #[serde(default = "default_true")]
    pub auto_provision: bool,
    #[serde(default)]
    pub admin_groups: Vec<String>,
}

fn default_provider_name() -> String {
    "MaxKey".to_owned()
}

fn default_oidc_scopes() -> String {
    "openid profile email".to_owned()
}

fn default_true() -> bool {
    true
}

impl OidcConfig {
    /// 校验 OIDC 启用时的必要配置完整性。
    pub fn validate(&self) -> Result<(), ServerError> {
        if !self.enabled {
            return Ok(());
        }
        if self.issuer.as_deref().is_none_or(|s| s.trim().is_empty()) {
            return Err(ServerError::Config(
                "启用 OIDC/MaxKey 认证时必须配置 --oidc-issuer".to_owned(),
            ));
        }
        if self.client_id.as_deref().is_none_or(|s| s.trim().is_empty()) {
            return Err(ServerError::Config(
                "启用 OIDC/MaxKey 认证时必须配置 --oidc-client-id".to_owned(),
            ));
        }
        if self
            .redirect_uri
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            return Err(ServerError::Config(
                "启用 OIDC/MaxKey 认证时必须配置 --oidc-redirect-uri".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct OidcPublicConfigResponse {
    pub enabled: bool,
    pub provider_name: String,
    pub issuer: Option<String>,
    pub authorize_path: &'static str,
}

#[derive(Debug, Deserialize)]
pub struct OidcAuthorizeQuery {
    #[serde(default)]
    pub redirect: Option<bool>,
    #[serde(default)]
    pub redirect_to: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct OidcAuthorizeResponse {
    pub provider_name: String,
    pub state: String,
    pub authorization_url: String,
}

#[derive(Debug, Deserialize)]
pub struct OidcCallbackQuery {
    pub code: String,
    pub state: String,
}

#[derive(Debug, Deserialize)]
pub struct OidcBackchannelLogoutRequest {
    #[serde(default)]
    pub logout_token: Option<String>,
    #[serde(default)]
    pub sub: Option<String>,
    #[serde(default)]
    pub issuer: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct OidcBackchannelLogoutResponse {
    pub status: &'static str,
    pub matched_user: bool,
    pub revoked_sessions: u64,
    pub revoked_assist_links: u64,
}

#[derive(Debug, Deserialize)]
struct DiscoveryDocument {
    authorization_endpoint: Option<String>,
    token_endpoint: Option<String>,
    userinfo_endpoint: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TokenExchangeResponse {
    access_token: Option<String>,
    id_token: Option<String>,
}

/// `GET /api/v1/auth/oidc/config`：向客户端与 Web 登录页宣告是否启用了 MaxKey/OIDC 统一登录。
pub async fn oidc_public_config(
    State(state): State<AppState>,
) -> Json<OidcPublicConfigResponse> {
    let oidc = &state.config.oidc;
    Json(OidcPublicConfigResponse {
        enabled: oidc.enabled,
        provider_name: oidc.provider_name.clone(),
        issuer: if oidc.enabled {
            oidc.issuer.clone()
        } else {
            None
        },
        authorize_path: "/api/v1/auth/oidc/authorize",
    })
}

/// `GET /api/v1/auth/oidc/authorize`：签发一次性 `state` + PKCE `S256`，返回 MaxKey/OIDC 跳转授权地址。
pub async fn oidc_authorize(
    State(state): State<AppState>,
    uri: Uri,
) -> Result<Response, ServerError> {
    let mut query = OidcAuthorizeQuery {
        redirect: None,
        redirect_to: None,
    };
    if let Some(q) = uri.query() {
        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
            match k.as_ref() {
                "redirect" => {
                    query.redirect = Some(matches!(v.as_ref(), "1" | "true" | "yes"));
                }
                "redirect_to" => {
                    query.redirect_to = Some(v.into_owned());
                }
                _ => {}
            }
        }
    }
    let oidc = &state.config.oidc;
    if !oidc.enabled {
        return Err(ServerError::NotFound("当前服务器未启用 OIDC / MaxKey 外部身份认证".to_owned()));
    }
    let endpoints = resolve_oidc_endpoints(oidc).await?;
    let client_id = oidc
        .client_id
        .as_deref()
        .ok_or_else(|| ServerError::Config("缺少 OIDC client_id".to_owned()))?;
    let redirect_uri = oidc
        .redirect_uri
        .as_deref()
        .ok_or_else(|| ServerError::Config("缺少 OIDC redirect_uri".to_owned()))?;

    let state_token = random_url_token(24)?;
    let nonce = random_url_token(24)?;
    let code_verifier = random_url_token(32)?;
    let code_challenge = pkce_s256_challenge(&code_verifier);

    let now = Utc::now();
    let expires_at = now + ChronoDuration::minutes(10);
    state
        .store
        .create_oidc_state(
            state_token.clone(),
            nonce.clone(),
            code_verifier,
            query.redirect_to.filter(|s| s.starts_with('/')),
            now,
            expires_at,
        )
        .await?;

    let mut parsed_auth = url::Url::parse(&endpoints.authorization_endpoint)
        .map_err(|err| ServerError::Config(format!("OIDC authorization_endpoint 无效：{err}")))?;
    parsed_auth
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", &oidc.scopes)
        .append_pair("state", &state_token)
        .append_pair("nonce", &nonce)
        .append_pair("code_challenge", &code_challenge)
        .append_pair("code_challenge_method", "S256");

    let authorization_url = parsed_auth.to_string();
    if query.redirect.unwrap_or(false) {
        return Ok(Redirect::temporary(&authorization_url).into_response());
    }
    Ok((
        StatusCode::OK,
        Json(OidcAuthorizeResponse {
            provider_name: oidc.provider_name.clone(),
            state: state_token,
            authorization_url,
        }),
    )
        .into_response())
}

/// `GET /api/v1/auth/oidc/callback`：核验 `state`、以授权码+PKCE 换取令牌与用户身份、自动映射/开通本地账号并签发 Bearer Token。
pub async fn oidc_callback(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    uri: Uri,
) -> Result<Json<AuthResponse>, ServerError> {
    let mut code = String::new();
    let mut st = String::new();
    if let Some(q) = uri.query() {
        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
            match k.as_ref() {
                "code" => code = v.into_owned(),
                "state" => st = v.into_owned(),
                _ => {}
            }
        }
    }
    if code.is_empty() || st.is_empty() {
        return Err(ServerError::invalid_input(
            "code/state",
            "OIDC 回调缺少 code 或 state 参数",
        ));
    }
    let query = OidcCallbackQuery { code, state: st };
    let oidc = &state.config.oidc;
    if !oidc.enabled {
        return Err(ServerError::NotFound("当前服务器未启用 OIDC / MaxKey 外部身份认证".to_owned()));
    }
    let now = Utc::now();
    let Some(saved_state) = state
        .store
        .consume_oidc_state(query.state.clone(), now)
        .await?
    else {
        state.audit.record(
            "oidc_login_failed",
            AuditSeverity::Medium,
            &client_ip,
            "anonymous",
            "/api/v1/auth/oidc/callback",
            "deny",
            "OIDC state 无效、已过期或疑似重放攻击",
        );
        return Err(ServerError::Unauthorized(
            "OIDC 登录状态无效或已过期，请重新发起认证".to_owned(),
        ));
    };

    let endpoints = resolve_oidc_endpoints(oidc).await?;
    let client_id = oidc
        .client_id
        .as_deref()
        .ok_or_else(|| ServerError::Config("缺少 OIDC client_id".to_owned()))?;
    let redirect_uri = oidc
        .redirect_uri
        .as_deref()
        .ok_or_else(|| ServerError::Config("缺少 OIDC redirect_uri".to_owned()))?;
    let issuer = oidc
        .issuer
        .as_deref()
        .ok_or_else(|| ServerError::Config("缺少 OIDC issuer".to_owned()))?;

    let http = build_oidc_http_client()?;
    let mut form_pairs = vec![
        ("grant_type", "authorization_code"),
        ("code", query.code.as_str()),
        ("redirect_uri", redirect_uri),
        ("client_id", client_id),
        ("code_verifier", saved_state.code_verifier.as_str()),
    ];
    if let Some(secret) = oidc.client_secret.as_deref().filter(|s| !s.is_empty()) {
        form_pairs.push(("client_secret", secret));
    }
    let form_body: String = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(form_pairs)
        .finish();

    let token_resp = http
        .post(&endpoints.token_endpoint)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(form_body)
        .send()
        .await
        .map_err(|err| ServerError::Internal(format!("请求 OIDC Token 端点失败：{err}")))?;
    if !token_resp.status().is_success() {
        let code = token_resp.status().as_u16();
        state.audit.record(
            "oidc_login_failed",
            AuditSeverity::Medium,
            &client_ip,
            "anonymous",
            issuer,
            "deny",
            &format!("OIDC Token 交换被拒绝（HTTP {code}）"),
        );
        return Err(ServerError::Unauthorized(format!(
            "OIDC 授权码换取令牌失败（HTTP {code}）"
        )));
    }
    let token_data: TokenExchangeResponse = token_resp
        .json()
        .await
        .map_err(|err| ServerError::Internal(format!("解析 OIDC Token 响应失败：{err}")))?;

    let mut claims = if let Some(id_token) = token_data.id_token.as_deref() {
        decode_jwt_payload_claims(id_token).unwrap_or(Value::Null)
    } else {
        Value::Null
    };

    if let (Some(userinfo_ep), Some(access_token)) = (
        endpoints.userinfo_endpoint.as_deref(),
        token_data.access_token.as_deref(),
    ) && let Ok(resp) = http
        .get(userinfo_ep)
        .header("Authorization", format!("Bearer {access_token}"))
        .header("Accept", "application/json")
        .send()
        .await
        && resp.status().is_success()
        && let Ok(ui_val) = resp.json::<Value>().await
    {
        merge_json_claims(&mut claims, ui_val);
    }

    let subject = extract_claim_str(&claims, &["sub", "userId", "id"])
        .ok_or_else(|| ServerError::Unauthorized("OIDC 返回身份缺少 sub 主体标识".to_owned()))?;
    let raw_username = extract_claim_str(
        &claims,
        &["preferred_username", "username", "loginName", "email", "sub"],
    )
    .unwrap_or_else(|| subject.clone());
    let claim_groups = extract_claim_groups(&claims);
    let grant_admin = oidc.admin_groups.iter().any(|adm| {
        claim_groups
            .iter()
            .any(|g| g.eq_ignore_ascii_case(adm.trim()))
    });

    // 1) 优先按 (issuer, subject) 查找已绑定账号；
    // 2) 若未绑定且开启 auto_provision，则自动匹配同名或创建本地映射账号。
    let user = if let Some(existing) = state
        .store
        .find_user_by_oidc_identity(issuer.to_owned(), subject.clone())
        .await?
    {
        if existing.disabled {
            state.audit.record(
                "oidc_login_failed",
                AuditSeverity::High,
                &client_ip,
                &existing.username,
                issuer,
                "deny",
                "OIDC 映射账号已被管理员禁用",
            );
            return Err(ServerError::Unauthorized("该账号已被管理员禁用".to_owned()));
        }
        state
            .store
            .link_oidc_identity(
                existing.id.clone(),
                issuer.to_owned(),
                subject.clone(),
                grant_admin,
                now,
            )
            .await?;
        existing
    } else {
        if !oidc.auto_provision {
            state.audit.record(
                "oidc_login_failed",
                AuditSeverity::Medium,
                &client_ip,
                &raw_username,
                issuer,
                "deny",
                "OIDC 用户未在本地预置且已关闭 auto_provision",
            );
            return Err(ServerError::Forbidden(
                "当前服务器未开启 OIDC 自动建号，请联系管理员先创建并绑定账号".to_owned(),
            ));
        }
        let normalized_name = sanitize_oidc_username(&raw_username, &subject);
        let existing_by_name = state
            .store
            .find_user_by_username(normalized_name.clone())
            .await?;
        let provisioned = if let Some(u) = existing_by_name {
            if u.disabled {
                return Err(ServerError::Unauthorized("该账号已被管理员禁用".to_owned()));
            }
            u
        } else {
            let random_pw = random_url_token(32)?;
            let params = state.password_params;
            let phc = tokio::task::spawn_blocking(move || hash_password(&random_pw, params))
                .await
                .map_err(|err| ServerError::Internal(format!("OIDC 自动建号哈希任务失败：{err}")))??;
            state
                .store
                .create_user(normalized_name, phc.to_string(), now)
                .await?
        };
        state
            .store
            .link_oidc_identity(
                provisioned.id.clone(),
                issuer.to_owned(),
                subject.clone(),
                grant_admin,
                now,
            )
            .await?;
        provisioned
    };

    let (token, token_hash) = issue_bearer_token()?;
    let session = state
        .store
        .create_session(user.id.clone(), token_hash, now, state.config.session_ttl)
        .await?;
    let auth_method = format!("oidc:{}", oidc.provider_name.to_ascii_lowercase());
    let _ = state
        .store
        .record_session_meta(session.id.clone(), client_ip.clone(), auth_method, now)
        .await;
    state.audit.record(
        "oidc_login_success",
        AuditSeverity::Info,
        &client_ip,
        &user.username,
        issuer,
        "allow",
        &format!(
            "通过 {} OIDC SSO 登录成功（sub={}，admin={}）",
            oidc.provider_name, subject, grant_admin
        ),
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

/// `POST /api/v1/auth/oidc/backchannel-logout`：MaxKey / 标准 OIDC 登出联动接口。
///
/// 校验 `X-OIDC-Logout-Secret` 或 `Authorization: Bearer <client_secret>`（当配置了 `oidc_client_secret` 时强制校验），
/// 从 `logout_token` JWT 或 `sub` 提取身份主体，并立即吊销该用户在 `nndesk-server` 的全部会话与协助链接。
pub async fn oidc_backchannel_logout(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(payload): Json<OidcBackchannelLogoutRequest>,
) -> Result<Json<OidcBackchannelLogoutResponse>, ServerError> {
    let oidc = &state.config.oidc;
    if !oidc.enabled {
        return Err(ServerError::NotFound("当前服务器未启用 OIDC 登出联动".to_owned()));
    }
    if let Some(expected_secret) = oidc.client_secret.as_deref().filter(|s| !s.is_empty()) {
        let provided = headers
            .get("x-oidc-logout-secret")
            .and_then(|v| v.to_str().ok())
            .or_else(|| {
                headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.strip_prefix("Bearer ").or_else(|| s.strip_prefix("bearer ")))
            })
            .map(str::trim)
            .unwrap_or("");
        if !constant_time_eq(provided.as_bytes(), expected_secret.as_bytes()) {
            state.audit.record(
                "oidc_backchannel_logout",
                AuditSeverity::High,
                &client_ip,
                "anonymous",
                "/api/v1/auth/oidc/backchannel-logout",
                "deny",
                "OIDC 登出联动密钥校验失败",
            );
            return Err(ServerError::Unauthorized("OIDC 登出联动密钥无效".to_owned()));
        }
    }

    let jwt_claims = payload
        .logout_token
        .as_deref()
        .and_then(decode_jwt_payload_claims)
        .unwrap_or(Value::Null);
    let subject = payload
        .sub
        .or_else(|| extract_claim_str(&jwt_claims, &["sub"]))
        .ok_or_else(|| ServerError::invalid_input("sub", "缺少待登出的 OIDC sub 主体标识"))?;
    let issuer = payload
        .issuer
        .or_else(|| extract_claim_str(&jwt_claims, &["iss"]))
        .or_else(|| oidc.issuer.clone())
        .ok_or_else(|| ServerError::invalid_input("issuer", "缺少 OIDC issuer"))?;

    let now = Utc::now();
    if let Some(user) = state
        .store
        .find_user_by_oidc_identity(issuer.clone(), subject.clone())
        .await?
    {
        let summary = state
            .store
            .revoke_all_user_sessions_by_id(user.id.clone(), now)
            .await?;
        state.audit.record(
            "oidc_backchannel_logout",
            AuditSeverity::Info,
            &client_ip,
            &user.username,
            &issuer,
            "allow",
            &format!(
                "MaxKey/OIDC 登出联动已实时吊销 {} 条会话与 {} 条协助链接",
                summary.revoked_sessions, summary.revoked_assist_links
            ),
        );
        Ok(Json(OidcBackchannelLogoutResponse {
            status: "ok",
            matched_user: true,
            revoked_sessions: summary.revoked_sessions,
            revoked_assist_links: summary.revoked_assist_links,
        }))
    } else {
        Ok(Json(OidcBackchannelLogoutResponse {
            status: "ok",
            matched_user: false,
            revoked_sessions: 0,
            revoked_assist_links: 0,
        }))
    }
}

struct ResolvedOidcEndpoints {
    authorization_endpoint: String,
    token_endpoint: String,
    userinfo_endpoint: Option<String>,
}

async fn resolve_oidc_endpoints(oidc: &OidcConfig) -> Result<ResolvedOidcEndpoints, ServerError> {
    if let (Some(auth), Some(token)) = (
        oidc.authorization_endpoint.as_deref().filter(|s| !s.trim().is_empty()),
        oidc.token_endpoint.as_deref().filter(|s| !s.trim().is_empty()),
    ) {
        return Ok(ResolvedOidcEndpoints {
            authorization_endpoint: auth.trim().to_owned(),
            token_endpoint: token.trim().to_owned(),
            userinfo_endpoint: oidc.userinfo_endpoint.clone(),
        });
    }
    let issuer = oidc
        .issuer
        .as_deref()
        .map(|s| s.trim().trim_end_matches('/'))
        .ok_or_else(|| ServerError::Config("缺少 OIDC issuer".to_owned()))?;
    let discovery_url = format!("{issuer}/.well-known/openid-configuration");
    let http = build_oidc_http_client()?;
    let resp = http
        .get(&discovery_url)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|err| {
            ServerError::Internal(format!("拉取 OIDC Discovery `{discovery_url}` 失败：{err}"))
        })?;
    if !resp.status().is_success() {
        return Err(ServerError::Internal(format!(
            "OIDC Discovery 返回 HTTP {}",
            resp.status().as_u16()
        )));
    }
    let doc: DiscoveryDocument = resp
        .json()
        .await
        .map_err(|err| ServerError::Internal(format!("解析 OIDC Discovery JSON 失败：{err}")))?;
    let authorization_endpoint = oidc
        .authorization_endpoint
        .clone()
        .or(doc.authorization_endpoint)
        .ok_or_else(|| ServerError::Config("OIDC Discovery 缺少 authorization_endpoint".to_owned()))?;
    let token_endpoint = oidc
        .token_endpoint
        .clone()
        .or(doc.token_endpoint)
        .ok_or_else(|| ServerError::Config("OIDC Discovery 缺少 token_endpoint".to_owned()))?;
    let userinfo_endpoint = oidc.userinfo_endpoint.clone().or(doc.userinfo_endpoint);
    Ok(ResolvedOidcEndpoints {
        authorization_endpoint,
        token_endpoint,
        userinfo_endpoint,
    })
}

fn build_oidc_http_client() -> Result<reqwest::Client, ServerError> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|err| ServerError::Internal(format!("初始化 OIDC HTTP 客户端失败：{err}")))
}

fn random_url_token(num_bytes: usize) -> Result<String, ServerError> {
    let mut buf = vec![0u8; num_bytes];
    getrandom::fill(&mut buf)
        .map_err(|err| ServerError::Crypto(format!("生成 OIDC 随机令牌失败：{err}")))?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

/// 解码 JWT 的 Payload 段（不依赖外部 JWT crate，用于提取 OIDC `id_token`/`logout_token` 声明）。
pub fn decode_jwt_payload_claims(jwt: &str) -> Option<Value> {
    let payload_b64 = jwt.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn merge_json_claims(dst: &mut Value, src: Value) {
    if let Value::Object(src_map) = src {
        if !dst.is_object() {
            *dst = Value::Object(serde_json::Map::new());
        }
        if let Value::Object(dst_map) = dst {
            for (k, v) in src_map {
                dst_map.insert(k, v);
            }
        }
    }
}

fn extract_claim_str(claims: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(val) = claims.get(*key).and_then(Value::as_str) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn extract_claim_groups(claims: &Value) -> Vec<String> {
    let mut groups = Vec::new();
    for key in ["groups", "roles", "authorities"] {
        if let Some(arr) = claims.get(key).and_then(Value::as_array) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    groups.push(s.trim().to_owned());
                }
            }
        } else if let Some(s) = claims.get(key).and_then(Value::as_str) {
            for part in s.split(',') {
                let t = part.trim();
                if !t.is_empty() {
                    groups.push(t.to_owned());
                }
            }
        }
    }
    groups
}

/// 将外部 MaxKey/OIDC 返回的用户名或邮箱清洗为合法的 `nndesk-server` 本地用户名（3–32 字符）。
pub fn sanitize_oidc_username(raw: &str, subject: &str) -> String {
    let candidate = raw.split('@').next().unwrap_or(raw).trim();
    if let Ok(valid) = Username::parse(candidate) {
        return valid.as_str().to_owned();
    }
    let cleaned: String = candidate
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .map(|c| c.to_ascii_lowercase())
        .take(24)
        .collect();
    let suffix = blake3::hash(subject.as_bytes()).to_hex();
    let base = if cleaned.len() >= 3 && cleaned.as_bytes()[0].is_ascii_alphanumeric() {
        cleaned
    } else {
        format!("oidc_{}", &suffix[..8])
    };
    base.chars().take(32).collect()
}
