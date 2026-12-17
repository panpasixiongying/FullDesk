//! Plane 1 超低延迟 QUIC Datagram 紧凑二进制编解码：鼠标移动、真 Opus 双向音频与遥测 RTT/编码耗时探测。
//!
//! @author kongweiguang

use crate::{error::ProtocolError, frame::MAX_DATAGRAM_BYTES};

const TAG_MOUSE_MOVE: u8 = 0x01;
const TAG_MOUSE_RELATIVE: u8 = 0x02;
const TAG_OPUS_AUDIO: u8 = 0x03;
const TAG_TELEMETRY_PING: u8 = 0x04;
const TAG_TELEMETRY_PONG: u8 = 0x05;
const TAG_MIC_AUDIO: u8 = 0x06;
const TAG_GAMEPAD_STATE: u8 = 0x80;
/// 接收端帧渲染确认与解码队列深度背压回包（Fork 保留区 `0x80..=0xFF`，定长 19 字节零分配）。
const TAG_FRAME_ACK: u8 = 0x81;
/// 兼容旧 Fork 对端的低段手柄标签，仅保留解码不再发送。
const TAG_GAMEPAD_STATE_LEGACY: u8 = 0x07;

/// Plane 1 超低延迟 QUIC Datagram 线缆包：承载合并鼠标移动、相对游戏位移、真 Opus 音频与 RTT/帧耗时探测。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DatagramPacket {
    MouseMove {
        seq: u32,
        display_id: u16,
        x_norm: u16,
        y_norm: u16,
    },
    MouseRelative {
        seq: u32,
        dx: i16,
        dy: i16,
    },
    OpusAudio {
        seq: u32,
        timestamp_us: u64,
        channels: u8,
        frame_ms: u8,
        payload: Vec<u8>,
    },
    TelemetryPing {
        seq: u64,
        client_ts_us: u64,
    },
    /// v3 遥测响应包：除 RTT 时间戳外，同步捎带被控端最新单帧编码耗时 `host_encode_us` 以兜底刷新 HUD `ms frm.`。
    TelemetryPong {
        seq: u64,
        client_ts_us: u64,
        host_rx_us: u64,
        host_encode_us: u32,
    },
    /// 控制端采集（经 AEC3 回声消除 + 真 Opus 编码）推送至被控端的低延迟麦克风音频包。
    MicAudio {
        seq: u32,
        timestamp_us: u64,
        channels: u8,
        frame_ms: u8,
        payload: Vec<u8>,
    },
    /// 0ms 游戏虚拟手柄状态报文（18 字节定长，对应 Xbox 360 / ViGEmBus 标准输入报告）。
    GamepadState {
        seq: u32,
        controller_index: u8,
        buttons: u16,
        left_trigger: u8,
        right_trigger: u8,
        thumb_lx: i16,
        thumb_ly: i16,
        thumb_rx: i16,
        thumb_ry: i16,
    },
    /// 接收端帧确认背压回包（19 字节定长大端编码），汇报刚上屏帧号与解码/渲染积压深度以驱动 Host 闭环流控。
    FrameAck {
        display_id: u16,
        last_rendered_frame_seq: u64,
        decode_queue_depth: u16,
        render_time_us: u32,
        dropped_since_last_ack: u16,
    },
}

impl DatagramPacket {
    /// 将 Datagram 以定长紧凑大端二进制格式写入复用缓冲区，避免高频音频与鼠标移动产生额外分配。
    pub fn encode_into(&self, out: &mut Vec<u8>) -> Result<(), ProtocolError> {
        out.clear();
        match self {
            Self::MouseMove {
                seq,
                display_id,
                x_norm,
                y_norm,
            } => {
                out.reserve(11);
                out.push(TAG_MOUSE_MOVE);
                out.extend_from_slice(&seq.to_be_bytes());
                out.extend_from_slice(&display_id.to_be_bytes());
                out.extend_from_slice(&x_norm.to_be_bytes());
                out.extend_from_slice(&y_norm.to_be_bytes());
            }
            Self::MouseRelative { seq, dx, dy } => {
                out.reserve(9);
                out.push(TAG_MOUSE_RELATIVE);
                out.extend_from_slice(&seq.to_be_bytes());
                out.extend_from_slice(&dx.to_be_bytes());
                out.extend_from_slice(&dy.to_be_bytes());
            }
            Self::OpusAudio {
                seq,
                timestamp_us,
                channels,
                frame_ms,
                payload,
            } => {
                encode_audio_datagram(
                    out,
                    TAG_OPUS_AUDIO,
                    *seq,
                    *timestamp_us,
                    *channels,
                    *frame_ms,
                    payload,
                )?;
            }
            Self::TelemetryPing { seq, client_ts_us } => {
                out.reserve(17);
                out.push(TAG_TELEMETRY_PING);
                out.extend_from_slice(&seq.to_be_bytes());
                out.extend_from_slice(&client_ts_us.to_be_bytes());
            }
            Self::TelemetryPong {
                seq,
                client_ts_us,
                host_rx_us,
                host_encode_us,
            } => {
                out.reserve(29);
                out.push(TAG_TELEMETRY_PONG);
                out.extend_from_slice(&seq.to_be_bytes());
                out.extend_from_slice(&client_ts_us.to_be_bytes());
                out.extend_from_slice(&host_rx_us.to_be_bytes());
                out.extend_from_slice(&host_encode_us.to_be_bytes());
            }
            Self::MicAudio {
                seq,
                timestamp_us,
                channels,
                frame_ms,
                payload,
            } => {
                encode_audio_datagram(
                    out,
                    TAG_MIC_AUDIO,
                    *seq,
                    *timestamp_us,
                    *channels,
                    *frame_ms,
                    payload,
                )?;
            }
            Self::GamepadState {
                seq,
                controller_index,
                buttons,
                left_trigger,
                right_trigger,
                thumb_lx,
                thumb_ly,
                thumb_rx,
                thumb_ry,
            } => {
                out.reserve(18);
                out.push(TAG_GAMEPAD_STATE);
                out.extend_from_slice(&seq.to_be_bytes());
                out.push(*controller_index);
                out.extend_from_slice(&buttons.to_be_bytes());
                out.push(*left_trigger);
                out.push(*right_trigger);
                out.extend_from_slice(&thumb_lx.to_be_bytes());
                out.extend_from_slice(&thumb_ly.to_be_bytes());
                out.extend_from_slice(&thumb_rx.to_be_bytes());
                out.extend_from_slice(&thumb_ry.to_be_bytes());
            }
            Self::FrameAck {
                display_id,
                last_rendered_frame_seq,
                decode_queue_depth,
                render_time_us,
                dropped_since_last_ack,
            } => {
                out.reserve(19);
                out.push(TAG_FRAME_ACK);
                out.extend_from_slice(&display_id.to_be_bytes());
                out.extend_from_slice(&last_rendered_frame_seq.to_be_bytes());
                out.extend_from_slice(&decode_queue_depth.to_be_bytes());
                out.extend_from_slice(&render_time_us.to_be_bytes());
                out.extend_from_slice(&dropped_since_last_ack.to_be_bytes());
            }
        }
        Ok(())
    }

    /// 便捷编码为新字节向量，适用于测试与非极端热路径。
    pub fn to_bytes(&self) -> Result<Vec<u8>, ProtocolError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解析单个 QUIC Datagram 字节切片，严格校验包长、标签与音频负载边界。
    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.is_empty() {
            return Err(ProtocolError::BufferTooShort {
                expected: 1,
                actual: 0,
            });
        }
        if bytes.len() > MAX_DATAGRAM_BYTES {
            return Err(ProtocolError::PayloadTooLarge {
                max: MAX_DATAGRAM_BYTES,
                actual: bytes.len(),
            });
        }
        match bytes[0] {
            TAG_MOUSE_MOVE => {
                require_exact_len(bytes, 11)?;
                Ok(Self::MouseMove {
                    seq: u32::from_be_bytes(bytes[1..5].try_into().expect("4 bytes")),
                    display_id: u16::from_be_bytes(bytes[5..7].try_into().expect("2 bytes")),
                    x_norm: u16::from_be_bytes(bytes[7..9].try_into().expect("2 bytes")),
                    y_norm: u16::from_be_bytes(bytes[9..11].try_into().expect("2 bytes")),
                })
            }
            TAG_MOUSE_RELATIVE => {
                require_exact_len(bytes, 9)?;
                Ok(Self::MouseRelative {
                    seq: u32::from_be_bytes(bytes[1..5].try_into().expect("4 bytes")),
                    dx: i16::from_be_bytes(bytes[5..7].try_into().expect("2 bytes")),
                    dy: i16::from_be_bytes(bytes[7..9].try_into().expect("2 bytes")),
                })
            }
            TAG_OPUS_AUDIO => {
                let (seq, timestamp_us, channels, frame_ms, payload) =
                    decode_audio_datagram(bytes)?;
                Ok(Self::OpusAudio {
                    seq,
                    timestamp_us,
                    channels,
                    frame_ms,
                    payload,
                })
            }
            TAG_TELEMETRY_PING => {
                require_exact_len(bytes, 17)?;
                Ok(Self::TelemetryPing {
                    seq: u64::from_be_bytes(bytes[1..9].try_into().expect("8 bytes")),
                    client_ts_us: u64::from_be_bytes(bytes[9..17].try_into().expect("8 bytes")),
                })
            }
            TAG_TELEMETRY_PONG => {
                require_exact_len(bytes, 29)?;
                Ok(Self::TelemetryPong {
                    seq: u64::from_be_bytes(bytes[1..9].try_into().expect("8 bytes")),
                    client_ts_us: u64::from_be_bytes(bytes[9..17].try_into().expect("8 bytes")),
                    host_rx_us: u64::from_be_bytes(bytes[17..25].try_into().expect("8 bytes")),
                    host_encode_us: u32::from_be_bytes(bytes[25..29].try_into().expect("4 bytes")),
                })
            }
            TAG_MIC_AUDIO => {
                let (seq, timestamp_us, channels, frame_ms, payload) =
                    decode_audio_datagram(bytes)?;
                Ok(Self::MicAudio {
                    seq,
                    timestamp_us,
                    channels,
                    frame_ms,
                    payload,
                })
            }
            TAG_GAMEPAD_STATE | TAG_GAMEPAD_STATE_LEGACY => {
                require_exact_len(bytes, 18)?;
                Ok(Self::GamepadState {
                    seq: u32::from_be_bytes(bytes[1..5].try_into().expect("4 bytes")),
                    controller_index: bytes[5],
                    buttons: u16::from_be_bytes(bytes[6..8].try_into().expect("2 bytes")),
                    left_trigger: bytes[8],
                    right_trigger: bytes[9],
                    thumb_lx: i16::from_be_bytes(bytes[10..12].try_into().expect("2 bytes")),
                    thumb_ly: i16::from_be_bytes(bytes[12..14].try_into().expect("2 bytes")),
                    thumb_rx: i16::from_be_bytes(bytes[14..16].try_into().expect("2 bytes")),
                    thumb_ry: i16::from_be_bytes(bytes[16..18].try_into().expect("2 bytes")),
                })
            }
            TAG_FRAME_ACK => {
                require_exact_len(bytes, 19)?;
                Ok(Self::FrameAck {
                    display_id: u16::from_be_bytes(bytes[1..3].try_into().expect("2 bytes")),
                    last_rendered_frame_seq: u64::from_be_bytes(
                        bytes[3..11].try_into().expect("8 bytes"),
                    ),
                    decode_queue_depth: u16::from_be_bytes(
                        bytes[11..13].try_into().expect("2 bytes"),
                    ),
                    render_time_us: u32::from_be_bytes(
                        bytes[13..17].try_into().expect("4 bytes"),
                    ),
                    dropped_since_last_ack: u16::from_be_bytes(
                        bytes[17..19].try_into().expect("2 bytes"),
                    ),
                })
            }
            unknown => Err(ProtocolError::InvalidTag {
                kind: "datagram",
                tag: unknown,
            }),
        }
    }
}

/// 将系统音频或麦克风音频 Datagram 编码至复用缓冲，共享声道与帧长上限校验（支持 2.5ms 整数倍及标准 5/10/20/40/60ms）。
fn encode_audio_datagram(
    out: &mut Vec<u8>,
    tag: u8,
    seq: u32,
    timestamp_us: u64,
    channels: u8,
    frame_ms: u8,
    payload: &[u8],
) -> Result<(), ProtocolError> {
    if channels == 0 || channels > 8 {
        return Err(ProtocolError::InvalidPayload {
            reason: "音频声道数必须在 1 到 8 之间".to_owned(),
        });
    }
    if !matches!(frame_ms, 5 | 10 | 20 | 40 | 60) {
        return Err(ProtocolError::InvalidPayload {
            reason: "音频帧长仅支持 5/10/20/40/60ms".to_owned(),
        });
    }
    let total_len = 17 + payload.len();
    if total_len > MAX_DATAGRAM_BYTES {
        return Err(ProtocolError::PayloadTooLarge {
            max: MAX_DATAGRAM_BYTES,
            actual: total_len,
        });
    }
    let payload_len = u16::try_from(payload.len()).map_err(|_| ProtocolError::PayloadTooLarge {
        max: MAX_DATAGRAM_BYTES,
        actual: total_len,
    })?;
    out.reserve(total_len);
    out.push(tag);
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&timestamp_us.to_be_bytes());
    out.push(channels);
    out.push(frame_ms);
    out.extend_from_slice(&payload_len.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(())
}

/// 解码系统音频或麦克风音频 Datagram，严格校验头长、声道、帧长与载荷精确边界。
fn decode_audio_datagram(bytes: &[u8]) -> Result<(u32, u64, u8, u8, Vec<u8>), ProtocolError> {
    if bytes.len() < 17 {
        return Err(ProtocolError::BufferTooShort {
            expected: 17,
            actual: bytes.len(),
        });
    }
    let seq = u32::from_be_bytes(bytes[1..5].try_into().expect("4 bytes"));
    let timestamp_us = u64::from_be_bytes(bytes[5..13].try_into().expect("8 bytes"));
    let channels = bytes[13];
    let frame_ms = bytes[14];
    let payload_len = u16::from_be_bytes(bytes[15..17].try_into().expect("2 bytes")) as usize;
    if channels == 0 || channels > 8 {
        return Err(ProtocolError::InvalidPayload {
            reason: "音频声道数必须在 1 到 8 之间".to_owned(),
        });
    }
    if !matches!(frame_ms, 5 | 10 | 20 | 40 | 60) {
        return Err(ProtocolError::InvalidPayload {
            reason: "音频帧长仅支持 5/10/20/40/60ms".to_owned(),
        });
    }
    require_exact_len(bytes, 17 + payload_len)?;
    Ok((seq, timestamp_us, channels, frame_ms, bytes[17..].to_vec()))
}

/// 强制校验定长 Datagram 精确长度，防止尾随垃圾字节隐藏协议错误。
fn require_exact_len(bytes: &[u8], expected: usize) -> Result<(), ProtocolError> {
    if bytes.len() < expected {
        return Err(ProtocolError::BufferTooShort {
            expected,
            actual: bytes.len(),
        });
    }
    if bytes.len() > expected {
        return Err(ProtocolError::InvalidPayload {
            reason: format!(
                "Datagram 包含多余尾随字节：期望 {expected}，实际 {}",
                bytes.len()
            ),
        });
    }
    Ok(())
}
