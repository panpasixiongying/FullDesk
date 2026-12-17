//! Windows 系统服务控制面命名管道 IPC 帧编解码、上限防护与本机命名管道回环集成测试。
//!
//! @author kongweiguang

use nndesk_infrastructure::{
    HOST_CONTROL_PIPE_SDDL, HostAssistAuthModeDto, HostServiceAdoptPayload, HostServiceConfigPatch,
    HostServiceRequest, MAX_HOST_CONTROL_IPC_FRAME_BYTES, decode_host_ipc_frame,
    decode_host_secret_b64, encode_host_ipc_frame, encode_host_secret_b64,
};

#[test]
fn host_ipc_frame_roundtrip_and_length_guards() {
    let seed = [0x5Au8; 32];
    let b64 = encode_host_secret_b64(&seed);
    assert_eq!(decode_host_secret_b64(&b64).expect("decode b64"), seed);

    let req = HostServiceRequest::AdoptAndSync(HostServiceAdoptPayload {
        node_seed_b64: b64,
        config: HostServiceConfigPatch {
            device_name: Some("Office-PC".to_owned()),
            assist_auth_mode: Some(HostAssistAuthModeDto::Both),
            allow_file_transfer: Some(true),
            allow_same_account: Some(true),
            ..HostServiceConfigPatch::default()
        },
    });
    let framed = encode_host_ipc_frame(&req).expect("encode request");
    let decoded: HostServiceRequest = decode_host_ipc_frame(&framed).expect("decode request");
    assert_eq!(decoded, req);

    // 0 长度与超 256KiB 长度帧必须 fail-closed 拒绝
    assert!(decode_host_ipc_frame::<HostServiceRequest>(&[0, 0, 0, 0]).is_err());
    let oversized_len = ((MAX_HOST_CONTROL_IPC_FRAME_BYTES + 1) as u32).to_le_bytes();
    assert!(decode_host_ipc_frame::<HostServiceRequest>(&oversized_len).is_err());
    assert!(HOST_CONTROL_PIPE_SDDL.contains("(A;;GA;;;SY)"));
    assert!(HOST_CONTROL_PIPE_SDDL.contains("(A;;GA;;;BA)"));
    assert!(HOST_CONTROL_PIPE_SDDL.contains("(A;;GA;;;IU)"));
}

#[cfg(windows)]
#[tokio::test]
async fn host_control_named_pipe_roundtrip_succeeds_with_self_client_verification() {
    use std::time::Duration;

    use nndesk_domain::{AccessMode, DeviceOs, EndpointIdentity, SessionId};
    use nndesk_infrastructure::{
        HostIncomingControllerDto, HostServiceResponse, HostServiceSnapshot,
        create_host_control_pipe_server, read_host_ipc_frame, send_host_control_request,
        verify_host_control_pipe_client, write_host_ipc_frame,
    };

    let pipe_name = format!(r"\\.\pipe\nndesk-test-host-ctrl-{}", uuid::Uuid::new_v4());
    let server = create_host_control_pipe_server(&pipe_name, true).expect("create server pipe");
    let expected_ep = EndpointIdentity::parse("a".repeat(64)).expect("valid ep");
    let expected_snap = HostServiceSnapshot {
        endpoint_id: expected_ep.clone(),
        direct_addrs: vec!["127.0.0.1:4567".to_owned()],
        relay_url: Some("https://relay.example.com".to_owned()),
        relay_connected: true,
        observed_public_addrs: 1,
        relay_last_error: None,
        host_name: "Test-Host".to_owned(),
        current_pin: "654321".to_owned(),
        allow_incoming: true,
        allow_lan_passwordless: true,
        allow_file_transfer: true,
        identity_adopted: true,
        incoming_controllers: vec![HostIncomingControllerDto {
            session_id: SessionId::new(),
            peer_endpoint: EndpointIdentity::parse("b".repeat(64)).expect("peer ep"),
            client_name: "MacBook".to_owned(),
            client_os: DeviceOs::MacOs,
            access_mode: AccessMode::FullControl,
            same_account: true,
            connected_secs: 12,
        }],
        host_version: "1.0.0".to_owned(),
        host_binary_path: r"C:\Program Files\nnDesk\nndesk-host.exe".to_owned(),
        host_binary_fingerprint: "deadbeef".to_owned(),
    };
    let snap_for_server = expected_snap.clone();

    let srv_task = tokio::spawn(async move {
        let mut pipe = server;
        pipe.connect().await.expect("accept pipe client");
        verify_host_control_pipe_client(&pipe, true).expect("verify self client");
        let req: HostServiceRequest = read_host_ipc_frame(&mut pipe)
            .await
            .expect("read req")
            .expect("some req");
        assert_eq!(req, HostServiceRequest::GetSnapshot);
        write_host_ipc_frame(&mut pipe, &HostServiceResponse::Snapshot(snap_for_server))
            .await
            .expect("write resp");
    });

    let resp = send_host_control_request(
        &pipe_name,
        &HostServiceRequest::GetSnapshot,
        Duration::from_secs(3),
    )
    .await
    .expect("send request");
    srv_task.await.expect("server join");

    assert_eq!(resp, HostServiceResponse::Snapshot(expected_snap));
}

#[test]
fn parse_service_binary_path_handles_quoted_and_unquoted_windows_paths() {
    use std::path::PathBuf;
    use nndesk_infrastructure::parse_service_binary_path;

    assert_eq!(
        parse_service_binary_path(
            r#""C:\Program Files\nnDesk\nndesk-host.exe" --run-service --service-name NNDeskHostService"#
        ),
        Some(PathBuf::from(r"C:\Program Files\nnDesk\nndesk-host.exe"))
    );
    assert_eq!(
        parse_service_binary_path(
            r#"C:\Program Files\nnDesk\nndesk-host.exe --run-service"#
        ),
        Some(PathBuf::from(r"C:\Program Files\nnDesk\nndesk-host.exe"))
    );
    assert_eq!(parse_service_binary_path("   "), None);
}

#[test]
fn evaluate_host_service_sync_detects_fingerprint_and_legacy_service_mismatch() {
    use std::path::Path;
    use nndesk_infrastructure::evaluate_host_service_sync;

    let old_path = Path::new(r"C:\Program Files\nnDesk\nndesk-host.exe");
    let new_path = Path::new(r"C:\Users\master\Desktop\uu开发\nndesk-pro\dist\nndesk-host.exe");

    // 1. 指纹不一致（即使版本串相同）必须触发热更新
    let mismatch = evaluate_host_service_sync(
        Some("1.0.0"),
        Some("aaaa1111bbbb2222"),
        Some(old_path),
        "1.0.0",
        Some("cccc3333dddd4444"),
        Some(new_path),
    );
    assert!(mismatch.needs_upgrade);
    assert!(mismatch.reason.as_deref().unwrap_or("").contains("指纹"));

    // 2. 老版本未上报版本与指纹时必须触发热更新
    let legacy = evaluate_host_service_sync(
        None,
        None,
        Some(old_path),
        "1.0.0",
        Some("cccc3333dddd4444"),
        Some(new_path),
    );
    assert!(legacy.needs_upgrade);
    assert!(legacy.reason.as_deref().unwrap_or("").contains("旧版"));

    // 3. 指纹完全一致时无需热更新
    let matched = evaluate_host_service_sync(
        Some("1.0.0"),
        Some("CCCC3333DDDD4444"),
        Some(new_path),
        "1.0.0",
        Some("cccc3333dddd4444"),
        Some(new_path),
    );
    assert!(!matched.needs_upgrade);
    assert!(matched.reason.is_none());
}

#[test]
fn build_windows_rst_guard_netsh_args_validates_ipv4_and_blocks_injection() {
    use nndesk_infrastructure::{
        FAKETCP_RST_RULE_NAME, build_windows_rst_guard_delete_args,
        build_windows_rst_guard_netsh_args,
    };

    let ok = build_windows_rst_guard_netsh_args("203.0.113.42", 443).expect("valid ipv4");
    assert!(ok.contains(FAKETCP_RST_RULE_NAME));
    assert!(ok.contains("remoteip=203.0.113.42"));
    assert!(ok.contains("remoteport=443"));

    assert!(build_windows_rst_guard_netsh_args("203.0.113.42 & calc.exe", 443).is_err());
    assert!(build_windows_rst_guard_netsh_args("not-an-ip", 443).is_err());
    assert!(build_windows_rst_guard_delete_args().contains(FAKETCP_RST_RULE_NAME));
}
