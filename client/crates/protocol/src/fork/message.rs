//! Fork Stream 承载的业务消息（白板、打印、缩略图、UI 语义树）。
//! 旧 `ControlMessage` 同语义变体只保留解码兼容，新发送统一走该枚举与 `0x80` 流。
//!
//! @author kongweiguang

use serde::{Deserialize, Serialize};

use crate::control::ControlMessage;
use crate::control_ext::{
    MAX_REMOTE_PRINT_PAYLOAD_BYTES, MAX_THUMBNAIL_BYTES, MAX_UI_TREE_JSON_BYTES,
    MAX_WHITEBOARD_STROKE_POINTS, WhiteboardEvent,
};
use crate::error::ProtocolError;
use crate::fork::features::FEAT_FORK_STREAM;
use crate::fork::stream::{
    FORK_STREAM_FLAG_IDEMPOTENT, FORK_STREAM_FRAME_VERSION, FORK_STREAM_MAX_PAYLOAD_BYTES,
    ForkStreamFrame, message_type,
};

/// Fork 流业务消息；新增消息只允许追加在该枚举尾部并由独立 `message_type` 标识。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ForkMessage {
    WhiteboardEvent(WhiteboardEvent),
    RemotePrintRequest {
        job_id: u64,
        file_name: String,
        mime_type: String,
        payload: Vec<u8>,
    },
    RemotePrintAck {
        job_id: u64,
        accepted: bool,
        detail: Option<String>,
    },
    ThumbnailRequest {
        width: u16,
        height: u16,
        quality: u8,
    },
    ThumbnailFrame {
        display_id: u16,
        width: u16,
        height: u16,
        png_bytes: Vec<u8>,
        captured_at_ms: u64,
    },
    UiTreeRequest {
        request_id: u64,
        max_nodes: u16,
    },
    UiTreeResponse {
        request_id: u64,
        window_title: String,
        screen_width: u32,
        screen_height: u32,
        nodes_json: String,
    },
}

impl ForkMessage {
    /// 返回线缆 `message_type` 常量。
    pub fn message_type(&self) -> u16 {
        match self {
            Self::WhiteboardEvent(_) => message_type::WHITEBOARD_EVENT,
            Self::RemotePrintRequest { .. } => message_type::REMOTE_PRINT_REQUEST,
            Self::RemotePrintAck { .. } => message_type::REMOTE_PRINT_ACK,
            Self::ThumbnailRequest { .. } => message_type::THUMBNAIL_REQUEST,
            Self::ThumbnailFrame { .. } => message_type::THUMBNAIL_FRAME,
            Self::UiTreeRequest { .. } => message_type::UI_TREE_REQUEST,
            Self::UiTreeResponse { .. } => message_type::UI_TREE_RESPONSE,
        }
    }

    /// 尝试从旧 `ControlMessage` 同语义变体构造 Fork 消息；非迁移范围返回 `None`。
    pub fn from_control(message: &ControlMessage) -> Option<Self> {
        Some(match message {
            ControlMessage::WhiteboardEvent(event) => Self::WhiteboardEvent(event.clone()),
            ControlMessage::RemotePrintRequest {
                job_id,
                file_name,
                mime_type,
                payload,
            } => Self::RemotePrintRequest {
                job_id: *job_id,
                file_name: file_name.clone(),
                mime_type: mime_type.clone(),
                payload: payload.clone(),
            },
            ControlMessage::RemotePrintAck {
                job_id,
                accepted,
                detail,
            } => Self::RemotePrintAck {
                job_id: *job_id,
                accepted: *accepted,
                detail: detail.clone(),
            },
            ControlMessage::ThumbnailRequest {
                width,
                height,
                quality,
            } => Self::ThumbnailRequest {
                width: *width,
                height: *height,
                quality: *quality,
            },
            ControlMessage::ThumbnailFrame {
                display_id,
                width,
                height,
                png_bytes,
                captured_at_ms,
            } => Self::ThumbnailFrame {
                display_id: *display_id,
                width: *width,
                height: *height,
                png_bytes: png_bytes.clone(),
                captured_at_ms: *captured_at_ms,
            },
            ControlMessage::UiTreeRequest {
                request_id,
                max_nodes,
            } => Self::UiTreeRequest {
                request_id: *request_id,
                max_nodes: *max_nodes,
            },
            ControlMessage::UiTreeResponse {
                request_id,
                window_title,
                screen_width,
                screen_height,
                nodes_json,
            } => Self::UiTreeResponse {
                request_id: *request_id,
                window_title: window_title.clone(),
                screen_width: *screen_width,
                screen_height: *screen_height,
                nodes_json: nodes_json.clone(),
            },
            _ => return None,
        })
    }

    /// 对端能力协商入口：只有对端声明 `FEAT_FORK_STREAM` 且消息可迁移时才返回 Fork 帧，
    /// 否则调用方应继续发送旧 `ControlMessage`（无能力对端降级）。
    pub fn frame_for_peer(
        message: &ControlMessage,
        peer_feature_bits: u64,
    ) -> Option<ForkStreamFrame> {
        if peer_feature_bits & FEAT_FORK_STREAM == 0 {
            return None;
        }
        Self::from_control(message).and_then(|message| message.to_frame().ok())
    }

    /// 转为旧 `ControlMessage` 语义，供现有宿主/主控分发逻辑复用。
    pub fn into_control(self) -> ControlMessage {
        match self {
            Self::WhiteboardEvent(event) => ControlMessage::WhiteboardEvent(event),
            Self::RemotePrintRequest {
                job_id,
                file_name,
                mime_type,
                payload,
            } => ControlMessage::RemotePrintRequest {
                job_id,
                file_name,
                mime_type,
                payload,
            },
            Self::RemotePrintAck {
                job_id,
                accepted,
                detail,
            } => ControlMessage::RemotePrintAck {
                job_id,
                accepted,
                detail,
            },
            Self::ThumbnailRequest {
                width,
                height,
                quality,
            } => ControlMessage::ThumbnailRequest {
                width,
                height,
                quality,
            },
            Self::ThumbnailFrame {
                display_id,
                width,
                height,
                png_bytes,
                captured_at_ms,
            } => ControlMessage::ThumbnailFrame {
                display_id,
                width,
                height,
                png_bytes,
                captured_at_ms,
            },
            Self::UiTreeRequest {
                request_id,
                max_nodes,
            } => ControlMessage::UiTreeRequest {
                request_id,
                max_nodes,
            },
            Self::UiTreeResponse {
                request_id,
                window_title,
                screen_width,
                screen_height,
                nodes_json,
            } => ControlMessage::UiTreeResponse {
                request_id,
                window_title,
                screen_width,
                screen_height,
                nodes_json,
            },
        }
    }

    /// 与旧 `ControlMessage` 保持相同的嵌套载荷上限。
    fn validate_limits(&self) -> Result<(), ProtocolError> {
        let check = |actual: usize, max: usize| {
            if actual > max {
                Err(ProtocolError::PayloadTooLarge { max, actual })
            } else {
                Ok(())
            }
        };
        match self {
            Self::WhiteboardEvent(WhiteboardEvent::Stroke { points, .. }) => {
                check(points.len(), MAX_WHITEBOARD_STROKE_POINTS)
            }
            Self::RemotePrintRequest {
                file_name, payload, ..
            } => {
                check(file_name.len(), 256)?;
                check(payload.len(), MAX_REMOTE_PRINT_PAYLOAD_BYTES)
            }
            Self::ThumbnailFrame { png_bytes, .. } => check(png_bytes.len(), MAX_THUMBNAIL_BYTES),
            Self::UiTreeResponse {
                window_title,
                nodes_json,
                ..
            } => {
                check(window_title.len(), 512)?;
                check(nodes_json.len(), MAX_UI_TREE_JSON_BYTES)
            }
            _ => Ok(()),
        }
    }

    /// 编码为 Fork Stream 单帧（`flags = 0`）。
    pub fn to_frame(&self) -> Result<ForkStreamFrame, ProtocolError> {
        self.validate_limits()?;
        let payload =
            postcard::to_allocvec(self).map_err(|err| ProtocolError::Codec(err.to_string()))?;
        if payload.len() > FORK_STREAM_MAX_PAYLOAD_BYTES {
            return Err(ProtocolError::PayloadTooLarge {
                max: FORK_STREAM_MAX_PAYLOAD_BYTES,
                actual: payload.len(),
            });
        }
        let flags = match self {
            Self::WhiteboardEvent(WhiteboardEvent::Stroke { .. })
            | Self::WhiteboardEvent(WhiteboardEvent::SetEnabled { .. })
            | Self::WhiteboardEvent(WhiteboardEvent::Clear { .. })
            | Self::ThumbnailRequest { .. }
            | Self::ThumbnailFrame { .. }
            | Self::UiTreeRequest { .. }
            | Self::UiTreeResponse { .. } => FORK_STREAM_FLAG_IDEMPOTENT,
            Self::WhiteboardEvent(WhiteboardEvent::Undo { .. })
            | Self::RemotePrintRequest { .. }
            | Self::RemotePrintAck { .. } => 0,
        };
        Ok(ForkStreamFrame::new(self.message_type(), flags, payload))
    }

    /// 从 Fork Stream 帧解码并校验 `message_type` 与版本。
    pub fn from_frame(frame: &ForkStreamFrame) -> Result<Self, ProtocolError> {
        if frame.version != FORK_STREAM_FRAME_VERSION {
            return Err(ProtocolError::UnsupportedVersion {
                expected: u16::from(FORK_STREAM_FRAME_VERSION),
                actual: u16::from(frame.version),
            });
        }
        let message: Self = postcard::from_bytes(&frame.payload)
            .map_err(|err| ProtocolError::Codec(err.to_string()))?;
        if message.message_type() != frame.message_type {
            return Err(ProtocolError::InvalidPayload {
                reason: format!(
                    "Fork 消息类型不匹配：帧 {}，载荷 {}",
                    frame.message_type,
                    message.message_type()
                ),
            });
        }
        message.validate_limits()?;
        Ok(message)
    }
}
