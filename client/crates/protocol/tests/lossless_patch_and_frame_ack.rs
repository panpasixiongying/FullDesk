//! 静帧无损补丁容器、帧标志位、FrameAck 背压回包与 Fork 55/56/57 能力位线缆契约测试。
//!
//! @author kongweiguang

use nndesk_protocol::{
    DEFAULT_STILL_PATCH_BUDGET_BYTES, DatagramPacket, FEAT_FORK_AVC444V2_DUAL_420,
    FEAT_FORK_FRAME_ACK_BACKPRESSURE, FEAT_FORK_FULL_RANGE_COLOR, FEAT_FORK_STILL_LOSSLESS_PATCH,
    FEAT_FORK_STREAM, FORK_FEATURE_BIT_MIN, FORK_FEATURE_BITS, FrameFlags, KNOWN_FEATURE_BITS,
    MAX_STILL_PATCH_PAYLOAD_BYTES, MAX_STILL_PATCH_TILES, ProtocolError, STILL_PATCH_HEADER_BYTES,
    STILL_PATCH_MAGIC, STILL_PATCH_TILE_HEADER_BYTES, STILL_PATCH_VERSION, StillLosslessPatch,
    StillLosslessTile, StillPatchEncoding, VideoFrameHeader, WireVideoCodec,
};

#[test]
fn still_lossless_patch_roundtrip_and_buffer_reuse() {
    let patch = StillLosslessPatch {
        encoding: StillPatchEncoding::Qoi,
        full_width: 1920,
        full_height: 1080,
        tiles: vec![
            StillLosslessTile {
                x: 16,
                y: 32,
                width: 128,
                height: 64,
                payload: vec![b'q', b'o', b'i', b'f', 1, 2, 3, 4],
            },
            StillLosslessTile {
                x: 1000,
                y: 500,
                width: 920,
                height: 580,
                payload: vec![0xAA; 32],
            },
        ],
    };

    let wire = patch.to_bytes().expect("encode still patch");
    let expected_len = STILL_PATCH_HEADER_BYTES
        + (STILL_PATCH_TILE_HEADER_BYTES + 8)
        + (STILL_PATCH_TILE_HEADER_BYTES + 32);
    assert_eq!(wire.len(), expected_len);
    assert_eq!(&wire[0..4], &STILL_PATCH_MAGIC);
    assert_eq!(wire[4], STILL_PATCH_VERSION);
    assert_eq!(wire[5], StillPatchEncoding::Qoi as u8);
    assert_eq!(DEFAULT_STILL_PATCH_BUDGET_BYTES, 400 * 1024);

    let decoded = StillLosslessPatch::decode(&wire).expect("decode still patch");
    assert_eq!(decoded, patch);

    // 验证 encode_into 复用缓冲区时会清空旧内容并产出完全一致的线缆字节。
    let mut reused = vec![0xFF; 128];
    patch.encode_into(&mut reused).expect("encode_into");
    assert_eq!(reused, wire);
}

#[test]
fn still_lossless_patch_rejects_out_of_bounds_and_invalid_tiles() {
    let oob_x = StillLosslessPatch {
        encoding: StillPatchEncoding::Qoi,
        full_width: 100,
        full_height: 100,
        tiles: vec![StillLosslessTile {
            x: 60,
            y: 0,
            width: 41,
            height: 10,
            payload: vec![1],
        }],
    };
    assert!(matches!(
        oob_x.to_bytes(),
        Err(ProtocolError::InvalidPayload { .. })
    ));

    let oob_y = StillLosslessPatch {
        encoding: StillPatchEncoding::Qoi,
        full_width: 100,
        full_height: 100,
        tiles: vec![StillLosslessTile {
            x: 0,
            y: 95,
            width: 10,
            height: 6,
            payload: vec![1],
        }],
    };
    assert!(matches!(
        oob_y.to_bytes(),
        Err(ProtocolError::InvalidPayload { .. })
    ));

    let overflow_x = StillLosslessPatch {
        encoding: StillPatchEncoding::Qoi,
        full_width: 100,
        full_height: 100,
        tiles: vec![StillLosslessTile {
            x: u32::MAX,
            y: 0,
            width: 2,
            height: 2,
            payload: vec![1],
        }],
    };
    assert!(matches!(
        overflow_x.to_bytes(),
        Err(ProtocolError::InvalidPayload { .. })
    ));

    let zero_canvas = StillLosslessPatch {
        encoding: StillPatchEncoding::Qoi,
        full_width: 0,
        full_height: 100,
        tiles: vec![StillLosslessTile {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            payload: vec![1],
        }],
    };
    assert!(matches!(
        zero_canvas.validate(),
        Err(ProtocolError::InvalidPayload { .. })
    ));

    let empty_tiles = StillLosslessPatch {
        encoding: StillPatchEncoding::Qoi,
        full_width: 100,
        full_height: 100,
        tiles: Vec::new(),
    };
    assert!(matches!(
        empty_tiles.validate(),
        Err(ProtocolError::InvalidPayload { .. })
    ));

    let too_many_tiles = StillLosslessPatch {
        encoding: StillPatchEncoding::Qoi,
        full_width: 1000,
        full_height: 1000,
        tiles: (0..=MAX_STILL_PATCH_TILES)
            .map(|i| StillLosslessTile {
                x: i as u32,
                y: 0,
                width: 1,
                height: 1,
                payload: vec![1],
            })
            .collect(),
    };
    assert!(matches!(
        too_many_tiles.validate(),
        Err(ProtocolError::InvalidPayload { .. })
    ));
}

#[test]
fn still_lossless_patch_rejects_oversized_trailing_and_corrupted_wire() {
    let oversized_tile = StillLosslessPatch {
        encoding: StillPatchEncoding::Qoi,
        full_width: 1920,
        full_height: 1080,
        tiles: vec![StillLosslessTile {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            payload: vec![0x55; MAX_STILL_PATCH_PAYLOAD_BYTES],
        }],
    };
    assert!(matches!(
        oversized_tile.validate(),
        Err(ProtocolError::PayloadTooLarge { .. })
    ));

    let oversized_raw = vec![0u8; MAX_STILL_PATCH_PAYLOAD_BYTES + 1];
    assert!(matches!(
        StillLosslessPatch::decode(&oversized_raw),
        Err(ProtocolError::PayloadTooLarge { .. })
    ));

    let valid = StillLosslessPatch {
        encoding: StillPatchEncoding::Qoi,
        full_width: 64,
        full_height: 64,
        tiles: vec![StillLosslessTile {
            x: 0,
            y: 0,
            width: 16,
            height: 16,
            payload: vec![1, 2, 3, 4],
        }],
    };
    let wire = valid.to_bytes().expect("encode valid");

    // 尾随垃圾字节必须拒绝。
    let mut with_trailing = wire.clone();
    with_trailing.push(0x00);
    assert!(matches!(
        StillLosslessPatch::decode(&with_trailing),
        Err(ProtocolError::InvalidPayload { .. })
    ));

    // 魔数错误。
    let mut bad_magic = wire.clone();
    bad_magic[0] = b'X';
    assert!(matches!(
        StillLosslessPatch::decode(&bad_magic),
        Err(ProtocolError::InvalidPayload { .. })
    ));

    // 版本不支持。
    let mut bad_ver = wire.clone();
    bad_ver[4] = STILL_PATCH_VERSION + 1;
    assert!(matches!(
        StillLosslessPatch::decode(&bad_ver),
        Err(ProtocolError::UnsupportedVersion { .. })
    ));

    // 未知编码标签。
    let mut bad_enc = wire.clone();
    bad_enc[5] = 99;
    assert!(matches!(
        StillLosslessPatch::decode(&bad_enc),
        Err(ProtocolError::InvalidTag {
            kind: "still_patch_encoding",
            tag: 99
        })
    ));

    // 截断载荷与截断帧头。
    assert!(matches!(
        StillLosslessPatch::decode(&wire[..STILL_PATCH_HEADER_BYTES - 1]),
        Err(ProtocolError::BufferTooShort { .. })
    ));
    assert!(matches!(
        StillLosslessPatch::decode(&wire[..wire.len() - 1]),
        Err(ProtocolError::BufferTooShort { .. })
    ));
}

#[test]
fn frame_flags_still_lossless_and_dual_420_roundtrip_and_reject_reserved_bit() {
    assert_eq!(FrameFlags::STILL_LOSSLESS_PATCH, 1 << 5);
    assert_eq!(FrameFlags::DUAL_420_CHROMA_444, 1 << 6);

    let patch_flags = FrameFlags::empty()
        .with(FrameFlags::STILL_LOSSLESS_PATCH)
        .with(FrameFlags::END_OF_ACCESS_UNIT);
    assert!(patch_flags.is_still_lossless_patch());
    assert!(patch_flags.is_end_of_access_unit());
    assert!(!patch_flags.is_dual_420_chroma_444());
    assert!(!patch_flags.is_key_frame());

    let dual_flags = FrameFlags::empty()
        .with(FrameFlags::DUAL_420_CHROMA_444)
        .with(FrameFlags::CHROMA_444)
        .with(FrameFlags::END_OF_ACCESS_UNIT);
    assert!(dual_flags.is_dual_420_chroma_444());
    assert!(dual_flags.is_chroma_444());
    assert!(!dual_flags.is_still_lossless_patch());

    let hdr = VideoFrameHeader::new(42, 123_456, 1, WireVideoCodec::Hevc, patch_flags, 1024)
        .with_encode_time_us(850);
    let bytes = hdr.to_bytes().expect("encode header");
    let decoded = VideoFrameHeader::decode(&bytes).expect("decode header");
    assert_eq!(decoded, hdr);
    assert!(
        decoded
            .frame_flags()
            .expect("valid flags")
            .is_still_lossless_patch()
    );

    // 未定义最高位 1 << 7 必须拒绝。
    assert!(matches!(
        FrameFlags::from_bits(1 << 7),
        Err(ProtocolError::InvalidFlags { bits: 0x80 })
    ));
}

#[test]
fn frame_ack_datagram_exact_19_bytes_roundtrip_and_rejects_malformed() {
    let ack = DatagramPacket::FrameAck {
        display_id: 2,
        last_rendered_frame_seq: 0x0102_0304_0506_0708,
        decode_queue_depth: 5,
        render_time_us: 4_321,
        dropped_since_last_ack: 3,
    };

    let wire = ack.to_bytes().expect("encode frame ack");
    assert_eq!(wire.len(), 19);
    assert_eq!(wire[0], 0x81);
    assert_eq!(
        DatagramPacket::decode(&wire).expect("decode frame ack"),
        ack
    );

    // 截断（18 字节）返回 BufferTooShort。
    assert!(matches!(
        DatagramPacket::decode(&wire[..18]),
        Err(ProtocolError::BufferTooShort {
            expected: 19,
            actual: 18
        })
    ));

    // 多余尾随字节（20 字节）返回 InvalidPayload。
    let mut with_extra = wire.clone();
    with_extra.push(0x99);
    assert!(matches!(
        DatagramPacket::decode(&with_extra),
        Err(ProtocolError::InvalidPayload { .. })
    ));
}

#[test]
fn fork_feature_bits_55_56_57_are_reserved_distinct_and_known() {
    assert_eq!(FEAT_FORK_STILL_LOSSLESS_PATCH, 1 << 55);
    assert_eq!(FEAT_FORK_FRAME_ACK_BACKPRESSURE, 1 << 56);
    assert_eq!(FEAT_FORK_AVC444V2_DUAL_420, 1 << 57);

    let new_bits = [
        FEAT_FORK_STILL_LOSSLESS_PATCH,
        FEAT_FORK_FRAME_ACK_BACKPRESSURE,
        FEAT_FORK_AVC444V2_DUAL_420,
    ];
    let existing = FORK_FEATURE_BITS | FEAT_FORK_STREAM | FEAT_FORK_FULL_RANGE_COLOR;
    let mut seen = 0u64;
    for bit in new_bits {
        assert!(bit.is_power_of_two());
        assert!(bit.trailing_zeros() >= FORK_FEATURE_BIT_MIN);
        assert_eq!(existing & bit, 0, "与既有 Fork 能力位冲突");
        assert_eq!(seen & bit, 0, "新增 Fork 能力位重复");
        assert_ne!(
            KNOWN_FEATURE_BITS & bit,
            0,
            "新增 Fork 能力位必须注册进 KNOWN_FEATURE_BITS"
        );
        seen |= bit;
    }
}
