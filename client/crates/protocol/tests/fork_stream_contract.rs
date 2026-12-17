//! Fork 协议保留区契约测试：高段特性位不与上游重叠，Fork 流帧编解码拒绝畸形输入。

use nndesk_protocol::{
    ControlMessage, DatagramPacket, FEAT_APP_ICONS, FEAT_FORK_FULL_RANGE_COLOR, FEAT_FORK_STREAM,
    FEAT_GAMEPAD_PASSTHROUGH,
    FEAT_LIVE_THUMBNAIL, FEAT_REMOTE_PRINT, FEAT_REMOTE_UI_TREE, FEAT_STANDALONE_APP,
    FEAT_STANDALONE_APP_CATALOG, FEAT_WHITEBOARD_ANNOTATION, FORK_FEATURE_BIT_MIN,
    FORK_FEATURE_BITS, FORK_STREAM_FLAG_IDEMPOTENT, FORK_STREAM_FRAME_VERSION,
    FORK_STREAM_HEADER_BYTES, FORK_STREAM_MAX_PAYLOAD_BYTES, ForkMessage, ForkStreamFrame,
    KNOWN_FEATURE_BITS, ProtocolError, WhiteboardEvent, WhiteboardPoint, decode_fork_stream_frame,
    encode_fork_stream_frame,
};

#[test]
fn gamepad_datagram_uses_high_tag_and_decodes_legacy_low_tag() {
    let packet = DatagramPacket::GamepadState {
        seq: 3,
        controller_index: 0,
        buttons: 0x0001,
        left_trigger: 10,
        right_trigger: 20,
        thumb_lx: 1,
        thumb_ly: -2,
        thumb_rx: 3,
        thumb_ry: -4,
    };
    let wire = packet.to_bytes().expect("encode gamepad");
    assert_eq!(wire[0], 0x80);
    assert_eq!(DatagramPacket::decode(&wire).expect("decode"), packet);
    let mut legacy = wire.clone();
    legacy[0] = 0x07;
    assert_eq!(
        DatagramPacket::decode(&legacy).expect("decode legacy"),
        packet
    );
}

#[test]
fn fork_feature_bits_live_in_reserved_high_region() {
    // 上游 v0.1.25 已占用的低位保持不变。
    assert_eq!(FEAT_STANDALONE_APP, 1 << 7);
    assert_eq!(FEAT_APP_ICONS, 1 << 8);
    assert_eq!(FEAT_STANDALONE_APP_CATALOG, 1 << 9);

    let fork_bits = [
        FEAT_WHITEBOARD_ANNOTATION,
        FEAT_REMOTE_PRINT,
        FEAT_LIVE_THUMBNAIL,
        FEAT_GAMEPAD_PASSTHROUGH,
        FEAT_REMOTE_UI_TREE,
    ];
    let mut combined = 0u64;
    for bit in fork_bits {
        assert!(bit.is_power_of_two());
        assert!(
            bit.trailing_zeros() >= FORK_FEATURE_BIT_MIN,
            "Fork 特性位 {bit:#x} 落在保留低段"
        );
        assert_eq!(combined & bit, 0, "Fork 特性位重复");
        combined |= bit;
    }
    assert_eq!(combined, FORK_FEATURE_BITS);
    assert_eq!(KNOWN_FEATURE_BITS & FORK_FEATURE_BITS, FORK_FEATURE_BITS);
    let upstream_reserved_mask = ((1u64 << 48) - 1) & !((1u64 << 15) - 1);
    assert_eq!(KNOWN_FEATURE_BITS & upstream_reserved_mask, 0);
    assert!(FEAT_FORK_STREAM.trailing_zeros() >= FORK_FEATURE_BIT_MIN);
    // Fork 流已接入传输层与宿主/主控控制循环，能力位对外宣告且与业务 Fork 位互不重叠。
    assert_ne!(KNOWN_FEATURE_BITS & FEAT_FORK_STREAM, 0);
    assert_eq!(FEAT_FORK_STREAM, 1 << 53);
    assert_eq!(FORK_FEATURE_BITS & FEAT_FORK_STREAM, 0);
    assert_ne!(KNOWN_FEATURE_BITS & FEAT_FORK_FULL_RANGE_COLOR, 0);
    assert_eq!(FEAT_FORK_FULL_RANGE_COLOR, 1 << 54);
    assert_eq!(FORK_FEATURE_BITS & FEAT_FORK_FULL_RANGE_COLOR, 0);
}

#[test]
fn fork_messages_round_trip_and_convert_with_legacy_control_variants() {
    let messages = [
        ForkMessage::WhiteboardEvent(WhiteboardEvent::Stroke {
            stroke_id: 7,
            display_id: 1,
            tool: nndesk_protocol::WhiteboardToolKind::Pen,
            color_argb: 0xFFFF0000,
            width_px: 4,
            points: vec![WhiteboardPoint {
                x_norm: 1,
                y_norm: 2,
            }],
        }),
        ForkMessage::RemotePrintRequest {
            job_id: 9,
            file_name: "demo.pdf".to_owned(),
            mime_type: "application/pdf".to_owned(),
            payload: vec![1, 2, 3],
        },
        ForkMessage::RemotePrintAck {
            job_id: 9,
            accepted: true,
            detail: Some("ok".to_owned()),
        },
        ForkMessage::ThumbnailRequest {
            width: 320,
            height: 180,
            quality: 72,
        },
        ForkMessage::ThumbnailFrame {
            display_id: 0,
            width: 320,
            height: 180,
            png_bytes: vec![0x89, b'P', b'N', b'G'],
            captured_at_ms: 1234,
        },
        ForkMessage::UiTreeRequest {
            request_id: 42,
            max_nodes: 64,
        },
        ForkMessage::UiTreeResponse {
            request_id: 42,
            window_title: "demo".to_owned(),
            screen_width: 1920,
            screen_height: 1080,
            nodes_json: "[]".to_owned(),
        },
    ];
    for message in messages {
        let frame = message.to_frame().expect("encode fork message");
        assert_eq!(frame.message_type, message.message_type());
        let wire = frame.encode().expect("wire frame");
        let (decoded_frame, consumed) = decode_fork_stream_frame(&wire)
            .expect("decode wire")
            .expect("complete frame");
        assert_eq!(consumed, wire.len());
        let decoded = ForkMessage::from_frame(&decoded_frame).expect("decode fork message");
        assert_eq!(decoded, message);
        let legacy: ControlMessage = message.clone().into_control();
        assert_eq!(
            ForkMessage::from_control(&legacy).expect("legacy conversion"),
            message
        );
    }
}

#[test]
fn fork_message_rejects_mismatched_type_and_oversized_payload() {
    let message = ForkMessage::UiTreeResponse {
        request_id: 1,
        window_title: "x".to_owned(),
        screen_width: 1,
        screen_height: 1,
        nodes_json: "[]".to_owned(),
    };
    let mut frame = message.to_frame().expect("frame");
    frame.message_type = 0x0006;
    assert!(matches!(
        ForkMessage::from_frame(&frame),
        Err(ProtocolError::InvalidPayload { .. })
    ));

    let oversized = ForkMessage::UiTreeResponse {
        request_id: 1,
        window_title: "x".to_owned(),
        screen_width: 1,
        screen_height: 1,
        nodes_json: "x".repeat(nndesk_protocol::MAX_UI_TREE_JSON_BYTES + 1),
    };
    assert!(matches!(
        oversized.to_frame(),
        Err(ProtocolError::PayloadTooLarge { .. })
    ));
}

#[test]
fn fork_frame_for_peer_falls_back_without_stream_capability() {
    let request = ControlMessage::UiTreeRequest {
        request_id: 5,
        max_nodes: 32,
    };
    assert_eq!(ForkMessage::frame_for_peer(&request, 0), None);
    let without_stream = KNOWN_FEATURE_BITS & !FEAT_FORK_STREAM;
    assert_eq!(ForkMessage::frame_for_peer(&request, without_stream), None);
    let with_stream = KNOWN_FEATURE_BITS | FEAT_FORK_STREAM;
    assert!(ForkMessage::frame_for_peer(&request, with_stream).is_some());
    let non_fork = ControlMessage::SetForceRelay { enabled: true };
    assert_eq!(ForkMessage::frame_for_peer(&non_fork, with_stream), None);
}

#[test]
fn fork_idempotency_flags_only_mark_replay_safe_messages() {
    let stroke = ForkMessage::WhiteboardEvent(WhiteboardEvent::Stroke {
        stroke_id: 1,
        display_id: 0,
        tool: nndesk_protocol::WhiteboardToolKind::Pen,
        color_argb: 0,
        width_px: 2,
        points: vec![WhiteboardPoint {
            x_norm: 1,
            y_norm: 2,
        }],
    });
    assert_ne!(
        stroke.to_frame().expect("stroke").flags & FORK_STREAM_FLAG_IDEMPOTENT,
        0
    );
    let undo = ForkMessage::WhiteboardEvent(WhiteboardEvent::Undo { display_id: 0 });
    assert_eq!(
        undo.to_frame().expect("undo").flags & FORK_STREAM_FLAG_IDEMPOTENT,
        0
    );
    let print = ForkMessage::RemotePrintRequest {
        job_id: 1,
        file_name: "a".to_owned(),
        mime_type: "text/plain".to_owned(),
        payload: vec![1],
    };
    assert_eq!(
        print.to_frame().expect("print").flags & FORK_STREAM_FLAG_IDEMPOTENT,
        0
    );
    let ui = ForkMessage::UiTreeRequest {
        request_id: 9,
        max_nodes: 16,
    };
    let first = ui.to_frame().expect("ui");
    let second = ui.to_frame().expect("ui again");
    assert_eq!(first, second);
    assert_ne!(first.flags & FORK_STREAM_FLAG_IDEMPOTENT, 0);
}

#[test]
fn fork_stream_frame_round_trips_and_handles_partial_stream() {
    let payload = vec![0xA5; 1024];
    let wire = encode_fork_stream_frame(0x0007, 0x0001, &payload).expect("encode");
    assert_eq!(wire[0], FORK_STREAM_FRAME_VERSION);
    assert_eq!(wire.len(), FORK_STREAM_HEADER_BYTES + payload.len());
    assert_eq!(
        decode_fork_stream_frame(&wire[..5]).expect("partial header"),
        None
    );
    assert_eq!(
        decode_fork_stream_frame(&wire[..wire.len() - 1]).expect("partial payload"),
        None
    );
    let (frame, consumed) = decode_fork_stream_frame(&wire)
        .expect("decode")
        .expect("full frame");
    assert_eq!(consumed, wire.len());
    assert_eq!(
        frame,
        ForkStreamFrame {
            version: FORK_STREAM_FRAME_VERSION,
            message_type: 0x0007,
            flags: 1,
            payload,
        }
    );
    assert_eq!(frame.encode().expect("re-encode"), wire);
}

#[test]
fn fork_stream_frame_rejects_unknown_version_oversize_and_overflowing_length() {
    let mut bad_version = encode_fork_stream_frame(1, 0, b"x").expect("encode");
    bad_version[0] = FORK_STREAM_FRAME_VERSION + 1;
    assert!(matches!(
        decode_fork_stream_frame(&bad_version),
        Err(ProtocolError::UnsupportedVersion { .. })
    ));

    let oversize = ForkStreamFrame::new(1, 0, vec![0u8; FORK_STREAM_MAX_PAYLOAD_BYTES + 1]);
    assert!(matches!(
        oversize.encode(),
        Err(ProtocolError::PayloadTooLarge { .. })
    ));

    let mut announced_oversize = vec![0u8; FORK_STREAM_HEADER_BYTES];
    announced_oversize[0] = FORK_STREAM_FRAME_VERSION;
    announced_oversize[5..9].copy_from_slice(&(u32::MAX).to_be_bytes());
    assert!(matches!(
        decode_fork_stream_frame(&announced_oversize),
        Err(ProtocolError::PayloadTooLarge { .. })
    ));
}
