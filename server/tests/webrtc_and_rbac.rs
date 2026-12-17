//! WebRTC 房间信令中继、SQLite 协助链接跨重启持久化与团队设备分组 RBAC 集成测试。

use std::{net::SocketAddr, time::Duration};

use nndesk_server::{
    RunningServer,
    config::{RegistrationMode, ServerConfig},
    security::PasswordHashParams,
};
use serde_json::{Value, json};

fn test_config(dir: &std::path::Path) -> ServerConfig {
    ServerConfig {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        data_dir: dir.to_path_buf(),
        disable_embedded_relay: true,
        disable_embedded_stun: true,
        public_relay_url: Some("https://relay-rbac.example.com".to_owned()),
        registration_mode: RegistrationMode::Open,
        heartbeat_ttl: Duration::from_secs(90),
        session_ttl: Duration::from_secs(3600),
        ..ServerConfig::default()
    }
}

fn fast_params() -> PasswordHashParams {
    PasswordHashParams {
        memory_kib: 8 * 1024,
        iterations: 1,
        parallelism: 1,
    }
}

#[tokio::test]
async fn webrtc_signaling_relay_and_rbac_groups_end_to_end() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let tmp = tempfile::tempdir().expect("tempdir");
    let server = RunningServer::start_with_password_params(test_config(tmp.path()), fast_params())
        .await
        .expect("start server");
    let base = server.http_base_url();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1) WebRTC 信令交换：viewer 发 offer -> host 拉取 -> host 发 answer -> viewer 拉取
    let pub_offer = client
        .post(format!("{base}/api/v1/webrtc/signal/room-alpha-2026"))
        .json(&json!({ "role": "viewer", "kind": "offer", "payload": "v=0\r\no=viewer" }))
        .send()
        .await
        .expect("post offer");
    assert_eq!(pub_offer.status(), reqwest::StatusCode::CREATED);

    let host_polled: Value = client
        .get(format!(
            "{base}/api/v1/webrtc/signal/room-alpha-2026?role=host&after=0"
        ))
        .send()
        .await
        .expect("host poll")
        .json()
        .await
        .expect("host poll json");
    assert_eq!(host_polled["signals"].as_array().unwrap().len(), 1);
    assert_eq!(host_polled["signals"][0]["kind"], "offer");

    let pub_answer = client
        .post(format!("{base}/api/v1/webrtc/signal/room-alpha-2026"))
        .json(&json!({ "role": "host", "kind": "answer", "payload": "v=0\r\no=host" }))
        .send()
        .await
        .expect("post answer");
    assert_eq!(pub_answer.status(), reqwest::StatusCode::CREATED);

    let viewer_polled: Value = client
        .get(format!(
            "{base}/api/v1/webrtc/signal/room-alpha-2026?role=viewer&after=0"
        ))
        .send()
        .await
        .expect("viewer poll")
        .json()
        .await
        .expect("viewer poll json");
    assert_eq!(viewer_polled["signals"].as_array().unwrap().len(), 1);
    assert_eq!(viewer_polled["signals"][0]["kind"], "answer");

    // 2) RBAC 团队设备分组：owner 创建组 -> 绑定设备 -> 授予 bob 只读 viewer 角色 -> bob 无法写但可读
    let owner_reg: Value = client
        .post(format!("{base}/api/v1/auth/register"))
        .json(&json!({ "username": "team_owner", "password": "StrongPassword!2026" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let owner_token = owner_reg["token"].as_str().unwrap().to_owned();

    let viewer_reg: Value = client
        .post(format!("{base}/api/v1/auth/register"))
        .json(&json!({ "username": "bob_viewer", "password": "StrongPassword!2026" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let viewer_token = viewer_reg["token"].as_str().unwrap().to_owned();

    let created_group: Value = client
        .post(format!("{base}/api/v1/groups"))
        .header("Authorization", format!("Bearer {owner_token}"))
        .json(&json!({ "name": "核心运维组" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let group_id = created_group["id"].as_str().unwrap().to_owned();
    assert_eq!(created_group["my_role"], "owner");
    assert_eq!(created_group["can_manage"], true);

    let add_member = client
        .post(format!("{base}/api/v1/groups/{group_id}/members"))
        .header("Authorization", format!("Bearer {owner_token}"))
        .json(&json!({ "username": "bob_viewer", "role": "viewer" }))
        .send()
        .await
        .unwrap();
    assert_eq!(add_member.status(), reqwest::StatusCode::OK);

    let bind_dev = client
        .post(format!("{base}/api/v1/groups/{group_id}/devices"))
        .header("Authorization", format!("Bearer {owner_token}"))
        .json(&json!({ "endpoint_id": "ep-prod-01" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bind_dev.status(), reqwest::StatusCode::CREATED);

    // viewer 尝试绑定设备必须被 RBAC 403 拒绝
    let forbidden_bind = client
        .post(format!("{base}/api/v1/groups/{group_id}/devices"))
        .header("Authorization", format!("Bearer {viewer_token}"))
        .json(&json!({ "endpoint_id": "ep-rogue-99" }))
        .send()
        .await
        .unwrap();
    assert_eq!(forbidden_bind.status(), reqwest::StatusCode::FORBIDDEN);

    // viewer 可以列出组内设备，且权限位精确反映 can_view=true, can_control=false, can_manage=false
    let bob_devs: Value = client
        .get(format!("{base}/api/v1/groups/{group_id}/devices"))
        .header("Authorization", format!("Bearer {viewer_token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(bob_devs["my_role"], "viewer");
    assert_eq!(bob_devs["can_view"], true);
    assert_eq!(bob_devs["can_control"], false);
    assert_eq!(bob_devs["can_manage"], false);
    assert_eq!(bob_devs["devices"].as_array().unwrap().len(), 1);
    assert_eq!(bob_devs["devices"][0]["endpoint_id"], "ep-prod-01");

    // 3) 签发临时协助链接，重启服务端后仍可核销（验证 SQLite 持久化）
    let created_link: Value = client
        .post(format!("{base}/api/v1/assist-links"))
        .header("Authorization", format!("Bearer {owner_token}"))
        .json(&json!({
            "device_name": "Prod-Host-01",
            "ticket": "nndesk://persist-test",
            "access_mode": "full_control",
            "ttl_secs": 300,
            "max_uses": 1
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code = created_link["code"].as_str().unwrap().to_owned();

    server.shutdown().await.expect("shutdown server");

    let restarted =
        RunningServer::start_with_password_params(test_config(tmp.path()), fast_params())
            .await
            .expect("restart server");
    let base2 = restarted.http_base_url();
    let redeemed: Value = client
        .get(format!("{base2}/api/v1/assist-links/{code}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(redeemed["device_name"], "Prod-Host-01");
    assert_eq!(redeemed["ticket"], "nndesk://persist-test");
    assert_eq!(redeemed["remaining_uses"], 0);

    restarted
        .shutdown()
        .await
        .expect("shutdown restarted server");
}
