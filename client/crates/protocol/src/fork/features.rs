//! Fork 能力位保留区定义。上游使用低位，Fork 只使用 48..=63，禁止占用 15..=47。
//!
//! @author kongweiguang

/// Fork 能力位起始位置；任何 Fork 特性位都必须大于等于该值。
pub const FORK_FEATURE_BIT_MIN: u32 = 48;

/// 实时屏幕白板批注。
pub const FEAT_FORK_WHITEBOARD_ANNOTATION: u64 = 1 << 48;
/// 安全远程打印队列。
pub const FEAT_FORK_REMOTE_PRINT: u64 = 1 << 49;
/// 屏幕墙缩略图帧流。
pub const FEAT_FORK_LIVE_THUMBNAIL: u64 = 1 << 50;
/// 低延迟虚拟手柄透传。
pub const FEAT_FORK_GAMEPAD_PASSTHROUGH: u64 = 1 << 51;
/// 远端无障碍 UI 语义树。
pub const FEAT_FORK_REMOTE_UI_TREE: u64 = 1 << 52;
/// Fork 控制流能力保留位；在 Fork 流服务端/客户端接线完成前不进入 `KNOWN_FEATURE_BITS`。
pub const FEAT_FORK_STREAM: u64 = 1 << 53;
/// 端到端 BT.709 Full Range（`0..255`）无截断色彩空间协商能力位。
pub const FEAT_FORK_FULL_RANGE_COLOR: u64 = 1 << 54;
/// 静帧无损补丁（视频平面 `FrameFlags::STILL_LOSSLESS_PATCH` + QOI 脏区无损刷新）能力位。
pub const FEAT_FORK_STILL_LOSSLESS_PATCH: u64 = 1 << 55;
/// 接收端帧确认背压闭环（Datagram `TAG_FRAME_ACK = 0x81`）能力位。
pub const FEAT_FORK_FRAME_ACK_BACKPRESSURE: u64 = 1 << 56;
/// AVC444v2 风格垂直双 4:2:0 合成真 4:4:4（`FrameFlags::DUAL_420_CHROMA_444`）能力位。
pub const FEAT_FORK_AVC444V2_DUAL_420: u64 = 1 << 57;

/// 当前已接入握手能力协商的业务 Fork 扩展位集合（基础协议流/色彩能力位单独挂入 `KNOWN_FEATURE_BITS`）。
pub const FORK_FEATURE_BITS: u64 = FEAT_FORK_WHITEBOARD_ANNOTATION
    | FEAT_FORK_REMOTE_PRINT
    | FEAT_FORK_LIVE_THUMBNAIL
    | FEAT_FORK_GAMEPAD_PASSTHROUGH
    | FEAT_FORK_REMOTE_UI_TREE;
