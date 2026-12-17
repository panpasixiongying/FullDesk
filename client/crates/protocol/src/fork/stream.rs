//! Fork 控制流帧编解码：`TAG(0x80)` 后的固定 9 字节头
//! `version(u8) + msg_type(u16 BE) + flags(u16 BE) + payload_len(u32 BE) + payload`。
//!
//! @author kongweiguang

use crate::error::ProtocolError;

/// Bi-Stream 路由标签：Fork 专属控制流，取上游低段标签之外的高位保留值。
pub const FORK_STREAM_TAG: u8 = 0x80;
/// Fork 控制流帧版本；递增版本必须保持旧版本解码器可识别并拒绝未知版本。
pub const FORK_STREAM_FRAME_VERSION: u8 = 1;
/// 固定头长度：version(1) + msg_type(2) + flags(2) + payload_len(4)。
pub const FORK_STREAM_HEADER_BYTES: usize = 9;
/// 单帧载荷上限：3 MiB，覆盖远程打印单次载荷且低于 Plane 0 的 4 MiB 上限。
pub const FORK_STREAM_MAX_PAYLOAD_BYTES: usize = 3 * 1024 * 1024;
/// 帧标志：该消息可安全重放（按 stroke/request 标识幂等），允许在 OOB 切流失败后重试。
pub const FORK_STREAM_FLAG_IDEMPOTENT: u16 = 0x0001;

/// Fork 控制流消息类型保留登记（当前仅协议预留，业务迁移在后续版本接入）。
pub mod message_type {
    pub const WHITEBOARD_EVENT: u16 = 0x0001;
    pub const REMOTE_PRINT_REQUEST: u16 = 0x0002;
    pub const REMOTE_PRINT_ACK: u16 = 0x0003;
    pub const THUMBNAIL_REQUEST: u16 = 0x0004;
    pub const THUMBNAIL_FRAME: u16 = 0x0005;
    pub const UI_TREE_REQUEST: u16 = 0x0006;
    pub const UI_TREE_RESPONSE: u16 = 0x0007;
}

/// 一帧 Fork 控制流消息。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForkStreamFrame {
    pub version: u8,
    pub message_type: u16,
    pub flags: u16,
    pub payload: Vec<u8>,
}

impl ForkStreamFrame {
    /// 使用当前协议版本构造一帧消息。
    pub fn new(message_type: u16, flags: u16, payload: Vec<u8>) -> Self {
        Self {
            version: FORK_STREAM_FRAME_VERSION,
            message_type,
            flags,
            payload,
        }
    }

    /// 编码为完整线缆帧（不含 Bi-Stream 首字节 TAG）。
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        if self.version != FORK_STREAM_FRAME_VERSION {
            return Err(ProtocolError::UnsupportedVersion {
                expected: u16::from(FORK_STREAM_FRAME_VERSION),
                actual: u16::from(self.version),
            });
        }
        if self.payload.len() > FORK_STREAM_MAX_PAYLOAD_BYTES {
            return Err(ProtocolError::PayloadTooLarge {
                max: FORK_STREAM_MAX_PAYLOAD_BYTES,
                actual: self.payload.len(),
            });
        }
        let mut out =
            Vec::with_capacity(FORK_STREAM_HEADER_BYTES.saturating_add(self.payload.len()));
        out.push(self.version);
        out.extend_from_slice(&self.message_type.to_be_bytes());
        out.extend_from_slice(&self.flags.to_be_bytes());
        out.extend_from_slice(&(self.payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.payload);
        Ok(out)
    }
}

/// 尝试从字节流前缀解析一帧；头部或载荷不完整时返回 `Ok(None)` 以便流式累积。
pub fn decode_fork_stream_frame(
    bytes: &[u8],
) -> Result<Option<(ForkStreamFrame, usize)>, ProtocolError> {
    if bytes.len() < FORK_STREAM_HEADER_BYTES {
        return Ok(None);
    }
    let version = bytes[0];
    if version != FORK_STREAM_FRAME_VERSION {
        return Err(ProtocolError::UnsupportedVersion {
            expected: u16::from(FORK_STREAM_FRAME_VERSION),
            actual: u16::from(version),
        });
    }
    let message_type = u16::from_be_bytes([bytes[1], bytes[2]]);
    let flags = u16::from_be_bytes([bytes[3], bytes[4]]);
    let payload_len = u32::from_be_bytes([bytes[5], bytes[6], bytes[7], bytes[8]]) as usize;
    if payload_len > FORK_STREAM_MAX_PAYLOAD_BYTES {
        return Err(ProtocolError::PayloadTooLarge {
            max: FORK_STREAM_MAX_PAYLOAD_BYTES,
            actual: payload_len,
        });
    }
    let total = FORK_STREAM_HEADER_BYTES.checked_add(payload_len).ok_or(
        ProtocolError::PayloadTooLarge {
            max: usize::MAX,
            actual: payload_len,
        },
    )?;
    if bytes.len() < total {
        return Ok(None);
    }
    Ok(Some((
        ForkStreamFrame {
            version,
            message_type,
            flags,
            payload: bytes[FORK_STREAM_HEADER_BYTES..total].to_vec(),
        },
        total,
    )))
}

/// 编码一帧并返回完整线缆字节。
pub fn encode_fork_stream_frame(
    message_type: u16,
    flags: u16,
    payload: &[u8],
) -> Result<Vec<u8>, ProtocolError> {
    ForkStreamFrame::new(message_type, flags, payload.to_vec()).encode()
}
