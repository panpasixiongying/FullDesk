//! NN 企业级网络与媒体增强引擎领域配置、预设档位与实时遥测模型（纯领域层，零 I/O 依赖）。
//!
//! 设计原则：
//! - 所有企业级算法均由统一总开关 `enabled` 与 12 项细粒度子开关（`[N1]`–`[N12]`）控制；
//! - 关闭总开关或任意子开关时，上层必须 100% 零开销回退至 `nnDesk` 原生行为，便于 A/B 对比；
//! - 每个已启用的算法均向 `UuEngineTelemetry` 上报实时触发态，确保 UI 与 HUD 可见可控、零“纸面通电”。

use serde::{Deserialize, Serialize};

use crate::{error::DomainError, nn_link_scorecard::EcmpPathStatus};

/// `alr_probe_max_bitrate_kbps` 允许的合法区间（kbps）：4 Mbps ~ 300 Mbps。
pub const MIN_ALR_PROBE_MAX_BITRATE_KBPS: u32 = 4_000;
pub const MAX_ALR_PROBE_MAX_BITRATE_KBPS: u32 = 300_000;

/// 链路切换冷却时间合法区间（秒）：5s ~ 300s。
pub const MIN_SWITCH_COOLDOWN_SECS: u32 = 5;
pub const MAX_SWITCH_COOLDOWN_SECS: u32 = 300;

/// 同档容差分数合法区间：0 ~ 50 分（NN 引擎默认约定 5 分以内视作同档）。
pub const MAX_SCORE_HYSTERESIS_MARGIN: u16 = 50;

/// 首包随机填充长度上限（字节）。
pub const MAX_OBFS_PAD_BYTES: u16 = 512;

/// Fake-TCP 穿透模式合法 MTU 范围（预留 Eth 14B + IPv4 20B + TCP 20B + TLS 1.3/AEAD 29B 零分片空间）。
pub const MIN_FAKETCP_MTU: u16 = 1_200;
pub const DEFAULT_FAKETCP_MTU: u16 = 1_350;
pub const MAX_FAKETCP_MTU: u16 = 1_350;

/// 链路传输算法模式选择：允许用户在「经典原生 nnDesk」、「NN 企业级增强」与「Fake-TCP 穿透（TLS 1.3）」之间自由切换。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkAlgorithmMode {
    /// 经典原生 nnDesk 链路算法（100% 保持原版 Iroh/QUIC/ABR/直连行为，零增强数据面介入）。
    Classic,
    /// NN 企业级增强链路算法（按下方子开关启用多中继评分、QoS 探测、包长黑洞绕行、ECMP 多源端口择优、置信界 RS-FEC 与相对防抖切线）。
    #[default]
    UuEnhanced,
    /// 纯 Rust 洁净室 Fake-TCP + TLS 1.3 记录伪装穿透模式（专治 UDP 封锁与运营商 UDP 强限速，自动互斥关闭 UDP 专属对抗项）。
    FakeTcpStealth,
}

impl LinkAlgorithmMode {
    /// 返回面向界面的中文展示名称。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Classic => "经典原生（QUIC）",
            Self::UuEnhanced => "Full 企业级协议",
            Self::FakeTcpStealth => "Fake-TCP 穿透（TLS 1.3）",
        }
    }
}

/// Fake-TCP 模式下浏览器 TLS 1.3 ClientHello 指纹预设。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TlsFingerprintPreset {
    #[default]
    Chrome,
    Firefox,
    Safari,
}

impl TlsFingerprintPreset {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Chrome => "Chrome TLS 1.3",
            Self::Firefox => "Firefox TLS 1.3",
            Self::Safari => "Safari TLS 1.3",
        }
    }
}

/// Fake-TCP 模式下的单层 FEC 归属仲裁（严格杜绝双层 FEC 带宽翻倍灾难）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FakeTcpFecOwner {
    /// 复用 nnDesk-Pro 四级置信界自适应 `[N8]` RS-FEC（LAN 旁路 + 公网按丢包分档），Fake-TCP 载体层关闭自身 FEC。
    #[default]
    UuAdaptiveFec,
    /// 仅由 Fake-TCP 载体层处理 FEC，自动关闭上层 `[N8]` RS-FEC。
    CarrierFec,
    /// 彻底关闭所有 FEC 冗余（极限省带宽模式）。
    Disabled,
}

impl FakeTcpFecOwner {
    pub const fn label(self) -> &'static str {
        match self {
            Self::UuAdaptiveFec => "仅 FF 数据面四级 RS-FEC（推荐）",
            Self::CarrierFec => "仅载体层 FEC",
            Self::Disabled => "关闭 FEC",
        }
    }
}

/// 纯 Rust 洁净室 Fake-TCP + TLS 1.3 伪装载体配置（向后兼容旧版 `settings.toml`）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FakeTcpConfig {
    /// 自托管服务端 Fake-TCP 监听地址（例如 `203.0.113.10:443`，留空时尝试从服务器地址自动推导）。
    pub server_addr: String,
    /// TLS 1.3 ClientHello SNI 伪装域名（须命中服务端 `server_names` 白名单）。
    pub sni: String,
    /// TLS 1.3 预共享认证密钥（绑定 `ISN_c || ISN_s || SNI` 生成 32B SessionID 认证标签，绝不明文传输）。
    pub psk: String,
    /// 浏览器 ClientHello 扩展顺序指纹预设。
    pub fingerprint: TlsFingerprintPreset,
    /// Fake-TCP 单帧最大有效负载 MTU（`1200..=1350`，防公网 IP 分片丢包）。
    pub mtu: u16,
    /// 单层 FEC 归属策略，严禁双层叠开。
    pub fec_owner: FakeTcpFecOwner,
    /// 是否自动下发/清理本机防火墙 `RST` 抑制规则（默认关闭，仅用户显式开启）。
    pub auto_firewall_rst_guard: bool,
    /// Fake-TCP 建链超时自动无感回退原生 QUIC/Relay 秒数（`1..=15`）。
    pub fallback_to_quic_secs: u8,
}

impl Default for FakeTcpConfig {
    fn default() -> Self {
        Self {
            server_addr: String::new(),
            sni: "www.microsoft.com".to_owned(),
            psk: String::new(),
            fingerprint: TlsFingerprintPreset::Chrome,
            mtu: DEFAULT_FAKETCP_MTU,
            fec_owner: FakeTcpFecOwner::UuAdaptiveFec,
            auto_firewall_rst_guard: false,
            fallback_to_quic_secs: 3,
        }
    }
}

impl FakeTcpConfig {
    pub fn validate(&self) -> Result<(), DomainError> {
        if !(MIN_FAKETCP_MTU..=MAX_FAKETCP_MTU).contains(&self.mtu) {
            return Err(DomainError::invalid_argument(
                "fake_tcp.mtu",
                format!(
                    "Fake-TCP MTU 必须在 {MIN_FAKETCP_MTU}..={MAX_FAKETCP_MTU} 字节之间以防公网分片"
                ),
            ));
        }
        if !(1..=15).contains(&self.fallback_to_quic_secs) {
            return Err(DomainError::invalid_argument(
                "fake_tcp.fallback_to_quic_secs",
                "Fake-TCP 回退超时必须在 1..=15 秒之间",
            ));
        }
        let sni = self.sni.trim();
        if sni.is_empty()
            || sni.len() > 253
            || !sni
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return Err(DomainError::invalid_argument(
                "fake_tcp.sni",
                "TLS 1.3 伪装 SNI 域名格式非法",
            ));
        }
        if self.psk.len() > 256 {
            return Err(DomainError::invalid_argument(
                "fake_tcp.psk",
                "Fake-TCP 预共享密钥长度不能超过 256 字符",
            ));
        }
        Ok(())
    }
}

/// 协议组合冲突/协同诊断条目（供设置页可视化展示与自动化门禁核验）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProtocolConflictItem {
    pub module_key: String,
    pub module: String,
    pub reason: String,
}

/// 当前配置下的协议协同与自动互斥裁决报告。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProtocolConflictReport {
    /// 当前实际生效的主传输载体模式。
    pub effective_mode: LinkAlgorithmMode,
    /// 当前生效的载荷 MTU 上限（字节）。
    pub effective_mtu_bytes: u16,
    /// 被当前主传输载体自动互斥抑制（不会在运行期叠加）的开关列表。
    pub suppressed: Vec<ProtocolConflictItem>,
    /// 与当前主传输载体正交协同、正常生效的能力列表。
    pub synergistic: Vec<String>,
}

/// NN 企业级增强引擎一键预设档位。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UuEnginePreset {
    /// 完全关闭（100% nnDesk 原生管线）。
    Off,
    /// 均衡增强（推荐默认）：开启 ALR 防糊、相对判据防抖、限速感知、多中继路由与硬件/交互护栏。
    #[default]
    Balanced,
    /// 弱网抗限速：在均衡模式基础上启用 L1 恒速多端口探测热替换、L3 首包填充与公网四级自适应 RS-FEC。
    WeakNetQos,
    /// 极致低延迟云游：开启高上限 2x 快探测（150 Mbps）、短冷却切路与硬件低延迟护栏。
    ExtremeGame,
    /// 用户逐项手动自定义。
    Custom,
}

impl UuEnginePreset {
    /// 返回面向界面的中文展示名称。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "关闭（原生）",
            Self::Balanced => "均衡增强（推荐）",
            Self::WeakNetQos => "弱网抗限速",
            Self::ExtremeGame => "极致低延迟",
            Self::Custom => "自定义",
        }
    }
}

/// 旁路流量监测器对当前链路异常根因的归因结果。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrafficShapingVerdict {
    /// 链路健康，无明显拥塞或整形特征。
    #[default]
    Healthy,
    /// RTT 上升且伴随丢包：真实网络拥塞（应由 ABR 平滑降码率）。
    NetworkCongestion,
    /// RTT 平稳但吞吐被削平锁死或呈令牌桶锯齿抖动：疑似运营商限速/整形（优先换端口/中继）。
    IspTrafficShaping,
}

impl TrafficShapingVerdict {
    /// 返回面向 HUD 的精简中文状态标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Healthy => "正常",
            Self::NetworkCongestion => "链路拥塞",
            Self::IspTrafficShaping => "疑似限速",
        }
    }
}

/// 四级自适应 RS-FEC 当前生效档位。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FecTierKind {
    /// 总开关或 FEC 开关未启用。
    #[default]
    Disabled,
    /// 局域网/回环链路强制自动旁路，省 15%~25% 带宽。
    BypassLan,
    /// 公网 0%~1% 丢包：直通不编码（`GrpDirCoder`）。
    Direct,
    /// 公网关键帧（IDR）2x 纯复制冗余（`GrpDupCoder`）。
    DupKeyframe,
    /// 公网 1%~3% 丢包：轻量 XOR 奇偶校验（`GrpXorCoder`）。
    Xor,
    /// 公网 >=3% 丢包：Reed-Solomon GF(256) 纠错（`GrpRSCoder`）。
    RsGf256,
}

impl FecTierKind {
    /// 返回面向 HUD 的精简标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Disabled => "关",
            Self::BypassLan => "LAN旁路",
            Self::Direct => "直通",
            Self::DupKeyframe => "IDR×2",
            Self::Xor => "XOR",
            Self::RsGf256 => "RS-GF256",
        }
    }
}

const fn default_true() -> bool {
    true
}

/// NN 企业级网络与媒体增强引擎完整可持久化开关配置。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UuEngineConfig {
    /// 总开关：关闭时 100% 回退 `nnDesk` 原生管线。
    pub enabled: bool,
    /// 链路传输算法选择（`classic` 走 100% 原生 nnDesk 链路；`uu_enhanced` 走可开关 NN 企业级增强数据面）。
    #[serde(default)]
    pub link_mode: LinkAlgorithmMode,
    /// 当前预设模式。
    pub preset: UuEnginePreset,

    // --- A. 拥塞与防抖算法 ---
    /// `[N1]` ALR 严格样本冻结 + 唤醒 2x 有界快探测（根治“静止一会儿一动就糊”）。
    pub alr_fast_probe: bool,
    /// `[N1]` ALR 唤醒 2x 探测码率上限（kbps，1080p 默认 80_000，4K 可设 150_000）。
    pub alr_probe_max_bitrate_kbps: u32,
    /// `[N2]` 运行期相对判据 + 影子对照通道 + 5 分容差防抖（根治全网波动瞎跳）。
    pub relative_path_switch: bool,
    /// `[N2]` 链路切换最短冷却时间（秒，默认 45s）。
    pub switch_cooldown_secs: u32,
    /// `[N2]` 同档容差分数（默认 5 分，分差内视为同档不触发切换）。
    pub score_hysteresis_margin: u16,

    // --- B. 运营商 UDP QoS 多层对抗 ---
    /// `[N3]` L1 恒速多端口探测 (`max(50, 3.75*n) ms`) + 每连接一次性热替换钉死。
    pub qos_port_scanner: bool,
    /// `[N4]` L2 多源端口轮转发送（对抗 ISP 五元组/单端口令牌桶限速）。
    pub qos_multi_src_port: bool,
    /// `[N5]` 旁路流量限速感知器（区分“真实拥塞”与“运营商整形锁速”）。
    pub qos_shaping_detector: bool,
    /// `[N6]` L3 首包随机长度填充混淆（对抗 DPI/校园网首包特征限速）。
    pub qos_first_packet_obfs: bool,
    /// `[N6]` 首包随机填充最小长度（字节）。
    pub obfs_pad_min_bytes: u16,
    /// `[N6]` 首包随机填充最大长度（字节）。
    pub obfs_pad_max_bytes: u16,

    // --- C. 多中继路由、弱网纠错与包长/ECMP 护航 ---
    /// `[N7]` 多中继 1000 分总路径路由评分 + 5 分同档 29.3% 概率分摊 + 初始 pending 探测。
    pub multi_relay_score_router: bool,
    /// `[N8]` 95% 置信界四级自适应 RS-FEC（LAN 自动旁路省带宽，公网按丢包置信上界切换 Dir/Dup/Xor/RS-GF256）。
    pub adaptive_rs_fec: bool,

    // --- D. 采集/编码与交互企业级护栏 ---
    /// `[N9]` 媒体稳态护栏：在途上限=1帧丢弃不重试 + 单脏区快路径 + 跨卡三档定死 + GPU 规则黑名单。
    pub media_enterprise_guard: bool,
    /// `[N10]` 交互细节增强：拖拽手势 ID + Emoji 代理对 + DPI 光标缓存 + 条件式还原麦克风。
    pub input_audio_polish: bool,

    // --- E. 新一代弱网抗黑洞与 ECMP 多路护航 ---
    /// `[N11]` UDP 包长黑洞自动扫描 + 动态 PMTU 钳制 + 密文内 Pad-Up 绕行。
    #[serde(default = "default_true")]
    pub drop_window_avoidance: bool,
    /// `[N12]` ECMP 多源端口并行探测 + 上下行独立择优（最多 4 路自动躲开高丢包路由）。
    #[serde(default = "default_true")]
    pub ecmp_multipath_select: bool,

    // --- F. 纯 Rust 洁净室 Fake-TCP + TLS 1.3 伪装穿透配置 ---
    /// Fake-TCP 穿透模式参数（仅在 `link_mode == FakeTcpStealth` 时激活，自动互斥关闭 UDP 专属项）。
    #[serde(default)]
    pub fake_tcp: FakeTcpConfig,
}

impl Default for UuEngineConfig {
    fn default() -> Self {
        Self::balanced()
    }
}

impl UuEngineConfig {
    /// 完全关闭预设：100% 走 `nnDesk` 原生行为。
    pub const fn off() -> Self {
        Self {
            enabled: false,
            link_mode: LinkAlgorithmMode::Classic,
            preset: UuEnginePreset::Off,
            alr_fast_probe: false,
            alr_probe_max_bitrate_kbps: 80_000,
            relative_path_switch: false,
            switch_cooldown_secs: 45,
            score_hysteresis_margin: 5,
            qos_port_scanner: false,
            qos_multi_src_port: false,
            qos_shaping_detector: false,
            qos_first_packet_obfs: false,
            obfs_pad_min_bytes: 16,
            obfs_pad_max_bytes: 96,
            multi_relay_score_router: false,
            adaptive_rs_fec: false,
            media_enterprise_guard: false,
            input_audio_polish: false,
            drop_window_avoidance: false,
            ecmp_multipath_select: false,
            fake_tcp: FakeTcpConfig {
                server_addr: String::new(),
                sni: String::new(),
                psk: String::new(),
                fingerprint: TlsFingerprintPreset::Chrome,
                mtu: DEFAULT_FAKETCP_MTU,
                fec_owner: FakeTcpFecOwner::UuAdaptiveFec,
                auto_firewall_rst_guard: false,
                fallback_to_quic_secs: 3,
            },
        }
    }

    /// 均衡增强预设（默认推荐）：开启全部零副作用核心稳态算法。
    pub const fn balanced() -> Self {
        Self {
            enabled: true,
            link_mode: LinkAlgorithmMode::UuEnhanced,
            preset: UuEnginePreset::Balanced,
            alr_fast_probe: true,
            alr_probe_max_bitrate_kbps: 80_000,
            relative_path_switch: true,
            switch_cooldown_secs: 45,
            score_hysteresis_margin: 5,
            qos_port_scanner: false,
            qos_multi_src_port: false,
            qos_shaping_detector: true,
            qos_first_packet_obfs: false,
            obfs_pad_min_bytes: 16,
            obfs_pad_max_bytes: 96,
            multi_relay_score_router: true,
            adaptive_rs_fec: false,
            media_enterprise_guard: true,
            input_audio_polish: true,
            drop_window_avoidance: true,
            ecmp_multipath_select: true,
            fake_tcp: FakeTcpConfig {
                server_addr: String::new(),
                sni: String::new(),
                psk: String::new(),
                fingerprint: TlsFingerprintPreset::Chrome,
                mtu: DEFAULT_FAKETCP_MTU,
                fec_owner: FakeTcpFecOwner::UuAdaptiveFec,
                auto_firewall_rst_guard: false,
                fallback_to_quic_secs: 3,
            },
        }
    }

    /// 弱网抗限速预设：开启运营商 QoS L1/L3 对抗、限速感知与公网自适应 RS-FEC。
    pub const fn weak_net_qos() -> Self {
        Self {
            enabled: true,
            link_mode: LinkAlgorithmMode::UuEnhanced,
            preset: UuEnginePreset::WeakNetQos,
            alr_fast_probe: true,
            alr_probe_max_bitrate_kbps: 80_000,
            relative_path_switch: true,
            switch_cooldown_secs: 60,
            score_hysteresis_margin: 5,
            qos_port_scanner: true,
            qos_multi_src_port: false,
            qos_shaping_detector: true,
            qos_first_packet_obfs: true,
            obfs_pad_min_bytes: 24,
            obfs_pad_max_bytes: 128,
            multi_relay_score_router: true,
            adaptive_rs_fec: true,
            media_enterprise_guard: true,
            input_audio_polish: true,
            drop_window_avoidance: true,
            ecmp_multipath_select: true,
            fake_tcp: FakeTcpConfig {
                server_addr: String::new(),
                sni: String::new(),
                psk: String::new(),
                fingerprint: TlsFingerprintPreset::Chrome,
                mtu: DEFAULT_FAKETCP_MTU,
                fec_owner: FakeTcpFecOwner::UuAdaptiveFec,
                auto_firewall_rst_guard: false,
                fallback_to_quic_secs: 3,
            },
        }
    }

    /// 极致低延迟预设：适合 4K120/144Hz 云游与高刷创作，提高 2x 快探测上限并缩短切换冷却。
    pub const fn extreme_game() -> Self {
        Self {
            enabled: true,
            link_mode: LinkAlgorithmMode::UuEnhanced,
            preset: UuEnginePreset::ExtremeGame,
            alr_fast_probe: true,
            alr_probe_max_bitrate_kbps: 150_000,
            relative_path_switch: true,
            switch_cooldown_secs: 30,
            score_hysteresis_margin: 5,
            qos_port_scanner: true,
            qos_multi_src_port: false,
            qos_shaping_detector: true,
            qos_first_packet_obfs: false,
            obfs_pad_min_bytes: 16,
            obfs_pad_max_bytes: 96,
            multi_relay_score_router: true,
            adaptive_rs_fec: true,
            media_enterprise_guard: true,
            input_audio_polish: true,
            drop_window_avoidance: true,
            ecmp_multipath_select: true,
            fake_tcp: FakeTcpConfig {
                server_addr: String::new(),
                sni: String::new(),
                psk: String::new(),
                fingerprint: TlsFingerprintPreset::Chrome,
                mtu: DEFAULT_FAKETCP_MTU,
                fec_owner: FakeTcpFecOwner::UuAdaptiveFec,
                auto_firewall_rst_guard: false,
                fallback_to_quic_secs: 3,
            },
        }
    }

    /// 确保切换至 Fake-TCP 穿透模式时已具备合法默认 SNI 与 MTU。
    pub fn ensure_faketcp_defaults(&mut self) {
        if self.fake_tcp.sni.trim().is_empty() {
            self.fake_tcp.sni = "www.microsoft.com".to_owned();
        }
        self.fake_tcp.mtu = self.fake_tcp.mtu.clamp(MIN_FAKETCP_MTU, MAX_FAKETCP_MTU);
        self.fake_tcp.fallback_to_quic_secs = self.fake_tcp.fallback_to_quic_secs.clamp(1, 15);
    }

    /// 按预设档位重置全部开关（选 `Custom` 时仅保持现状并开启总开关）。
    pub fn apply_preset(&mut self, preset: UuEnginePreset) {
        match preset {
            UuEnginePreset::Off => *self = Self::off(),
            UuEnginePreset::Balanced => *self = Self::balanced(),
            UuEnginePreset::WeakNetQos => *self = Self::weak_net_qos(),
            UuEnginePreset::ExtremeGame => *self = Self::extreme_game(),
            UuEnginePreset::Custom => {
                self.enabled = true;
                self.preset = UuEnginePreset::Custom;
            }
        }
    }

    /// 返回当前实际生效的链路算法模式：总开关关闭或选择 `Classic` 时严格走原生 nnDesk 链路。
    pub const fn effective_link_mode(&self) -> LinkAlgorithmMode {
        if !self.enabled {
            return LinkAlgorithmMode::Classic;
        }
        self.link_mode
    }

    /// 判断当前是否真正启用了 NN 企业级增强链路数据面（含 `UuEnhanced` 与 `FakeTcpStealth` 协同算法层）。
    pub const fn is_uu_link_active(&self) -> bool {
        matches!(
            self.effective_link_mode(),
            LinkAlgorithmMode::UuEnhanced | LinkAlgorithmMode::FakeTcpStealth
        )
    }

    /// 判断当前是否激活了「Fake-TCP + TLS 1.3 伪装穿透」传输载体。
    pub const fn is_faketcp_active(&self) -> bool {
        matches!(
            self.effective_link_mode(),
            LinkAlgorithmMode::FakeTcpStealth
        )
    }

    /// 返回当前生效的单包有效负载 MTU 上限（Fake-TCP 下强制收敛至 `1200..=1350` 防公网分片）。
    pub const fn effective_mtu_bytes(&self) -> u16 {
        if self.is_faketcp_active() {
            if self.fake_tcp.mtu < MIN_FAKETCP_MTU {
                MIN_FAKETCP_MTU
            } else if self.fake_tcp.mtu > MAX_FAKETCP_MTU {
                MAX_FAKETCP_MTU
            } else {
                self.fake_tcp.mtu
            }
        } else {
            1_400
        }
    }

    /// 是否允许发起 WebRTC P2P（UDP ICE）自动升级：Fake-TCP 穿透模式下自动禁止，防止误回落被封/限速的 UDP。
    pub const fn effective_webrtc_p2p_upgrade(&self) -> bool {
        !self.is_faketcp_active()
    }

    /// 统计当前实际生效（已扣除互斥抑制项）的子算法数量（共 12 项）。
    pub const fn active_algorithm_count(&self) -> u8 {
        if !self.is_uu_link_active() {
            return 0;
        }
        (self.effective_alr_fast_probe() as u8)
            + (self.effective_relative_path_switch() as u8)
            + (self.effective_qos_port_scanner() as u8)
            + (self.effective_qos_multi_src_port() as u8)
            + (self.effective_qos_shaping_detector() as u8)
            + (self.effective_qos_first_packet_obfs() as u8)
            + (self.effective_multi_relay_score_router() as u8)
            + (self.effective_adaptive_rs_fec() as u8)
            + (self.effective_media_enterprise_guard() as u8)
            + (self.effective_input_audio_polish() as u8)
            + (self.effective_drop_window_avoidance() as u8)
            + (self.effective_ecmp_multipath_select() as u8)
    }

    pub const fn effective_alr_fast_probe(&self) -> bool {
        self.is_uu_link_active() && self.alr_fast_probe
    }

    pub const fn effective_relative_path_switch(&self) -> bool {
        self.is_uu_link_active() && self.relative_path_switch
    }

    /// `[U3]` 仅适用于 UDP/QUIC：Fake-TCP 穿透模式下硬互斥关闭。
    pub const fn effective_qos_port_scanner(&self) -> bool {
        matches!(self.effective_link_mode(), LinkAlgorithmMode::UuEnhanced) && self.qos_port_scanner
    }

    /// `[U4]` 多源端口轮换会破坏 Fake-TCP 有状态四元组与 NAT 映射：Fake-TCP 模式下硬互斥关闭。
    pub const fn effective_qos_multi_src_port(&self) -> bool {
        matches!(self.effective_link_mode(), LinkAlgorithmMode::UuEnhanced)
            && self.qos_multi_src_port
    }

    pub const fn effective_qos_shaping_detector(&self) -> bool {
        self.is_uu_link_active() && self.qos_shaping_detector
    }

    /// `[U6]` UDP 首包 `UP` 魔数填充会破坏 TLS 1.3 `17 03 03` 记录头指纹：Fake-TCP 模式下硬互斥关闭。
    pub const fn effective_qos_first_packet_obfs(&self) -> bool {
        matches!(self.effective_link_mode(), LinkAlgorithmMode::UuEnhanced)
            && self.qos_first_packet_obfs
    }

    pub const fn effective_multi_relay_score_router(&self) -> bool {
        self.is_uu_link_active() && self.multi_relay_score_router
    }

    /// `[U8]` 单层 FEC 互斥门禁：Fake-TCP 模式下仅在 `fec_owner == UuAdaptiveFec` 时生效，严禁双层 FEC 叠开。
    pub const fn effective_adaptive_rs_fec(&self) -> bool {
        if !self.is_uu_link_active() || !self.adaptive_rs_fec {
            return false;
        }
        if self.is_faketcp_active() {
            matches!(self.fake_tcp.fec_owner, FakeTcpFecOwner::UuAdaptiveFec)
        } else {
            true
        }
    }

    pub const fn effective_media_enterprise_guard(&self) -> bool {
        self.is_uu_link_active() && self.media_enterprise_guard
    }

    pub const fn effective_input_audio_polish(&self) -> bool {
        self.is_uu_link_active() && self.input_audio_polish
    }

    /// `[N11]` UDP 包长黑洞自动绕行与动态 PMTU（在 NN 增强模式全量生效；Fake-TCP 模式下与 TLS 记录层协同执行 PMTU 钳制）。
    pub const fn effective_drop_window_avoidance(&self) -> bool {
        self.is_uu_link_active() && self.drop_window_avoidance
    }

    /// `[N12]` ECMP 多源端口并行探测与择优（仅适用于 UDP/QUIC；Fake-TCP 有状态四元组模式下硬互斥关闭）。
    pub const fn effective_ecmp_multipath_select(&self) -> bool {
        matches!(self.effective_link_mode(), LinkAlgorithmMode::UuEnhanced)
            && self.ecmp_multipath_select
    }

    /// 生成当前链路模式下的协议协同与互斥裁决报告（供 UI 提示与单测断言）。
    pub fn conflict_report(&self) -> ProtocolConflictReport {
        let mut report = ProtocolConflictReport {
            effective_mode: self.effective_link_mode(),
            effective_mtu_bytes: self.effective_mtu_bytes(),
            suppressed: Vec::new(),
            synergistic: Vec::new(),
        };
        if !self.is_faketcp_active() {
            if self.is_uu_link_active() {
                report.synergistic.extend(
                    [
                        "[F1] ALR 快探测",
                        "[F2] 相对判据切线",
                        "[F3~F6] UDP QoS 对抗",
                        "[F7] 多中继评分",
                        "[F8] 95% 置信界 RS-FEC",
                        "[F9~F10] 媒体/交互护栏",
                        "[F11] UDP 包长黑洞绕行 + 动态 PMTU",
                        "[F12] ECMP 多源端口并行择优",
                    ]
                    .into_iter()
                    .map(str::to_owned),
                );
            }
            return report;
        }

        report.synergistic.extend(
            [
                "[F1] ALR 样本冻结与快探测",
                "[F2] QUIC↔Fake-TCP 跨载体相对切线",
                "[F5] 运营商限速感知触发",
                "[F7] 多节点 1000 分路由择优",
                "[F9~F10] 媒体护栏 / 交互增强",
                "[F11] 动态 PMTU 零分片钳制",
                "全部上层平面（白板/打印/终端/手柄/MCP/SPAKE2）",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        report.suppressed.push(ProtocolConflictItem {
            module_key: "u3_port_scanner".to_owned(),
            module: "[F3] UDP 多端口探测".to_owned(),
            reason: "Fake-TCP 走伪造 TCP 443 伪装，自动禁用 UDP 探测".to_owned(),
        });
        report.suppressed.push(ProtocolConflictItem {
            module_key: "u4_multi_src_port".to_owned(),
            module: "[F4] 多源端口轮换".to_owned(),
            reason: "轮换源口会破坏 Fake-TCP 有状态四元组 seq/ack 与 NAT 映射".to_owned(),
        });
        report.suppressed.push(ProtocolConflictItem {
            module_key: "u6_first_packet_obfs".to_owned(),
            module: "[F6] UDP 首包随机填充".to_owned(),
            reason: "Fake-TCP 已封装标准 TLS 1.3 记录头，叠加填充会破坏指纹".to_owned(),
        });
        report.suppressed.push(ProtocolConflictItem {
            module_key: "n12_ecmp_multipath".to_owned(),
            module: "[F12] ECMP 多源端口并行择优".to_owned(),
            reason: "Fake-TCP 绑定单一伪装 TCP 四元组，自动关闭多源端口并行发包".to_owned(),
        });
        report.suppressed.push(ProtocolConflictItem {
            module_key: "webrtc_p2p_upgrade".to_owned(),
            module: "WebRTC UDP P2P 自动升级".to_owned(),
            reason: "防止流量回落至被阻断或限速的 UDP 路径".to_owned(),
        });
        if self.fake_tcp.fec_owner != FakeTcpFecOwner::UuAdaptiveFec {
            report.suppressed.push(ProtocolConflictItem {
                module_key: "u8_adaptive_rs_fec".to_owned(),
                module: "[F8] FF 数据面自适应 RS-FEC".to_owned(),
                reason: "当前 FEC 归属设为载体层或关闭，严禁双层 FEC 叠开造成带宽翻倍".to_owned(),
            });
        }
        report
    }

    /// 校验全部参数边界，杜绝非法配置落盘。
    pub fn validate(&self) -> Result<(), DomainError> {
        if !(MIN_ALR_PROBE_MAX_BITRATE_KBPS..=MAX_ALR_PROBE_MAX_BITRATE_KBPS)
            .contains(&self.alr_probe_max_bitrate_kbps)
        {
            return Err(DomainError::invalid_argument(
                "alr_probe_max_bitrate_kbps",
                format!(
                    "ALR 探测码率上限必须在 {MIN_ALR_PROBE_MAX_BITRATE_KBPS}..={MAX_ALR_PROBE_MAX_BITRATE_KBPS} kbps 之间"
                ),
            ));
        }
        if !(MIN_SWITCH_COOLDOWN_SECS..=MAX_SWITCH_COOLDOWN_SECS)
            .contains(&self.switch_cooldown_secs)
        {
            return Err(DomainError::invalid_argument(
                "switch_cooldown_secs",
                format!(
                    "链路切换冷却时间必须在 {MIN_SWITCH_COOLDOWN_SECS}..={MAX_SWITCH_COOLDOWN_SECS} 秒之间"
                ),
            ));
        }
        if self.score_hysteresis_margin > MAX_SCORE_HYSTERESIS_MARGIN {
            return Err(DomainError::invalid_argument(
                "score_hysteresis_margin",
                format!("同档容差分数不能超过 {MAX_SCORE_HYSTERESIS_MARGIN}"),
            ));
        }
        if self.obfs_pad_min_bytes > self.obfs_pad_max_bytes
            || self.obfs_pad_max_bytes > MAX_OBFS_PAD_BYTES
        {
            return Err(DomainError::invalid_argument(
                "obfs_pad_bytes",
                format!("首包填充区间必须满足 min <= max 且不超过 {MAX_OBFS_PAD_BYTES} 字节"),
            ));
        }
        if !self.fake_tcp.sni.is_empty() || self.is_faketcp_active() {
            self.fake_tcp.validate()?;
        }
        Ok(())
    }
}

/// 面向会话 HUD 与网络诊断面板的 NN 企业级增强引擎实时运行态快照。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UuEngineTelemetry {
    pub enabled: bool,
    #[serde(default)]
    pub link_mode: LinkAlgorithmMode,
    pub active_count: u8,
    pub alr_frozen: bool,
    pub alr_fast_probing: bool,
    pub shaping_verdict: TrafficShapingVerdict,
    pub active_qos_port: Option<u16>,
    pub port_swapped_once: bool,
    pub fec_tier: FecTierKind,
    pub fec_recovered_packets: u64,
    #[serde(default)]
    pub fec_encoded_blocks: u64,
    #[serde(default)]
    pub obfs_padded_packets: u64,
    #[serde(default)]
    pub src_port_rotations: u32,
    #[serde(default)]
    pub path_switches: u32,
    #[serde(default)]
    pub selected_relay_url: Option<String>,
    #[serde(default)]
    pub selected_relay_score: Option<u16>,
    pub media_dropped_inflight_frames: u64,
    #[serde(default)]
    pub fake_tcp_active: bool,
    #[serde(default)]
    pub fake_tcp_sni: Option<String>,
    #[serde(default)]
    pub fake_tcp_mtu: u16,
    #[serde(default)]
    pub fake_tcp_suppressed_conflicts: u8,
    /// 综合体验评分（`0..=100`，0 表示尚未完成采样）。
    #[serde(default)]
    pub experience_score: u8,
    /// 原始物理通道丢包率（`× 10`，例如 `142` = `14.2%`）。
    #[serde(default)]
    pub raw_loss_pct_x10: u16,
    /// 经 NN 置信界 RS-FEC 重建后的残余丢包率（`× 10`）。
    #[serde(default)]
    pub residual_loss_pct_x10: u16,
    /// `[N8+]` 95% 单侧置信上界丢包估计（`× 10`）。
    #[serde(default)]
    pub fec_confidence_upper_loss_x10: u16,
    /// `[N11]` 检测到的 UDP 包长黑洞闭区间 `[lo, hi]`（均为 0 表示全包长畅通）。
    #[serde(default)]
    pub drop_window_lo: u16,
    #[serde(default)]
    pub drop_window_hi: u16,
    /// `[N11]` 累计密文内自动 Pad-Up 绕过黑洞的报文数。
    #[serde(default)]
    pub drop_window_dodged_packets: u64,
    /// `[N11]` 实测收敛的可用 PMTU（字节，0 表示默认 1400B）。
    #[serde(default)]
    pub effective_pmtu_bytes: u16,
    /// `[N12]` ECMP 并行活跃路径数与自动避开的高丢包路径数。
    #[serde(default)]
    pub ecmp_active_paths: u8,
    #[serde(default)]
    pub ecmp_avoided_paths: u8,
    /// `[N12]` 当前 ECMP 源端口健康明细（最多 4 路）。
    #[serde(default)]
    pub ecmp_paths: Vec<EcmpPathStatus>,
}

/// 传输协议平滑切换（Make-Before-Break · 先建后切）的 5 阶段状态机相位。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CarrierHandoffPhase {
    /// 稳态运行，无进行中的协议切换。
    #[default]
    Idle,
    /// 阶段 1/5：后台预热探测目标协议可用性与本机环境（旧链路保持 100% 发帧）。
    Probing,
    /// 阶段 2/5：并行建链握手并分配下一代 Epoch（Make-Before-Break）。
    ParallelHandshake,
    /// 阶段 3/5：原子仲裁协议互斥门禁、单层 FEC 与 MTU 边界。
    Arbitrating,
    /// 阶段 4/5：在下一 IDR 关键帧边界原子切换数据面与配置（控制/文件/终端零中断）。
    IdrCutover,
    /// 阶段 5/5：旧链路宽限排空 200ms 在途包并优雅释放。
    DrainingOld,
    /// 目标协议探测或握手失败，已零丢帧自动回滚至原主载体。
    RolledBack,
}

impl CarrierHandoffPhase {
    /// 返回状态机阶段序号（1..=5；`Idle` 返回 0，`RolledBack` 返回 2）。
    pub const fn step_index(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Probing => 1,
            Self::ParallelHandshake | Self::RolledBack => 2,
            Self::Arbitrating => 3,
            Self::IdrCutover => 4,
            Self::DrainingOld => 5,
        }
    }

    pub const fn is_in_progress(self) -> bool {
        matches!(
            self,
            Self::Probing
                | Self::ParallelHandshake
                | Self::Arbitrating
                | Self::IdrCutover
                | Self::DrainingOld
        )
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "稳态运行",
            Self::Probing => "1/5 预热与环境核验",
            Self::ParallelHandshake => "2/5 并行建链握手",
            Self::Arbitrating => "3/5 互斥规则仲裁",
            Self::IdrCutover => "4/5 IDR 边界原子切流",
            Self::DrainingOld => "5/5 旧链路 200ms 排空",
            Self::RolledBack => "已零断帧自动回滚",
        }
    }
}

/// 传输协议平滑切换审计事件条目。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CarrierHandoffEvent {
    pub epoch: u64,
    pub from_mode: LinkAlgorithmMode,
    pub to_mode: LinkAlgorithmMode,
    pub rolled_back: bool,
    pub elapsed_ms: u32,
    pub detail: String,
}

/// 面向主控台「传输控制中心」与会话内「控制中心」共享的实时平滑切流快照。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CarrierHandoffSnapshot {
    pub active_mode: LinkAlgorithmMode,
    pub target_mode: Option<LinkAlgorithmMode>,
    pub epoch: u64,
    pub phase: CarrierHandoffPhase,
    pub last_switch_ms: Option<u32>,
    pub last_probe_rtt_ms: Option<u32>,
    pub last_error: Option<String>,
    pub zero_frame_drop: bool,
    pub recent_events: Vec<CarrierHandoffEvent>,
}

impl Default for CarrierHandoffSnapshot {
    fn default() -> Self {
        Self {
            active_mode: LinkAlgorithmMode::UuEnhanced,
            target_mode: None,
            epoch: 1,
            phase: CarrierHandoffPhase::Idle,
            last_switch_ms: None,
            last_probe_rtt_ms: None,
            last_error: None,
            zero_frame_drop: true,
            recent_events: Vec::new(),
        }
    }
}
