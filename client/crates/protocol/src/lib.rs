//! NNDesk 线缆协议层（v3）：零分配视频帧头、低延迟 Datagram、可靠控制帧与大流量批量流契约。
//!
//! 严禁包含任何 I/O、异步运行时或 UI 依赖。
//!
//! @author kongweiguang

pub mod auth;
pub mod bulk;
pub mod control;
pub mod control_ext;
pub mod control_types;
pub mod datagram;
pub mod error;
pub mod frame;
pub mod hid;
pub mod input;
pub mod lossless_patch;
pub mod webrtc_chunk;

pub use auth::{
    SPAKE2_MESSAGE_BYTES, Spake2ClientState, Spake2HandshakeTranscript, Spake2ServerState,
    Spake2SessionKey, compute_auth_proof_digest, spake2_client_start, spake2_server_start,
};
pub use bulk::{
    BulkChannelKind, BulkFrame, DEFAULT_VIRTUAL_STREAM_WINDOW_BYTES, FileBrowserFrame,
    FileTransferFrame, MAX_BULK_FRAME_BYTES, PortForwardFrame, RemoteFsEntry, RemoteFsEntryKind,
    RemoteTerminalFrame, decode_bulk_frame, encode_bulk_frame, try_decode_bulk_frame,
};
pub use control::{
    AppCatalogEntryV2, AppIconPayload, AppLaunchStatus, AppWindowInputEvent, AppWindowPauseReason,
    AuthMethod, AuthProof, ClipboardPayload, CodecCapabilities, ControlMessage, CursorShapeUpdate,
    DisplayDescriptor, DisplayModeDescriptor, FEAT_APP_ICONS, FEAT_APPS_CATALOG_V2,
    FEAT_BIDIR_VIRTUAL_FILE_TREE, FEAT_DIAG_PROBE, FEAT_GAMEPAD_PASSTHROUGH, FEAT_LIVE_THUMBNAIL,
    FEAT_MOBILE_VIEWPORT_FIT, FEAT_OOB_P2P_UPGRADE, FEAT_REMOTE_FILE_OFFER, FEAT_REMOTE_PRINT,
    FEAT_REMOTE_UI_TREE, FEAT_STANDALONE_APP, FEAT_STANDALONE_APP_CATALOG, FEAT_TRAVERSAL_V2,
    FEAT_WEBRTC_SIGNAL, FEAT_WHITEBOARD_ANNOTATION, HandshakeHello, HostPlatformCapabilities,
    IdrReason, InstalledAppDescriptor, KNOWN_FEATURE_BITS, MAX_APP_ICON_BYTES, MAX_APP_ICONS,
    MAX_APP_PATH_BYTES, MAX_CONTROL_FRAME_BYTES, MAX_CONTROL_MESSAGE_DISCRIMINANT,
    MAX_DIAG_PROBE_PAYLOAD_BYTES, MAX_P2P_UPGRADE_CANDIDATES, MAX_P2P_UPGRADE_REASON_BYTES,
    MAX_REMOTE_PRINT_PAYLOAD_BYTES, MAX_THUMBNAIL_BYTES, MAX_UI_TREE_JSON_BYTES,
    MAX_VIRTUAL_FILE_TREE_ENTRIES, MAX_WHITEBOARD_STROKE_POINTS, MobileViewportFitParams,
    OfferedRemoteFile, P2pUpgradeMessage, PeerCapabilitiesExtInfo, PunchMode,
    RemoteAppWindowCommand, RemoteAppWindowDescriptor, RemoteAppWindowKind, RemoteAppWindowState,
    RemotePowerAction, StreamNegotiation, SystemControlKind, VirtualClipboardTopItem,
    VirtualClipboardTreeEntry, WebRtcSignalKind, WhiteboardEvent, WhiteboardPoint,
    WhiteboardToolKind, decode_control_frame, encode_control_frame, fill_xorshift64_payload,
    negotiate_virtual_files_offer_for_peer, try_decode_control_frame,
    try_decode_control_frame_tolerant, validate_wire_virtual_relative_path, xorshift64_payload,
};
pub use datagram::DatagramPacket;
pub use error::ProtocolError;
pub use frame::{
    APP_PROTOCOL_ALPN, FrameFlags, MAX_DATAGRAM_BYTES, MAX_VIDEO_PAYLOAD_BYTES, PROTOCOL_ALPN,
    PROTOCOL_VERSION, VIDEO_FRAME_HEADER_SIZE, VideoFrameHeader, WireVideoCodec,
    compute_frame_delay_ms,
};
pub mod fork;
pub use fork::{
    FEAT_FORK_AVC444V2_DUAL_420, FEAT_FORK_FRAME_ACK_BACKPRESSURE, FEAT_FORK_FULL_RANGE_COLOR,
    FEAT_FORK_STILL_LOSSLESS_PATCH, FEAT_FORK_STREAM, FORK_FEATURE_BIT_MIN, FORK_FEATURE_BITS,
    FORK_STREAM_FLAG_IDEMPOTENT, FORK_STREAM_FRAME_VERSION, FORK_STREAM_HEADER_BYTES,
    FORK_STREAM_MAX_PAYLOAD_BYTES, FORK_STREAM_TAG, ForkMessage, ForkStreamFrame,
    decode_fork_stream_frame, encode_fork_stream_frame,
};
pub use lossless_patch::{
    DEFAULT_STILL_PATCH_BUDGET_BYTES, MAX_STILL_PATCH_PAYLOAD_BYTES, MAX_STILL_PATCH_TILES,
    STILL_PATCH_HEADER_BYTES, STILL_PATCH_MAGIC, STILL_PATCH_TILE_HEADER_BYTES,
    STILL_PATCH_VERSION, StillLosslessPatch, StillLosslessTile, StillPatchEncoding,
};
pub use hid::{
    MacKeyMapping, MacKeyboardLayout, MacModifierTarget, ModifierMappingPolicy, WinScancode,
};
pub use input::{KeyState, ModifierFlags, MouseButton, NormalizedCoord, ReliableInputEvent};
pub use nndesk_domain::{
    AudioDeviceBrief, LinkDiagReport, MAX_PERSISTENT_TERMINAL_SESSIONS, NatTopologyKind,
    PeerNetEnvSnapshot, TerminalSessionInfo, VirtualDisplayMode,
};
pub use webrtc_chunk::{
    WEBRTC_BULK_MUX_PREFIX_SIZE, WEBRTC_CHUNK_HEADER_SIZE, WEBRTC_DC_BULK, WEBRTC_DC_CTRL,
    WEBRTC_DC_MEDIA, WEBRTC_MAX_CHUNK_BYTES, WEBRTC_MAX_CHUNK_PAYLOAD,
    WEBRTC_MAX_CHUNKS_PER_MESSAGE, WEBRTC_MAX_MESSAGE_BYTES, WebRtcChannelKind, WebRtcChunkHeader,
    WebRtcReassembler, decode_webrtc_bulk_mux, encode_webrtc_bulk_mux, split_webrtc_message,
};
