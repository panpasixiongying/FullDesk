//! RDP 级清晰度增强策略、编码倾向、4:4:4 降级仲裁与编码耗时自动退避守卫（纯领域层，零 I/O）。
//!
//! 统一收口四步演进的领域不变量：
//! 1. `EncodePreference`（自动 / 画质优先 / 低延迟）驱动办公编码质量档，同时保护高刷游戏低延迟；
//! 2. `EncodeLatencyGuard` 在编码耗时持续超预算时自动临时回退至极速档，防止弱核显掉帧；
//! 3. `ClarityEnhancementPolicy` 管控「静帧无损增强」「跟随本机缩放 (DPI)」「CAS 自动避让」四重护栏；
//! 4. `Chroma444DeliveryMode` 按 `原生硬编 4:4:4 → AVC444v2 双 4:2:0 合成 → 4:2:0 + 静帧无损` 优先级仲裁。
//!
//! @author kongweiguang

use serde::{Deserialize, Serialize};

use crate::stream::{ChromaSubsampling, QualityPreset};

/// 编码画质与延迟偏好（控制中心「编码倾向」三态分段，独立于线缆 `StreamProfile` 以保持上游协议兼容）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum EncodePreference {
    /// 自动：60fps 及以下非游戏档自动启用高画质编码，90/144fps 或游戏档自动切极速低延迟。
    #[default]
    Auto,
    /// 画质优先：提升 MF/AMF/NVENC 质量档位，滚屏与细字更清晰（可能增加 5–15ms 编码耗时）。
    Quality,
    /// 低延迟：锁定极速低延迟编码，操作最跟手，适合高刷与竞技游戏。
    LowLatency,
}

impl EncodePreference {
    /// 返回紧凑单字节编码，供跨线程 `AtomicU8` 无锁热切换。
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::Quality => 1,
            Self::LowLatency => 2,
        }
    }

    /// 从单字节解码编码倾向，非法值安全回退为 `Auto`。
    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Quality,
            2 => Self::LowLatency,
            _ => Self::Auto,
        }
    }

    /// 返回面向 UI 分段胶囊的简短中文标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::Quality => "画质优先",
            Self::LowLatency => "低延迟",
        }
    }

    /// 返回面向控制中心动态副标题的中文说明。
    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::Auto => "60fps 及以下自动走高画质编码，90/144fps 自动切极速低延迟，兼顾办公与游戏",
            Self::Quality => "提高编码质量档位，滚屏与细字更清晰（可能增加 5–15ms 编码延迟）",
            Self::LowLatency => "锁定极速低延迟编码，操作最跟手，适合高刷与竞技游戏",
        }
    }

    /// 结合当前目标帧率与预设档位裁决是否应启用「办公/清晰优先」高质量编码档。
    ///
    /// 约束：`>60fps` 高刷下即使在 `Auto` 档也强制走低延迟，避免高刷掉帧；
    /// 显式 `Quality` 档允许在 `<=60fps` 下强制提质，显式 `LowLatency` 档始终锁死极速。
    pub const fn resolve_office_quality_priority(
        self,
        target_fps: u16,
        preset: QualityPreset,
    ) -> bool {
        if target_fps > 60 {
            return false;
        }
        match self {
            Self::Auto => !matches!(preset, QualityPreset::LowLatencyGame),
            Self::Quality => true,
            Self::LowLatency => false,
        }
    }
}

/// 4:4:4 真彩请求的底层实际交付模式（由能力握手与硬件探测自动裁决，不向用户暴露额外模式名）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum Chroma444DeliveryMode {
    /// 常规 4:2:0（未请求 4:4:4 或受限于 HDR 互斥）。
    #[default]
    Yuv420Standard,
    /// 双端显卡原生支持硬件 YUV 4:4:4 编解码。
    NativeHardware444,
    /// 借鉴微软 RDP AVC444v2：用标准硬件 4:2:0 编解码器承载垂直拼接的完整 4:4:4 色度通道。
    Avc444v2Dual420,
    /// 回退标准 4:2:0 视频流 + 静帧无损补丁兜底静态文字锐度。
    Yuv420StillLosslessFallback,
}

impl Chroma444DeliveryMode {
    /// 返回面向性能 HUD 的简短中文归因标签。
    pub const fn hud_label(self) -> &'static str {
        match self {
            Self::Yuv420Standard => "4:2:0",
            Self::NativeHardware444 => "4:4:4 原生",
            Self::Avc444v2Dual420 => "4:4:4 双流合成",
            Self::Yuv420StillLosslessFallback => "4:2:0 + 静帧无损",
        }
    }
}

/// 4:4:4 交付模式自动仲裁输入上下文。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Chroma444ArbitrationInput {
    pub requested_chroma: ChromaSubsampling,
    pub is_hdr10: bool,
    pub target_fps: u16,
    pub width: u32,
    pub height: u32,
    pub native_hw_444_supported: bool,
    pub peer_supports_avc444v2: bool,
    pub peer_supports_still_lossless: bool,
    pub still_lossless_enabled: bool,
}

/// 按 `原生硬编 4:4:4 → AVC444v2 双 4:2:0 合成 → 4:2:0 + 静帧无损 → 标准 4:2:0` 优先级仲裁最终真彩路径。
///
/// 约束：
/// - `10-bit HDR` 优先互斥，直接走 `Yuv420Standard`；
/// - `AVC444v2` 需把纵向分辨率翻倍（`W × 2H`），仅在 `<=60fps` 且 `height <= 1440`（翻倍后 `<= 2880` 在主流硬编器上限内）启用，
///   避免 4K 翻倍至 4320 高导致硬件编码器初始化失败或延迟暴涨。
pub const fn select_chroma_444_delivery(
    input: Chroma444ArbitrationInput,
) -> Chroma444DeliveryMode {
    if input.is_hdr10 || !matches!(input.requested_chroma, ChromaSubsampling::Yuv444) {
        return Chroma444DeliveryMode::Yuv420Standard;
    }
    if input.native_hw_444_supported {
        return Chroma444DeliveryMode::NativeHardware444;
    }
    if input.peer_supports_avc444v2 && input.target_fps <= 60 && input.height <= 1440 {
        return Chroma444DeliveryMode::Avc444v2Dual420;
    }
    if input.peer_supports_still_lossless && input.still_lossless_enabled {
        return Chroma444DeliveryMode::Yuv420StillLosslessFallback;
    }
    Chroma444DeliveryMode::Yuv420Standard
}

/// 清晰度增强开关与默认策略聚合值对象（与 UI 控制中心 3 个显式开关一一对应）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClarityEnhancementPolicy {
    /// 「静帧无损增强」开关：默认开启，带高刷/弱网/HDR/体积四重自动护栏。
    pub still_lossless_enabled: bool,
    /// 「编码倾向」三态分段：默认 `Auto`。
    pub encode_preference: EncodePreference,
    /// 虚拟显示器下「跟随本机缩放 (DPI)」默认开启。
    pub follow_local_dpi_virtual: bool,
    /// 物理显示器下「跟随本机缩放 (DPI)」默认关闭，避免擅自打乱对方物理桌面布局。
    pub follow_local_dpi_physical: bool,
}

impl Default for ClarityEnhancementPolicy {
    /// 返回开箱即清晰且不伤害物理桌面与高刷游戏的默认清晰度增强策略。
    fn default() -> Self {
        Self {
            still_lossless_enabled: true,
            encode_preference: EncodePreference::Auto,
            follow_local_dpi_virtual: true,
            follow_local_dpi_physical: false,
        }
    }
}

/// 静帧无损补丁运行时门控评估上下文。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StillLosslessGateInput {
    pub target_fps: u16,
    pub preset: QualityPreset,
    pub is_hdr10: bool,
    pub is_relay: bool,
    pub is_congested: bool,
    pub peer_supports_still_lossless: bool,
}

impl ClarityEnhancementPolicy {
    /// 结合四重运行时护栏判定当前时刻是否允许发送「静帧无损补丁」：
    /// 1. 开关已启用且对端宣告 `FEAT_FORK_STILL_LOSSLESS_PATCH`；
    /// 2. 未开启 `10-bit HDR`（避免 SDR 补丁叠加 HDR 产生色域与亮度跳变）；
    /// 3. 目标帧率 `< 90fps`、非 `LowLatencyGame` 档且编码倾向非 `LowLatency`；
    /// 4. 不在 `Relay` 中继且链路未处于严重拥塞态。
    pub const fn should_emit_still_lossless(self, input: StillLosslessGateInput) -> bool {
        if !self.still_lossless_enabled || !input.peer_supports_still_lossless {
            return false;
        }
        if input.is_hdr10 || input.is_relay || input.is_congested {
            return false;
        }
        if input.target_fps >= 90
            || matches!(input.preset, QualityPreset::LowLatencyGame)
            || matches!(self.encode_preference, EncodePreference::LowLatency)
        {
            return false;
        }
        true
    }

    /// 判定客户端渲染层是否应自动跳过 CAS 锐化：
    /// 静帧无损补丁已是 100% 原始像素，叠加高强度 CAS 会产生过锐白边，因此补丁生效期必须自动跳过 CAS。
    pub const fn should_skip_cas_sharpen(is_lossless_overlay_active: bool) -> bool {
        is_lossless_overlay_active
    }

    /// 按目标屏是否为虚拟显示器裁决是否自动将主控端本机 DPI 同步到远端。
    pub const fn should_auto_follow_dpi(self, is_virtual_display: bool) -> bool {
        if is_virtual_display {
            self.follow_local_dpi_virtual
        } else {
            self.follow_local_dpi_physical
        }
    }
}

/// 编码耗时超预算自动退避守卫：
/// 当「画质优先」导致单帧编码耗时连续超出分辨率对应延迟预算时，临时降回极速档防止核显掉帧。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EncodeLatencyGuard {
    budget_ms: f32,
    consecutive_over_budget: u8,
    trigger_frames: u8,
    cooldown_remaining: u16,
    fallback_cooldown_frames: u16,
    forced_low_latency: bool,
}

impl EncodeLatencyGuard {
    /// 按分辨率构造默认编码耗时预算守卫（1080p: 10ms, 1440p: 12ms, 4K+: 14ms）。
    pub const fn for_resolution(width: u32, height: u32) -> Self {
        let pixels = (width as u64).saturating_mul(height as u64);
        let budget_ms = if pixels >= 3_840 * 2_160 {
            14.0
        } else if pixels >= 2_560 * 1_440 {
            12.0
        } else {
            10.0
        };
        Self {
            budget_ms,
            consecutive_over_budget: 0,
            trigger_frames: 6,
            cooldown_remaining: 0,
            fallback_cooldown_frames: 300,
            forced_low_latency: false,
        }
    }

    /// 返回当前生效的单帧编码延迟预算（ms）。
    pub const fn budget_ms(&self) -> f32 {
        self.budget_ms
    }

    /// 返回当前是否因持续超时而处于自动退避至极速低延迟的状态。
    pub const fn is_forced_low_latency(&self) -> bool {
        self.forced_low_latency
    }

    /// 观测单帧真实编码耗时（ms），返回状态是否发生切换（`Some(true)` 进入退避、`Some(false)` 冷却恢复）。
    pub fn observe_encode_ms(&mut self, encode_ms: f32) -> Option<bool> {
        if !encode_ms.is_finite() || encode_ms < 0.0 {
            return None;
        }
        if self.forced_low_latency {
            if self.cooldown_remaining > 0 {
                self.cooldown_remaining -= 1;
                return None;
            }
            self.forced_low_latency = false;
            self.consecutive_over_budget = 0;
            return Some(false);
        }
        if encode_ms > self.budget_ms {
            self.consecutive_over_budget = self.consecutive_over_budget.saturating_add(1);
            if self.consecutive_over_budget >= self.trigger_frames {
                self.forced_low_latency = true;
                self.cooldown_remaining = self.fallback_cooldown_frames;
                self.consecutive_over_budget = 0;
                return Some(true);
            }
        } else {
            self.consecutive_over_budget = 0;
        }
        None
    }
}
