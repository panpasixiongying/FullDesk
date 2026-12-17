//! NN 企业级增强引擎「链路战绩卡（Link Scorecard）」与「一键深度链路体检」纯领域模型。
//!
//! 设计目标：
//! - 将后台抗丢包、ECMP 多源端口并行择优、UDP 包长黑洞自动绕行与动态 PMTU 的真实运行成果
//!   沉淀为结构化可序列化快照，供「传输协议控制中心」与「远控会话 HUD」统一渲染；
//! - 纯领域计算，零 I/O 与平台依赖。
//!
//! @author kongweiguang

use serde::{Deserialize, Serialize};

use crate::uu_engine::{LinkAlgorithmMode, UuEnginePreset};

/// 单个包长探测桶的通过状态（用于渲染包长黑洞可视化扫描条）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PacketSizeProbeStatus {
    /// 该包长探测畅通无拦截。
    #[default]
    Passed,
    /// 命中中间盒/防火墙包长黑洞（基准包正常但该长度段异常丢弃）。
    Dropped,
    /// 超出路径真实 PMTU 上限，自动钳制避免 IP 分片丢包。
    OverMtu,
}

impl PacketSizeProbeStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Passed => "畅通",
            Self::Dropped => "黑洞拦截",
            Self::OverMtu => "超 PMTU",
        }
    }
}

/// 单个包长扫描桶的实测统计结果。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PacketSizeBucketProbe {
    pub size_bytes: u16,
    pub sent: u16,
    pub received: u16,
    pub rtt_ms: Option<u16>,
    pub status: PacketSizeProbeStatus,
}

/// `[N11]` UDP 包长黑洞与动态 PMTU 实时状态快照。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DropWindowState {
    /// 是否已完成至少一轮包长/PMTU 扫描。
    pub probed: bool,
    /// 若命中静默丢包区间，记录 `(lo_bytes, hi_bytes)`（线缆 UDP 载荷字节闭区间）。
    pub detected_window: Option<(u16, u16)>,
    /// 当前实测收敛的可用 PMTU（字节，默认 1400）。
    pub effective_pmtu_bytes: u16,
    /// 累计通过密文内 Pad-Up 绕过黑洞区间的报文数。
    pub dodged_packets: u64,
    /// 各标准探测桶明细（供 UI 绘制绿/红/灰包长健康条）。
    pub buckets: Vec<PacketSizeBucketProbe>,
}

impl Default for DropWindowState {
    fn default() -> Self {
        Self {
            probed: false,
            detected_window: None,
            effective_pmtu_bytes: 1_400,
            dodged_packets: 0,
            buckets: Vec::new(),
        }
    }
}

/// `[N12]` ECMP 多源端口并行路径角色状态。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EcmpPathRole {
    /// 最优低丢包、低延迟主用路径。
    #[default]
    Primary,
    /// 指标接近主路的并发送流路径。
    Active,
    /// 低频心跳保活、随时待命切入的热备路径。
    Standby,
    /// 丢包偏高或延迟劣化，已被内核主动避让的坏路由。
    Avoided,
}

impl EcmpPathRole {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Primary => "★ 主用",
            Self::Active => "★ 并发",
            Self::Standby => "热备",
            Self::Avoided => "已避开",
        }
    }
}

/// 单条 ECMP 源端口路径的实时路况快照（供 UI 渲染 4 路并行健康条）。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct EcmpPathStatus {
    /// 槽位编号（`1..=4`）。
    pub slot_id: u8,
    /// 本地绑定的源端口号。
    pub local_port: u16,
    /// 实测平滑 RTT（毫秒）。
    pub rtt_ms: u16,
    /// 实测丢包率（`× 10`，例如 `142` 表示 `14.2%`）。
    pub loss_pct_x10: u16,
    /// 当前调度角色。
    pub role: EcmpPathRole,
    pub sent_packets: u64,
    pub acked_packets: u64,
}

impl EcmpPathStatus {
    /// 计算单条路径的 `0..=100` 健康分，驱动 UI 进度条长度与配色。
    pub fn health_percent(&self) -> u8 {
        let loss_pct = f32::from(self.loss_pct_x10) / 10.0;
        let loss_penalty = (loss_pct * 4.2).min(78.0);
        let rtt_penalty = ((f32::from(self.rtt_ms) - 20.0).max(0.0) * 0.18).min(22.0);
        (100.0 - loss_penalty - rtt_penalty).clamp(4.0, 100.0).round() as u8
    }
}

/// 综合链路体验评分等级。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkScoreGrade {
    #[default]
    S,
    A,
    B,
    C,
    D,
}

impl LinkScoreGrade {
    pub const fn label(self) -> &'static str {
        match self {
            Self::S => "S 极速护航",
            Self::A => "A 稳健护航",
            Self::B => "B 流畅可用",
            Self::C => "C 弱网兜底",
            Self::D => "D 链路恶劣",
        }
    }

    pub const fn short_letter(self) -> &'static str {
        match self {
            Self::S => "S",
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
            Self::D => "D",
        }
    }
}

/// 根据残余丢包率、RTT、抖动与护航状态计算透明可解释的 `0..=100` 链路体验评分。
///
/// 权重聚焦「用户真实体感」：残余丢包（经 FEC 恢复后画面真正感受到的丢包）权重最高，
/// 其次为延迟抖动与往返 RTT；原始物理链路丢包已被 FEC 救回的部分不扣主体验分。
pub fn compute_link_experience_score(
    residual_loss_pct: f32,
    rtt_ms: u32,
    jitter_ms: u32,
) -> (u8, LinkScoreGrade) {
    let loss = residual_loss_pct.clamp(0.0, 100.0);
    let loss_penalty = if loss <= 0.2 {
        loss * 10.0
    } else if loss <= 2.0 {
        2.0 + (loss - 0.2) * 14.0
    } else {
        27.2 + (loss - 2.0) * 7.5
    };
    let rtt_penalty = ((rtt_ms.saturating_sub(25)) as f32 * 0.14).min(22.0);
    let jitter_penalty = (jitter_ms as f32 * 0.45).min(18.0);
    let score = (100.0 - loss_penalty - rtt_penalty - jitter_penalty)
        .clamp(12.0, 100.0)
        .round() as u8;
    let grade = match score {
        92..=100 => LinkScoreGrade::S,
        82..=91 => LinkScoreGrade::A,
        68..=81 => LinkScoreGrade::B,
        50..=67 => LinkScoreGrade::C,
        _ => LinkScoreGrade::D,
    };
    (score, grade)
}

/// 面向控制中心与会话 HUD 的「NN 企业级增强引擎 · 链路战绩卡」聚合快照。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkScorecard {
    pub score: u8,
    pub grade: LinkScoreGrade,
    /// 原始物理链路丢包率（`× 10`）。
    pub raw_loss_pct_x10: u16,
    /// 经 NN 置信界自适应 FEC 重建后的残余丢包率（`× 10`）。
    pub residual_loss_pct_x10: u16,
    /// 累计无感救回的数据分片/帧数。
    pub recovered_packets: u64,
    /// 已被 ECMP 并行择优自动避开的高丢包路径数。
    pub avoided_bad_paths: u8,
    /// 累计触发运营商限速对抗/换口次数。
    pub shaping_dodges: u32,
    /// 实测往返延迟与抖动（毫秒）。
    pub rtt_ms: u32,
    pub jitter_ms: u32,
    /// `[N11]` UDP 包长黑洞与 PMTU 状态。
    pub drop_window: DropWindowState,
    /// `[N12]` ECMP 最多 4 路并行源端口状态。
    pub ecmp_paths: Vec<EcmpPathStatus>,
}

/// 「一键深度链路体检」完整诊断报告（支持直接推荐并一键套用最优传输策略）。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeepLinkCheckupReport {
    /// 探测目标说明（如自建中继地址或本机多端口回环自检）。
    pub target_label: String,
    /// 体检时间戳文本（`HH:MM:SS`）。
    pub checked_at_label: String,
    /// 本次体检总耗时（毫秒）。
    pub elapsed_ms: u32,
    /// 是否针对真实远端服务器/中继完成了外网实测（`false` 时明确标注为本机多端口基准自检）。
    pub is_live_remote_probe: bool,
    /// 完整链路战绩卡。
    pub scorecard: LinkScorecard,
    /// 单端口基线丢包率（`× 10`）与 ECMP 多路择优后丢包率（`× 10`）。
    pub single_path_loss_pct_x10: u16,
    pub ecmp_best_loss_pct_x10: u16,
    /// 体检推荐的传输模式与预设。
    pub recommended_mode: LinkAlgorithmMode,
    pub recommended_preset: UuEnginePreset,
    /// 一句话人话结论。
    pub recommendation_summary: String,
    /// 关键亮点/发现条（供 UI 直接展示）。
    pub highlights: Vec<String>,
}
