//! 上游线缆快照：锁定未迁移的 ControlMessage / DatagramPacket / BulkFrame 固定字节布局，
//! 并确认旧本地 ControlMessage 变体仍可解码（仅兼容、不再作为新发送路径）。
//!
//! @author kongweiguang

use nndesk_protocol::{
    BulkChannelKind, BulkFrame, ControlMessage, DatagramPacket, PortForwardFrame, WhiteboardEvent,
    bulk::encode_bulk_frame, decode_control_frame, encode_control_frame,
};

#[test]
fn upstream_wire_bytes_are_frozen() {
    let ping = encode_control_frame(&ControlMessage::Ping {
        seq: 1,
        client_ts_us: 2,
    })
    .expect("encode ping");
    assert_eq!(ping, [0x00, 0x00, 0x00, 0x03, 0x16, 0x01, 0x02]);

    let mouse = DatagramPacket::MouseMove {
        seq: 1,
        display_id: 0,
        x_norm: 100,
        y_norm: 200,
    }
    .to_bytes()
    .expect("encode mouse");
    assert_eq!(
        mouse,
        [
            0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x64, 0x00, 0xC8
        ]
    );

    let bulk = encode_bulk_frame(&BulkFrame::PortForward(PortForwardFrame::Data {
        stream_id: 1,
        payload: vec![0xAA],
    }))
    .expect("encode bulk");
    assert_eq!(bulk, [0x00, 0x00, 0x00, 0x05, 0x01, 0x02, 0x01, 0x01, 0xAA]);
    assert_eq!(BulkChannelKind::FileBrowser as u8, 4);
}

#[test]
fn legacy_local_control_variants_remain_decodable() {
    let legacy = [
        ControlMessage::WhiteboardEvent(WhiteboardEvent::Clear { display_id: 0 }),
        ControlMessage::RemotePrintRequest {
            job_id: 1,
            file_name: "legacy.pdf".to_owned(),
            mime_type: "application/pdf".to_owned(),
            payload: vec![1, 2],
        },
        ControlMessage::RemotePrintAck {
            job_id: 1,
            accepted: false,
            detail: Some("legacy".to_owned()),
        },
        ControlMessage::ThumbnailRequest {
            width: 320,
            height: 180,
            quality: 72,
        },
        ControlMessage::ThumbnailFrame {
            display_id: 0,
            width: 1,
            height: 1,
            png_bytes: vec![1, 2, 3],
            captured_at_ms: 1,
        },
        ControlMessage::UiTreeRequest {
            request_id: 1,
            max_nodes: 8,
        },
        ControlMessage::UiTreeResponse {
            request_id: 1,
            window_title: "legacy".to_owned(),
            screen_width: 1920,
            screen_height: 1080,
            nodes_json: "[]".to_owned(),
        },
    ];
    for message in legacy {
        let framed = encode_control_frame(&message).expect("encode legacy");
        assert_eq!(
            decode_control_frame(&framed).expect("decode legacy"),
            message
        );
    }
}
