//! 零信任账号治理、TOTP 2FA、CIDR IP 规则、MaxKey 标准 OIDC 登录与登出联动、
//! 以及 BLAKE3 防篡改审计链 + 确定性规则引擎 + AI 五步研判端到端集成测试。

use std::{fs, net::SocketAddr, str::FromStr};

use axum::{Json, Router, routing::{get, post}};
use chrono::Utc;
use nndesk_server::{
    RunningServer, SERVER_INTERNAL_VERSION, SERVER_UPSTREAM_VERSION,
    config::{RegistrationMode, ServerConfig},
    domain::IpCidr,
    ext::{
        audit_ai::build_sanitized_ai_payload,
        audit_report::{render_audit_html, render_audit_markdown},
        audit_rules::evaluate_security_rules,
        oidc::OidcConfig,
        security_audit::{AuditSeverity, SecurityAuditLogger, redact_sensitive_text},
        totp::{base32_encode, compute_totp_code, format_hotp_code, pkce_s256_challenge},
    },
    security::PasswordHashParams,
};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;

fn fast_params() -> PasswordHashParams {
    PasswordHashParams {
        memory_kib: 1024,
        iterations: 1,
        parallelism: 1,
    }
}

fn test_http_client() -> Client {
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::builder().no_proxy().build().expect("client")
}

#[test]
fn totp_matches_rfc6238_sha1_test_vectors_and_pkce_s256() {
    // RFC 6238 Appendix B SHA-1 test seed: "12345678901234567890"
    let secret = b"12345678901234567890";
    assert_eq!(format_hotp_code(secret, 59 / 30, 8), "94287082");
    assert_eq!(format_hotp_code(secret, 1_111_111_109 / 30, 8), "07081804");
    assert_eq!(format_hotp_code(secret, 1_234_567_890 / 30, 8), "89005924");

    let b32 = base32_encode(secret);
    let code6 = compute_totp_code(&b32, 59).expect("totp6");
    assert_eq!(code6, "287082");

    // RFC 7636 Appendix B PKCE S256 test vector
    let challenge = pkce_s256_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
    assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
}

#[test]
fn security_audit_redacts_secrets_and_detects_tampering() -> Result<(), Box<dyn std::error::Error>> {
    let redacted = redact_sensitive_text(
        "Bearer nnds_supersecret123456 password=MyPass123! totp=123456 ok",
        200,
    );
    assert!(!redacted.contains("nnds_supersecret123456"));
    assert!(!redacted.contains("MyPass123!"));
    assert!(!redacted.contains("123456"));

    let dir = TempDir::new()?;
    let logger = SecurityAuditLogger::open(dir.path())?;
    let t0 = Utc::now();
    for i in 0..5 {
        logger.record_at(
            t0 + chrono::Duration::seconds(i),
            "login_failed",
            AuditSeverity::Medium,
            "203.0.113.55",
            "alice",
            "/api/v1/auth/login",
            "deny",
            "密码错误",
        )?;
    }
    logger.record_at(
        t0 + chrono::Duration::seconds(10),
        "login_success",
        AuditSeverity::Info,
        "203.0.113.55",
        "alice",
        "/api/v1/auth/login",
        "allow",
        "登录成功",
    )?;
    logger.record_at(
        t0 + chrono::Duration::seconds(15),
        "session_ip_drift",
        AuditSeverity::High,
        "198.51.100.88",
        "alice",
        "sess-1",
        "allow",
        "IP 漂移",
    )?;

    let verify_ok = logger.verify_all();
    assert!(verify_ok.valid);
    assert_eq!(verify_ok.events_verified, 7);

    let events = logger.load_events_within_days(1)?;
    let summary = evaluate_security_rules(&events, verify_ok, 1);
    assert!(summary.findings.iter().any(|f| f.rule_id == "RULE-AUTH-001"));
    assert!(summary.findings.iter().any(|f| f.rule_id == "RULE-AUTH-004"));
    assert!(summary.findings.iter().any(|f| f.rule_id == "RULE-AUTH-003"));

    let ai_payload = build_sanitized_ai_payload(&summary);
    let payload_str = serde_json::to_string(&ai_payload)?;
    assert!(ai_payload.privacy_redline_enforced);
    assert!(!payload_str.contains("MyPass123!"));

    let verdict = nndesk_server::ext::audit_ai::build_offline_five_step_verdict(&summary);
    assert!(verdict.overall_risk.contains("CRITICAL"));
    let md = render_audit_markdown(&summary, &verdict);
    let html = render_audit_html(&summary, &verdict);
    assert!(md.contains("RULE-AUTH-004"));
    assert!(html.contains("nnDesk-Pro 服务器安全审计报告"));

    // 篡改日志文件 1 个字符后，BLAKE3 链核验必须立即失败。
    let day_file = logger
        .audit_dir()
        .join(format!("security-{}.jsonl", t0.format("%Y-%m-%d")));
    let raw = fs::read_to_string(&day_file)?;
    fs::write(&day_file, raw.replace("密码错误", "密码正确"))?;
    let verify_tampered = logger.verify_all();
    assert!(!verify_tampered.valid);
    assert!(verify_tampered.first_error.is_some());
    Ok(())
}

#[tokio::test]
async fn zero_trust_admin_totp_ip_acl_and_audit_api_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new()?;
    let admin_token = "adm_secret_token_999";
    let server = RunningServer::start_with_password_params(
        ServerConfig {
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            data_dir: dir.path().join("data"),
            disable_embedded_relay: true,
            disable_relay_quic: true,
            disable_embedded_stun: true,
            registration_mode: RegistrationMode::Closed,
            admin_api_token: Some(admin_token.to_owned()),
            trusted_proxies: vec![IpCidr::from_str("127.0.0.1/32")?],
            ..ServerConfig::default()
        },
        fast_params(),
    )
    .await?;
    let base = server.http_base_url();
    let client = test_http_client();

    // 1) 双版本检查
    let health: Value = client.get(format!("{base}/api/v1/health")).send().await?.json().await?;
    assert_eq!(health["version"], SERVER_INTERNAL_VERSION);
    assert_eq!(health["upstream_version"], SERVER_UPSTREAM_VERSION);

    // 2) 公网关闭注册被拒绝
    let reg_denied = client
        .post(format!("{base}/api/v1/auth/register"))
        .json(&json!({"username": "intruder", "password": "Password123!"}))
        .send()
        .await?;
    assert_eq!(reg_denied.status(), StatusCode::FORBIDDEN);

    // 3) 管理员通过 Admin API 创建账号
    let created = client
        .post(format!("{base}/api/v1/admin/users"))
        .header("X-Admin-Token", admin_token)
        .json(&json!({"username": "alice", "password": "Password123!", "is_admin": false}))
        .send()
        .await?;
    assert_eq!(created.status(), StatusCode::CREATED);

    // 4) alice 登录并开启 TOTP 2FA
    let login_res: Value = client
        .post(format!("{base}/api/v1/auth/login"))
        .header("X-Forwarded-For", "198.51.100.10")
        .json(&json!({"username": "alice", "password": "Password123!"}))
        .send()
        .await?
        .json()
        .await?;
    let alice_token = login_res["token"].as_str().expect("token").to_owned();

    let setup_res: Value = client
        .post(format!("{base}/api/v1/auth/totp/setup"))
        .bearer_auth(&alice_token)
        .send()
        .await?
        .json()
        .await?;
    let secret_b32 = setup_res["secret_base32"].as_str().expect("secret");
    assert!(setup_res["otpauth_uri"].as_str().unwrap_or("").starts_with("otpauth://totp/"));

    let now_unix = Utc::now().timestamp().max(0) as u64;
    let valid_code = compute_totp_code(secret_b32, now_unix)?;
    let confirm_res = client
        .post(format!("{base}/api/v1/auth/totp/confirm"))
        .bearer_auth(&alice_token)
        .json(&json!({"code": valid_code}))
        .send()
        .await?;
    assert_eq!(confirm_res.status(), StatusCode::OK);

    // 未带 TOTP 码再次登录必须被拒绝（401）
    let no_totp = client
        .post(format!("{base}/api/v1/auth/login"))
        .header("X-Forwarded-For", "198.51.100.10")
        .json(&json!({"username": "alice", "password": "Password123!"}))
        .send()
        .await?;
    assert_eq!(no_totp.status(), StatusCode::UNAUTHORIZED);

    // 带正确 6 位 TOTP 码登录成功
    let valid_code_2 = compute_totp_code(secret_b32, Utc::now().timestamp().max(0) as u64)?;
    let with_totp = client
        .post(format!("{base}/api/v1/auth/login"))
        .header("X-Forwarded-For", "198.51.100.10")
        .json(&json!({"username": "alice", "password": "Password123!", "totp_code": valid_code_2}))
        .send()
        .await?;
    assert_eq!(with_totp.status(), StatusCode::OK);
    let with_totp_json: Value = with_totp.json().await?;
    let alice_token_2 = with_totp_json["token"].as_str().expect("token2").to_owned();

    // 5) 同一 Token 从另一 IP 访问 -> 触发 session_ip_drift 审计记录
    let me_drift = client
        .get(format!("{base}/api/v1/auth/me"))
        .header("X-Forwarded-For", "203.0.113.77")
        .bearer_auth(&alice_token_2)
        .send()
        .await?;
    assert_eq!(me_drift.status(), StatusCode::OK);

    // 6) alice 创建一次性协助链接，随后管理员禁用 alice -> 会话与协助链接必须全部实时吊销！
    let assist_res: Value = client
        .post(format!("{base}/api/v1/assist-links"))
        .bearer_auth(&alice_token_2)
        .json(&json!({"device_name": "Work-PC", "ticket": "nnd1:demo-ticket"}))
        .send()
        .await?
        .json()
        .await?;
    let assist_code = assist_res["code"].as_str().expect("assist code").to_owned();

    let disable_res: Value = client
        .post(format!("{base}/api/v1/admin/users/alice/disable"))
        .header("X-Admin-Token", admin_token)
        .send()
        .await?
        .json()
        .await?;
    assert!(disable_res["revocation"]["revoked_sessions"].as_u64().unwrap_or(0) >= 2);
    assert_eq!(disable_res["revocation"]["revoked_assist_links"], 1);

    // 旧 Token 立即失效
    let kicked_me = client
        .get(format!("{base}/api/v1/auth/me"))
        .bearer_auth(&alice_token_2)
        .send()
        .await?;
    assert_eq!(kicked_me.status(), StatusCode::UNAUTHORIZED);

    // 名下协助链接立即失效
    let kicked_assist = client
        .get(format!("{base}/api/v1/assist-links/{assist_code}"))
        .send()
        .await?;
    assert_eq!(kicked_assist.status(), StatusCode::NOT_FOUND);

    // 7) 动态 CIDR 黑名单立即生效并可热删除
    let rule: Value = client
        .post(format!("{base}/api/v1/admin/ip-rules"))
        .header("X-Admin-Token", admin_token)
        .json(&json!({"cidr": "203.0.113.99/32", "action": "block", "note": "scanner"}))
        .send()
        .await?
        .json()
        .await?;
    let rule_id = rule["id"].as_str().expect("rule id").to_owned();

    let blocked_health = client
        .get(format!("{base}/api/v1/health"))
        .header("X-Forwarded-For", "203.0.113.99")
        .send()
        .await?;
    assert_eq!(blocked_health.status(), StatusCode::FORBIDDEN);

    let del_rule = client
        .delete(format!("{base}/api/v1/admin/ip-rules/{rule_id}"))
        .header("X-Admin-Token", admin_token)
        .send()
        .await?;
    assert_eq!(del_rule.status(), StatusCode::OK);

    let unblocked = client
        .get(format!("{base}/api/v1/health"))
        .header("X-Forwarded-For", "203.0.113.99")
        .send()
        .await?;
    assert_eq!(unblocked.status(), StatusCode::OK);

    // 8) 管理员运行 AI 安全审计接口并获取 HTML + Markdown 报告
    let audit_res: Value = client
        .post(format!("{base}/api/v1/admin/audit/analyze"))
        .header("X-Admin-Token", admin_token)
        .json(&json!({"days": 7, "include_html": true}))
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(audit_res["summary"]["chain_verification"]["valid"], true);
    assert!(
        audit_res["summary"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["rule_id"] == "RULE-AUTH-003")
    );
    assert!(audit_res["html_report"].as_str().unwrap_or("").contains("<!doctype html>"));

    // 9) 内置 /admin/ 控制台可访问
    let console = client.get(format!("{base}/admin/")).send().await?;
    assert_eq!(console.status(), StatusCode::OK);

    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn maxkey_oidc_sso_and_backchannel_logout_e2e() -> Result<(), Box<dyn std::error::Error>> {
    // 1) 启动本地 Mock MaxKey OIDC 认证中心（模拟 /token 与 /userinfo）
    let mock_router = Router::new()
        .route(
            "/token",
            post(|| async {
                Json(json!({
                    "access_token": "mk_access_123",
                    "token_type": "Bearer"
                }))
            }),
        )
        .route(
            "/userinfo",
            get(|| async {
                Json(json!({
                    "sub": "maxkey-uid-10086",
                    "preferred_username": "zhangsan",
                    "groups": ["nndesk-admins", "ops"]
                }))
            }),
        );
    let mock_listener = TcpListener::bind("127.0.0.1:0").await?;
    let mock_addr = mock_listener.local_addr()?;
    let mock_task = tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_router).await;
    });
    let mock_base = format!("http://{mock_addr}");

    // 2) 启动配置了 MaxKey OIDC 的 nndesk-server（关闭开放注册）
    let dir = TempDir::new()?;
    let oidc_secret = "maxkey_client_secret_xyz";
    let server = RunningServer::start_with_password_params(
        ServerConfig {
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            data_dir: dir.path().join("data"),
            disable_embedded_relay: true,
            disable_relay_quic: true,
            disable_embedded_stun: true,
            registration_mode: RegistrationMode::Closed,
            oidc: OidcConfig {
                enabled: true,
                provider_name: "MaxKey".to_owned(),
                issuer: Some(mock_base.clone()),
                authorization_endpoint: Some(format!("{mock_base}/authorize")),
                token_endpoint: Some(format!("{mock_base}/token")),
                userinfo_endpoint: Some(format!("{mock_base}/userinfo")),
                client_id: Some("nndesk-pro".to_owned()),
                client_secret: Some(oidc_secret.to_owned()),
                redirect_uri: Some("http://127.0.0.1/api/v1/auth/oidc/callback".to_owned()),
                scopes: "openid profile email".to_owned(),
                auto_provision: true,
                admin_groups: vec!["nndesk-admins".to_owned()],
            },
            ..ServerConfig::default()
        },
        fast_params(),
    )
    .await?;
    let base = server.http_base_url();
    let client = test_http_client();

    // 3) 查询 OIDC 公开配置与发起授权（生成一次性 state + PKCE S256）
    let cfg: Value = client
        .get(format!("{base}/api/v1/auth/oidc/config"))
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(cfg["enabled"], true);
    assert_eq!(cfg["provider_name"], "MaxKey");

    let authz: Value = client
        .get(format!("{base}/api/v1/auth/oidc/authorize"))
        .send()
        .await?
        .json()
        .await?;
    let state = authz["state"].as_str().expect("state");
    assert!(authz["authorization_url"].as_str().unwrap_or("").contains("code_challenge_method=S256"));

    // 4) 回调换取本地会话 Token 并自动授予管理员权限
    let cb: Value = client
        .get(format!("{base}/api/v1/auth/oidc/callback?code=mk_code_1&state={state}"))
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(cb["user"]["username"], "zhangsan");
    let sso_token = cb["token"].as_str().expect("sso token").to_owned();

    // 重放同一 state 必须被拒绝
    let replay = client
        .get(format!("{base}/api/v1/auth/oidc/callback?code=mk_code_1&state={state}"))
        .send()
        .await?;
    assert_eq!(replay.status(), StatusCode::UNAUTHORIZED);

    // 验证 zhangsan 因为属于 MaxKey `nndesk-admins` 组，已自动拥有管理员权限可查看用户列表
    let admin_users = client
        .get(format!("{base}/api/v1/admin/users"))
        .bearer_auth(&sso_token)
        .send()
        .await?;
    assert_eq!(admin_users.status(), StatusCode::OK);

    // 5) 触发 MaxKey Back-Channel 登出联动 -> sso_token 必须立刻失效
    let logout_res: Value = client
        .post(format!("{base}/api/v1/auth/oidc/backchannel-logout"))
        .header("X-OIDC-Logout-Secret", oidc_secret)
        .json(&json!({"sub": "maxkey-uid-10086"}))
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(logout_res["matched_user"], true);
    assert_eq!(logout_res["revoked_sessions"], 1);

    let after_logout = client
        .get(format!("{base}/api/v1/auth/me"))
        .bearer_auth(&sso_token)
        .send()
        .await?;
    assert_eq!(after_logout.status(), StatusCode::UNAUTHORIZED);

    server.shutdown().await?;
    mock_task.abort();
    Ok(())
}
