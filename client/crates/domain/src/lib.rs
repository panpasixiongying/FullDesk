//! NNDesk 领域层：纯领域模型、显式状态机、不变量与安全规则，零运行态/I/O/平台依赖。
//!
//! @author kongweiguang

pub mod ai_agent;
pub mod clarity_policy;
pub mod device;
pub mod diagnostics;
pub mod diagnostics_eval;
pub mod diagnostics_local;
pub mod diagnostics_rules;
pub mod error;
pub mod mcp_bridge;
pub mod nat_profile;
pub mod nn_link_scorecard;
pub mod pinyin;
pub mod security;
pub mod session;
pub mod stream;
pub mod subnet_proxy;
pub mod terminal;
pub mod transfer;
pub mod traversal_policy;
pub mod tutorial_guide;
pub mod tutorial_video_camera;
pub mod uu_engine;
pub mod version_info;
pub mod virtual_display_classify;

pub use ai_agent::{
    AiAgentAction, AiAgentDryRunMarker, AiAgentExecMode, AiAgentPendingConfirm, AiAgentPhase,
    AiAgentRunRequest, AiAgentSessionSnapshot, AiAgentStepRecord, AiAgentStepStatus,
    AiAgentTargetScope, AiMouseButton, DEFAULT_AI_AGENT_MAX_STEPS, DOUBLE_ESC_KILL_WINDOW_MS,
    DoubleEscTracker, MAX_AI_AGENT_STEPS, SafetyRiskLevel, evaluate_action_safety,
    format_ui_nodes_for_prompt, parse_freefall_action_lines, resolve_action_target,
};
pub use clarity_policy::{
    Chroma444ArbitrationInput, Chroma444DeliveryMode, ClarityEnhancementPolicy, EncodeLatencyGuard,
    EncodePreference, StillLosslessGateInput, select_chroma_444_delivery,
};
pub use device::{
    Device, DeviceDiscoverySource, DeviceId, DeviceOs, DeviceStatus, EndpointIdentity,
    MAX_QUICK_LAUNCH_APPS, MAX_QUICK_LAUNCH_PRESETS, MacAddress, QuickAppLaunchMode,
    QuickLaunchApp, QuickLaunchPreset, WakeOnLanConfig,
};
pub use diagnostics::{
    LinkDiagReport, LinkPathMode, NatTopologyKind, PeerNetEnvSnapshot, RttStats, compute_rtt_stats,
    throughput_mbps,
};
pub use diagnostics_eval::{
    DiagHealthLevel, LinkDiagnosis, LinkQualityVerdict, LinkRootCause, diagnose_link,
    evaluate_link_quality, ipv6_status_note,
};
pub use diagnostics_local::{
    LocalEnvDiagnosis, LocalEnvStatus, build_local_ai_troubleshoot_prompt, diagnose_local_env,
};
pub use diagnostics_rules::{
    AiPromptRole, DOMESTIC_STUN_HOSTS, NNDESK_DIRECT_PROCESS_NAMES, ProxyDirectTargets,
    ProxyRuleFlavor, build_ai_troubleshoot_prompt, build_fake_ip_filter, build_proxy_direct_rules,
    collect_direct_targets,
};
pub use error::{DomainError, DomainErrorCode};
pub use mcp_bridge::{
    MAX_MCP_IPC_LINE_BYTES, MCP_BRIDGE_ENV_VAR, MCP_BRIDGE_FILE_NAME, McpBridgeDescriptor,
    McpBridgeDeviceSummary, McpBridgeOp, McpBridgeRequest, McpBridgeResponse, McpBridgeRole,
    McpControlLevel, McpInspectionReportItem, UiNodeSummary,
};
pub use nat_profile::{
    FilteringBehavior, MAX_OBSERVED_PUBLIC_ADDRS, MappingBehavior, NatProfile, PortAllocation,
};
pub use nn_link_scorecard::{
    DeepLinkCheckupReport, DropWindowState, EcmpPathRole, EcmpPathStatus, LinkScoreGrade,
    LinkScorecard, PacketSizeBucketProbe, PacketSizeProbeStatus, compute_link_experience_score,
};
pub use pinyin::{char_pinyin, matches_app_query, to_pinyin_full, to_pinyin_initials};
pub use security::{
    AccessDecision, AccessPolicy, BruteForceGuard, BruteForceRecord, PinRotationPolicy,
    TemporaryPin, TrustRecord,
};
pub use session::{RemoteSession, SessionGeneration, SessionId, SessionPhase, SessionTransition};
pub use stream::{
    AccessMode, AudioDeviceBrief, ChromaSubsampling, ColorDepth, CursorMode,
    MAX_EXTEND_VIRTUAL_DISPLAYS, MAX_STREAM_BITRATE_KBPS, MAX_TOTAL_DISPLAYS,
    MIN_STREAM_BITRATE_KBPS, P2pUpgradePhase, PrivacyScreenMode, QualityPreset, SharpnessMode,
    StreamProfile, TelemetrySnapshot, TransportPathKind, VideoCodecKind, VirtualDisplayMode,
};
pub use subnet_proxy::{Ipv4Cidr, SubnetProxyRoute, SubnetProxyRouter};
pub use terminal::{
    MAX_PERSISTENT_TERMINAL_SESSIONS, MAX_TERMINAL_COLS, MAX_TERMINAL_ROWS, MIN_TERMINAL_COLS,
    MIN_TERMINAL_ROWS, TerminalSessionInfo, validate_terminal_dimensions,
};
pub use transfer::{
    DEFAULT_TRANSFER_CHUNK_SIZE, MAX_TRANSFER_CHUNK_SIZE, PortForwardDirection, PortMappingRule,
    PortProtocol, TransferDirection, TransferId, TransferState, TransferTask, TransferTaskSpec,
};
pub use traversal_policy::{
    PunchRole, TraversalPlan, TraversalStrategy, plan_traversal, predicted_ports_for_peer,
};
pub use tutorial_guide::{
    MAX_TUTORIAL_STEPS, TutorialActionKind, TutorialAnnotationKind, TutorialDocument,
    TutorialExportFormat, TutorialRecordingState, TutorialStep, TutorialStepAnnotation,
    TutorialStepCrop, TutorialStudioSnapshot, TutorialSummary, apply_ai_polish_json,
    build_ai_polish_prompt, should_upgrade_prev_click_to_double, smart_polish_tutorial_locally,
    synthesize_step_copy,
};
pub use tutorial_video_camera::{
    ActiveClickRipple, AutoZoomCamera, AutoZoomTriggerMode, ClampedViewport, LiveCameraStatus,
    TutorialAiConfig, TutorialAiProviderPreset, TutorialRecordRegion, TutorialRecordWindowTarget,
    TutorialVideoArtifact, TutorialVideoQualityPreset, TutorialVideoRecordConfig,
    ZoomTimelineSegment, clamp_viewport_inside_region,
};
pub use uu_engine::{
    CarrierHandoffEvent, CarrierHandoffPhase, CarrierHandoffSnapshot, DEFAULT_FAKETCP_MTU,
    FakeTcpConfig, FakeTcpFecOwner, FecTierKind, LinkAlgorithmMode, MAX_ALR_PROBE_MAX_BITRATE_KBPS,
    MAX_FAKETCP_MTU, MAX_OBFS_PAD_BYTES, MAX_SCORE_HYSTERESIS_MARGIN, MAX_SWITCH_COOLDOWN_SECS,
    MIN_ALR_PROBE_MAX_BITRATE_KBPS, MIN_FAKETCP_MTU, MIN_SWITCH_COOLDOWN_SECS,
    ProtocolConflictItem, ProtocolConflictReport, TlsFingerprintPreset, TrafficShapingVerdict,
    UuEngineConfig, UuEnginePreset, UuEngineTelemetry,
};
pub use version_info::{
    BrandIconStyle, FORK_INTERNAL_VERSION, FORK_PRODUCT_NAME, FORK_PRODUCT_TAGLINE,
    ProductVersionInfo, UPSTREAM_BASE_VERSION, UPSTREAM_PRODUCT_NAME, UPSTREAM_REPO_SLUG,
    current_product_version_info, effective_internal_version, format_semver_tag,
};
pub use virtual_display_classify::{
    DISPLAY_MONITOR_ACTIVE_FLAG, DxgiRawOutputMeta, GdiMonitorRecord, MS_BASIC_RENDER_DEVICE_ID,
    MS_BASIC_RENDER_VENDOR_ID, VirtualDisplayDriverKind, classify_virtual_driver,
    is_microsoft_basic_render_adapter, select_active_gdi_monitor,
    select_two_pass_dxgi_device_names, should_include_dxgi_adapter_output,
};
