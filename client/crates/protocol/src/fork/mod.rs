//! Fork 专属协议扩展层：与上游共享同一连接，但使用独立的保留区与流协议，
//! 避免持续向上游 `ControlMessage` / `DatagramPacket` 枚举追加本地变体。
//!
//! @author kongweiguang

pub mod features;
pub mod message;
pub mod stream;

pub use features::{
    FEAT_FORK_AVC444V2_DUAL_420, FEAT_FORK_FRAME_ACK_BACKPRESSURE, FEAT_FORK_FULL_RANGE_COLOR,
    FEAT_FORK_STILL_LOSSLESS_PATCH, FEAT_FORK_STREAM, FORK_FEATURE_BIT_MIN, FORK_FEATURE_BITS,
};
pub use message::ForkMessage;
pub use stream::{
    FORK_STREAM_FLAG_IDEMPOTENT, FORK_STREAM_FRAME_VERSION, FORK_STREAM_HEADER_BYTES,
    FORK_STREAM_MAX_PAYLOAD_BYTES, FORK_STREAM_TAG, ForkStreamFrame, decode_fork_stream_frame,
    encode_fork_stream_frame,
};
