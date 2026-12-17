use nndesk_protocol::{
    ControlMessage, FEAT_REMOTE_UI_TREE, Spake2HandshakeTranscript, decode_control_frame,
    encode_control_frame, spake2_client_start, spake2_server_start,
};

#[test]
fn spake2_ristretto_handshake_matches_only_for_same_password() {
    let context = b"session-demo-001";
    let client = spake2_client_start(b"correct-horse-battery-staple").expect("client start");
    let server = spake2_server_start(b"correct-horse-battery-staple").expect("server start");
    let client_message = client.message;
    let server_message = server.message;
    let client_key = client
        .finish(b"correct-horse-battery-staple", &server_message, context)
        .expect("client finish");
    let server_key = server
        .finish(b"correct-horse-battery-staple", &client_message, context)
        .expect("server finish");
    assert_eq!(client_key, server_key);
    assert_eq!(
        client_key.client_confirmation_mac(context),
        server_key.client_confirmation_mac(context)
    );

    // 错误口令在双方都无法得到相同会话密钥，且确认 MAC 不同。
    let bad_client = spake2_client_start(b"wrong-password").expect("bad client");
    let bad_server = spake2_server_start(b"correct-horse-battery-staple").expect("server");
    let bad_client_message = bad_client.message;
    let bad_server_message = bad_server.message;
    let bad_key = bad_client
        .finish(b"wrong-password", &bad_server_message, context)
        .expect("bad finish");
    let good_key = bad_server
        .finish(
            b"correct-horse-battery-staple",
            &bad_client_message,
            context,
        )
        .expect("good finish");
    assert_ne!(bad_key, good_key);

    // 非法压缩点必须拒绝。
    let malformed = [0xFFu8; 32];
    let probe_client = spake2_client_start(b"password").expect("client");
    assert!(
        probe_client
            .finish(b"password", &malformed, context)
            .is_err()
    );
}

#[test]
fn spake2_transcript_mutual_confirmation_and_mismatch_rejection() {
    let tx = Spake2HandshakeTranscript {
        server_nonce: [0x11; 32],
        client_nonce: [0x22; 16],
        client_ephemeral: [0x33; 32],
        server_ephemeral: [0x44; 32],
    };
    let client_key = tx.derive_session_key(b"correct-horse-battery-staple");
    let server_key = tx.derive_session_key(b"correct-horse-battery-staple");
    let wrong_key = tx.derive_session_key(b"wrong-password");

    assert_eq!(client_key, server_key);
    assert_ne!(client_key, wrong_key);

    let c_mac = tx.client_confirmation_mac(&client_key);
    let s_mac = tx.server_confirmation_mac(&server_key);
    assert_ne!(c_mac, s_mac);
    assert!(Spake2HandshakeTranscript::verify_mac_constant_time(
        &c_mac, &c_mac
    ));
    assert!(!Spake2HandshakeTranscript::verify_mac_constant_time(
        &c_mac,
        &tx.client_confirmation_mac(&wrong_key)
    ));
}

#[test]
fn ui_tree_request_and_response_wire_roundtrip() {
    let req = ControlMessage::UiTreeRequest {
        request_id: 42,
        max_nodes: 64,
    };
    assert_eq!(req.required_feature_bit(), FEAT_REMOTE_UI_TREE);
    let wire = encode_control_frame(&req).expect("encode UiTreeRequest");
    assert_eq!(
        decode_control_frame(&wire).expect("decode UiTreeRequest"),
        req
    );

    let resp = ControlMessage::UiTreeResponse {
        request_id: 42,
        window_title: "Settings".to_owned(),
        screen_width: 1920,
        screen_height: 1080,
        nodes_json: r#"[{"name":"OK"}]"#.to_owned(),
    };
    assert_eq!(resp.required_feature_bit(), FEAT_REMOTE_UI_TREE);
    let wire2 = encode_control_frame(&resp).expect("encode UiTreeResponse");
    assert_eq!(
        decode_control_frame(&wire2).expect("decode UiTreeResponse"),
        resp
    );
}
