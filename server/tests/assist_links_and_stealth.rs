//! 一次性限时协助链接（`POST/GET /api/v1/assist-links`）与抗扫描隐身敲门中间件（`--stealth-knock-token`）集成测试。

use std::{net::SocketAddr, time::Duration};

use nndesk_server::{
    RunningServer,
    config::{RegistrationMode, ServerConfig},
    security::PasswordHashParams,
};
use serde_json::{Value, json};

#[tokio::test]
async fn assist_links_single_use_and_stealth_knock_guard_work() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let tmp = tempfile::tempdir().expect("tempdir");
    let config = ServerConfig {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        data_dir: tmp.path().to_path_buf(),
        disable_embedded_relay: true,
        disable_embedded_stun: true,
        public_relay_url: Some("https://relay-stealth.example.com".to_owned()),
        registration_mode: RegistrationMode::Open,
        heartbeat_ttl: Duration::from_secs(90),
        session_ttl: Duration::from_secs(3600),
        stealth_knock_token: Some("top-secret-knock-2026".to_owned()),
        require_assist_signal_tokens: true,
        ..ServerConfig::default()
    };

    let fast_params = PasswordHashParams {
        memory_kib: 8 * 1024,
        iterations: 1,
        parallelism: 1,
    };
    let server = RunningServer::start_with_password_params(config, fast_params)
        .await
        .expect("start stealth server");
    let base = server.http_base_url();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1) 未带敲门头的公网扫描器探测必须返回空体 404（隐身）
    let probe = client
        .get(format!("{base}/api/v1/health"))
        .send()
        .await
        .expect("probe without knock");
    assert_eq!(probe.status(), reqwest::StatusCode::NOT_FOUND);
    assert!(probe.text().await.unwrap().is_empty());

    // 2) 带正确敲门头后正常注册账号并获取 Bearer Token
    let reg: Value = client
        .post(format!("{base}/api/v1/auth/register"))
        .header("X-NNDesk-Knock", "top-secret-knock-2026")
        .json(&json!({ "username": "alice_ops", "password": "StrongPassword!2026" }))
        .send()
        .await
        .expect("register")
        .json()
        .await
        .expect("register json");
    let bearer = reg["token"].as_str().expect("bearer token").to_owned();

    // 3) 签发一次性限时临时协助链接（max_uses = 1）
    let created: Value = client
        .post(format!("{base}/api/v1/assist-links"))
        .header("X-NNDesk-Knock", "top-secret-knock-2026")
        .header("Authorization", format!("Bearer {bearer}"))
        .json(&json!({
            "device_name": "Ops-Mac-01",
            "ticket": "nndesk://ticket-demo-001",
            "access_mode": "view_only",
            "ttl_secs": 300,
            "max_uses": 1
        }))
        .send()
        .await
        .expect("create assist link")
        .json()
        .await
        .expect("create json");
    let code = created["code"].as_str().expect("code");
    let host_signal_token = created["host_signal_token"]
        .as_str()
        .expect("host signal token")
        .to_owned();
    let viewer_signal_token = created["viewer_signal_token"]
        .as_str()
        .expect("viewer signal token")
        .to_owned();
    assert_eq!(created["access_mode"], "view_only");
    assert_eq!(created["share_path"], format!("/web/?assist={code}"));

    // 3.1) 协助房间信令绑定角色令牌：缺失/错角色令牌必须 403，正确令牌可发布与拉取。
    let room = code;
    let no_token = client
        .post(format!("{base}/api/v1/webrtc/signal/{room}"))
        .header("X-NNDesk-Knock", "top-secret-knock-2026")
        .json(&json!({ "role": "viewer", "kind": "offer", "payload": "v=0" }))
        .send()
        .await
        .unwrap();
    assert_eq!(no_token.status(), reqwest::StatusCode::FORBIDDEN);
    let wrong_role = client
        .post(format!("{base}/api/v1/webrtc/signal/{room}"))
        .header("X-NNDesk-Knock", "top-secret-knock-2026")
        .json(&json!({
            "role": "host",
            "kind": "answer",
            "payload": "v=0",
            "token": viewer_signal_token
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_role.status(), reqwest::StatusCode::FORBIDDEN);
    let with_viewer_token = client
        .post(format!("{base}/api/v1/webrtc/signal/{room}"))
        .header("X-NNDesk-Knock", "top-secret-knock-2026")
        .json(&json!({
            "role": "viewer",
            "kind": "offer",
            "payload": "v=0",
            "token": viewer_signal_token
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(with_viewer_token.status(), reqwest::StatusCode::CREATED);
    let host_poll = client
        .get(format!(
            "{base}/api/v1/webrtc/signal/{room}?role=host&after=0&token={host_signal_token}"
        ))
        .header("X-NNDesk-Knock", "top-secret-knock-2026")
        .send()
        .await
        .unwrap();
    assert_eq!(host_poll.status(), reqwest::StatusCode::OK);
    let host_poll: Value = host_poll.json().await.unwrap();
    assert_eq!(host_poll["signals"].as_array().unwrap().len(), 1);
    let poll_without_token = client
        .get(format!(
            "{base}/api/v1/webrtc/signal/{room}?role=viewer&after=0"
        ))
        .header("X-NNDesk-Knock", "top-secret-knock-2026")
        .send()
        .await
        .unwrap();
    assert_eq!(poll_without_token.status(), reqwest::StatusCode::FORBIDDEN);

    // 4) 首次核销成功并立即焚毁
    let redeemed: Value = client
        .get(format!("{base}/api/v1/assist-links/{code}"))
        .header("X-NNDesk-Knock", "top-secret-knock-2026")
        .send()
        .await
        .expect("redeem 1")
        .json()
        .await
        .expect("redeem json");
    assert_eq!(redeemed["device_name"], "Ops-Mac-01");
    assert_eq!(redeemed["ticket"], "nndesk://ticket-demo-001");
    assert_eq!(redeemed["remaining_uses"], 0);

    // 5) 二次核销必须返回 404
    let second = client
        .get(format!("{base}/api/v1/assist-links/{code}"))
        .header("X-NNDesk-Knock", "top-secret-knock-2026")
        .send()
        .await
        .expect("redeem 2");
    assert_eq!(second.status(), reqwest::StatusCode::NOT_FOUND);

    server.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn legacy_clients_without_signal_tokens_remain_compatible_by_default() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let tmp = tempfile::tempdir().expect("tempdir");
    let config = ServerConfig {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        data_dir: tmp.path().to_path_buf(),
        disable_embedded_relay: true,
        disable_embedded_stun: true,
        registration_mode: RegistrationMode::Open,
        ..ServerConfig::default()
    };
    assert!(!config.require_assist_signal_tokens);
    let fast_params = PasswordHashParams {
        memory_kib: 8 * 1024,
        iterations: 1,
        parallelism: 1,
    };
    let server = RunningServer::start_with_password_params(config, fast_params)
        .await
        .expect("start legacy compat server");
    let base = server.http_base_url();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let reg: Value = client
        .post(format!("{base}/api/v1/auth/register"))
        .json(&json!({ "username": "bob_legacy", "password": "StrongPassword!2026" }))
        .send()
        .await
        .expect("register")
        .json()
        .await
        .expect("register json");
    let bearer = reg["token"].as_str().expect("bearer token").to_owned();
    let created: Value = client
        .post(format!("{base}/api/v1/assist-links"))
        .header("Authorization", format!("Bearer {bearer}"))
        .json(&json!({
            "device_name": "Legacy-Ops",
            "ticket": "nndesk://legacy",
            "access_mode": "view_only",
            "ttl_secs": 300,
            "max_uses": 1
        }))
        .send()
        .await
        .expect("create assist link")
        .json()
        .await
        .expect("create json");
    let code = created["code"].as_str().expect("code");
    assert!(created["viewer_signal_token"].is_string());
    // 官方客户端（未发送 token）在默认兼容模式下仍可发布/拉取旧房间信令。
    let publish = client
        .post(format!("{base}/api/v1/webrtc/signal/{code}"))
        .json(&json!({ "role": "viewer", "kind": "offer", "payload": "v=0" }))
        .send()
        .await
        .unwrap();
    assert_eq!(publish.status(), reqwest::StatusCode::CREATED);
    let poll = client
        .get(format!(
            "{base}/api/v1/webrtc/signal/{code}?role=host&after=0"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(poll.status(), reqwest::StatusCode::OK);
    let body: Value = poll.json().await.unwrap();
    assert_eq!(body["signals"].as_array().unwrap().len(), 1);
    server.shutdown().await.expect("shutdown");
}
