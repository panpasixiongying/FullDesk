//! `[U9]` UU 媒体采集/编码企业级稳态护栏与 GPU 编解码规则黑名单。
//!
//! 落地 `PORTING.md` 阶段 A/C 与 `streamer-config.json` 四大实战铁律：
//! 1. **在途上限 = 1 帧，未完成直接丢弃绝不重试**（防 GPU 排队从 40ms 涨到 300ms）+ 丢帧率 > 5% 告警；
//! 2. **双显卡跨卡三档定死降级链**：初始化一次锁定 `ZeroCopyNtHandle -> Staging -> Reject`；
//! 3. **Keyed Mutex 四态策略**：`WAIT_ABANDONED (0x80)` 强制重建共享纹理防偶发花屏；
//! 4. **JSON 硬件规则库 + AMD MFT 码率失控令牌桶兜底**（吸收 `ffremote` 实测 359Mbps 失控教训）。

use regex::Regex;
use serde::{Deserialize, Serialize};

/// 跨显卡零拷贝共享纹理三档降级策略（初始化一次锁定，运行期不反复横跳）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CrossAdapterTier {
    /// 首选零拷贝，且必须使用 `D3D11_RESOURCE_MISC_SHARED_NTHANDLE`（禁止裸 legacy `SHARED`）。
    ZeroCopyNtHandle,
    /// 回退 CPU staging 纹理回读。
    StagingCopy,
    /// 拒绝该适配器路径（切换备选采集后端）。
    Reject,
}

/// DXGI Keyed Mutex 返回码处理决策（对应 Win32 `WAIT_OBJECT_0` / `WAIT_ABANDONED` / `WAIT_TIMEOUT`）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyedMutexAction {
    Proceed,
    RebuildTexture,
    DropFrame,
}

/// 解析 Win32 Keyed Mutex `AcquireSync` 状态码：
/// - `0` (`WAIT_OBJECT_0`) → 正常继续；
/// - `0x80` (`WAIT_ABANDONED`) → 强制重建纹理防花屏；
/// - `0x102` (`WAIT_TIMEOUT`) 或其它异常 → 丢弃本帧绝不阻塞等待。
pub const fn classify_keyed_mutex_status(status: u32) -> KeyedMutexAction {
    match status {
        0 => KeyedMutexAction::Proceed,
        0x80 => KeyedMutexAction::RebuildTexture,
        _ => KeyedMutexAction::DropFrame,
    }
}

/// 单帧在途并发门禁（铁律：在途上限恒为 1 帧，绝不重试堆积）。
#[derive(Clone, Debug)]
pub struct InflightFrameGate {
    enabled: bool,
    in_flight: bool,
    total_submitted: u64,
    total_dropped: u64,
}

impl InflightFrameGate {
    pub const fn new(enabled: bool) -> Self {
        Self {
            enabled,
            in_flight: false,
            total_submitted: 0,
            total_dropped: 0,
        }
    }

    pub fn reconfigure(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.in_flight = false;
        }
    }

    /// 尝试提交一帧到编码/跨卡队列：若上一帧仍在途则立刻丢弃并计数，绝不等待重试。
    pub fn try_acquire_slot(&mut self) -> bool {
        self.total_submitted = self.total_submitted.saturating_add(1);
        if !self.enabled {
            return true;
        }
        if self.in_flight {
            self.total_dropped = self.total_dropped.saturating_add(1);
            false
        } else {
            self.in_flight = true;
            true
        }
    }

    /// 编码/传输完成释放唯一在途槽位。
    pub fn release_slot(&mut self) {
        self.in_flight = false;
    }

    pub const fn dropped_frames(&self) -> u64 {
        self.total_dropped
    }

    /// 丢帧率是否超过 UU 5% 健康警戒线（说明编码器或链路存在瓶颈，应报警而非加重试）。
    pub fn is_drop_rate_alarm(&self) -> bool {
        self.total_submitted >= 20
            && (self.total_dropped as f64 / self.total_submitted as f64) > 0.05
    }
}

/// 脏区矩形。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirtyRect {
    pub width: u32,
    pub height: u32,
}

/// 单脏区快路径判定：画面无变化或单脏区面积低于整屏 15% 时走局部预处理，静态 CPU 目标 < 2%。
pub fn should_use_single_dirty_fast_path(
    frame_width: u32,
    frame_height: u32,
    dirty_rects: &[DirtyRect],
) -> bool {
    let total_pixels = u64::from(frame_width).saturating_mul(u64::from(frame_height));
    if total_pixels == 0 {
        return false;
    }
    if dirty_rects.is_empty() {
        return true;
    }
    if dirty_rects.len() == 1 {
        let dirty_pixels =
            u64::from(dirty_rects[0].width).saturating_mul(u64::from(dirty_rects[0].height));
        return dirty_pixels.saturating_mul(100) <= total_pixels.saturating_mul(15);
    }
    false
}

/// 硬件编解码兼容规则条目（对标 UU `streamer-config.json`）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HardwareCodecBlacklistRule {
    pub gpu_regex: String,
    pub disable_hevc: bool,
    pub disable_av1: bool,
    pub enforce_rate_guard: bool,
    pub reason: String,
}

/// 硬件兼容规则集（支持出厂内置 + 外部 `capability_rules.json` 热覆写）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CapabilityRuleSet {
    pub rules: Vec<HardwareCodecBlacklistRule>,
}

impl Default for CapabilityRuleSet {
    fn default() -> Self {
        Self {
            rules: vec![
                HardwareCodecBlacklistRule {
                    gpu_regex:
                        r"(?i)GTX\s*[6789]\d{2}|GT\s*[6789]\d{2}|NVIDIA\s*QUADRO\s*[KMP]?\d{3,4}"
                            .to_owned(),
                    disable_hevc: true,
                    disable_av1: true,
                    enforce_rate_guard: false,
                    reason: "老旧 Maxwell/Kepler 架构显卡禁用 HEVC/AV1 硬解硬编防黑屏".to_owned(),
                },
                HardwareCodecBlacklistRule {
                    gpu_regex: r"(?i)Radeon.*780M|AMD\s*Radeon".to_owned(),
                    disable_hevc: false,
                    disable_av1: false,
                    enforce_rate_guard: true,
                    reason: "AMD MFT 编码器启用码率失控令牌桶兜底，防止码率回读正常但实测飙高"
                        .to_owned(),
                },
            ],
        }
    }
}

/// 针对指定显卡名称评估兼容决策。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CodecCapabilityVerdict {
    pub disable_hevc: bool,
    pub disable_av1: bool,
    pub enforce_rate_guard: bool,
}

impl CapabilityRuleSet {
    pub fn evaluate_gpu(&self, gpu_name: &str) -> CodecCapabilityVerdict {
        let mut verdict = CodecCapabilityVerdict::default();
        for rule in &self.rules {
            if let Ok(re) = Regex::new(&rule.gpu_regex)
                && re.is_match(gpu_name)
            {
                verdict.disable_hevc |= rule.disable_hevc;
                verdict.disable_av1 |= rule.disable_av1;
                verdict.enforce_rate_guard |= rule.enforce_rate_guard;
            }
        }
        verdict
    }
}

/// 编码器码率失控令牌桶兜底（吸收 `ffremote` 实测 AMD MFT 359Mbps 失控教训）。
#[derive(Clone, Debug)]
pub struct BitrateRunawayGuard {
    enabled: bool,
    target_kbps: u32,
    tokens_bytes: f64,
    burst_cap_bytes: f64,
}

impl BitrateRunawayGuard {
    pub fn new(enabled: bool, target_kbps: u32) -> Self {
        let cap = (f64::from(target_kbps.max(500)) * 125.0) * 0.5; // 500ms 突发预算
        Self {
            enabled,
            target_kbps: target_kbps.max(500),
            tokens_bytes: cap,
            burst_cap_bytes: cap,
        }
    }

    pub fn set_target_kbps(&mut self, target_kbps: u32) {
        self.target_kbps = target_kbps.max(500);
        self.burst_cap_bytes = (f64::from(self.target_kbps) * 125.0) * 0.5;
        self.tokens_bytes = self.tokens_bytes.min(self.burst_cap_bytes);
    }

    /// 判定本帧输入是否允许送入编码器（在编码前降帧而不是编码后丢 P 帧，彻底保护参考帧链）。
    pub fn admit_frame_before_encode(
        &mut self,
        elapsed_ms: u64,
        prev_encoded_bytes: usize,
    ) -> bool {
        if !self.enabled {
            return true;
        }
        let refill = (f64::from(self.target_kbps) * 125.0) * (elapsed_ms as f64 / 1000.0);
        self.tokens_bytes = (self.tokens_bytes + refill).min(self.burst_cap_bytes);
        self.tokens_bytes -= prev_encoded_bytes as f64;
        self.tokens_bytes >= 0.0
    }
}
