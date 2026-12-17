//! Windows DXGI Desktop Duplication 原地无缝重建策略与外部抢占观测器。
//!
//! 设计原因与场景：
//! - 当宿主机后台存在第三方远控/虚拟屏服务（例如网易 UU 远程 `GameViewerServer.exe` 每 5.0 秒周期性
//!   触发 DWM/DXGI 桌面复制抢占）或录屏软件并发调用 `DuplicateOutput` 时，当前会话的
//!   `IDXGIOutputDuplication::AcquireNextFrame` 会周期性收到 `DXGI_ERROR_ACCESS_LOST (0x887A0026)`
//!   或 `DXGI_ERROR_INVALID_CALL (0x887A0001)`，但 `IDXGIFactory1::IsCurrent()`、输出几何与当前输入桌面均未变化；
//! - 若按真实锁屏/切屏处理，会反复销毁全部 D3D11 显存纹理缓存、注入合成鼠标唤醒脉冲、
//!   阻塞 `20ms`、清空静帧缓存并强制编码全量 IDR 关键帧，且每次刷出 5 条告警日志；
//! - 本模块提供纯函数安全准入判定与滑动窗口抢占观测器：仅在拓扑、输出几何与活动桌面完全未变时，
//!   允许采集器原地仅重建 `IDXGIOutputDuplication` 句柄（约 2ms）并立即继续抓取，
//!   同时将高频外部抢占聚合为节流摘要告警（每 5 分钟最多 1 条），兼顾零卡顿与可观测性。
//!
//! @author kongweiguang

use std::time::{Duration, Instant};

use crate::capture::win_desktop_wake::{
    HRESULT_DXGI_ERROR_ACCESS_LOST, HRESULT_DXGI_ERROR_INVALID_CALL,
};

/// 统计外部 DXGI 抢占频率的滑动观察窗口。
pub const DXGI_CONTENTION_WINDOW: Duration = Duration::from_secs(30);

/// 在单个观察窗口内至少命中多少次原地无缝重建才判定为持续性外部抢占并输出诊断告警。
pub const DXGI_CONTENTION_MIN_EVENTS: u32 = 3;

/// 外部 DXGI 抢占诊断摘要告警的最小输出冷却间隔，彻底避免刷屏。
pub const DXGI_CONTENTION_WARN_COOLDOWN: Duration = Duration::from_secs(300);

/// DXGI 输出拓扑几何快照，用于确认原地重建前后显示器附着状态、坐标边界与旋转角完全未变。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DxgiOutputSignature {
    pub attached_to_desktop: bool,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub rotation: i32,
}

/// 持续性外部 DXGI 抢占的节流诊断摘要。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DxgiContentionReport {
    pub total_rebuilds: u64,
    pub recent_rebuilds: u32,
    pub window_secs: u64,
    pub avg_rebuild_ms: f32,
    pub last_hresult: i32,
}

/// 纯函数：判定给定 `AcquireNextFrame` 错误码是否允许尝试「仅重建 duplication」的瞬时原地恢复。
///
/// 严格限制在 `DXGI_ERROR_ACCESS_LOST (0x887A0026)` 与 `DXGI_ERROR_INVALID_CALL (0x887A0001)`：
/// 锁屏/UAC 常见的 `E_ACCESSDENIED (0x80070005)`、会话断开 `0x887A0028` 与低功耗 `0x887A0022`
/// 必须直接走完整切桌面与显示器唤醒恢复路径。
pub const fn is_seamless_duplication_rebuild_hresult(hresult: i32) -> bool {
    matches!(
        hresult,
        HRESULT_DXGI_ERROR_ACCESS_LOST | HRESULT_DXGI_ERROR_INVALID_CALL
    )
}

/// 纯函数：综合错误码、DXGI 工厂有效性、输出几何签名与输入桌面名称，
/// 裁决当前是否可安全执行「保留 D3D11 设备与显存缓存、仅原地重建 `IDXGIOutputDuplication`」的无缝恢复。
pub fn can_attempt_seamless_duplication_rebuild(
    hresult: i32,
    factory_is_current: bool,
    previous_output: Option<DxgiOutputSignature>,
    current_output: Option<DxgiOutputSignature>,
    previous_desktop: Option<&str>,
    current_desktop: Option<&str>,
) -> bool {
    if !is_seamless_duplication_rebuild_hresult(hresult) || !factory_is_current {
        return false;
    }
    let (Some(prev_out), Some(curr_out)) = (previous_output, current_output) else {
        return false;
    };
    if !curr_out.attached_to_desktop || prev_out != curr_out {
        return false;
    }
    if let (Some(prev_desk), Some(curr_desk)) = (previous_desktop, current_desktop)
        && !prev_desk.eq_ignore_ascii_case(curr_desk)
    {
        return false;
    }
    true
}

/// 外部 DXGI 桌面复制抢占频次与耗时追踪器（带 30 秒滑动窗口与 5 分钟日志节流）。
#[derive(Clone, Debug, Default)]
pub struct DxgiContentionTracker {
    total_rebuilds: u64,
    window_start: Option<Instant>,
    window_rebuilds: u32,
    window_elapsed_us: u64,
    last_warn_at: Option<Instant>,
}

impl DxgiContentionTracker {
    /// 创建全新的抢占追踪器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 返回当前采集器累计完成的原地无缝重建次数。
    pub const fn total_rebuilds(&self) -> u64 {
        self.total_rebuilds
    }

    /// 在显式切屏时重置当前窗口计数，避免跨显示器误聚合。
    pub fn reset_window(&mut self) {
        self.window_start = None;
        self.window_rebuilds = 0;
        self.window_elapsed_us = 0;
    }

    /// 记录一次成功的原地无缝重建；若在观察窗口内命中持续高频抢占且超过告警冷却期，返回诊断摘要。
    pub fn record_seamless_rebuild(
        &mut self,
        now: Instant,
        rebuild_elapsed: Duration,
        hresult: i32,
    ) -> Option<DxgiContentionReport> {
        self.total_rebuilds = self.total_rebuilds.saturating_add(1);
        let reset_needed = self
            .window_start
            .is_none_or(|start| now.saturating_duration_since(start) >= DXGI_CONTENTION_WINDOW);
        if reset_needed {
            self.window_start = Some(now);
            self.window_rebuilds = 0;
            self.window_elapsed_us = 0;
        }
        self.window_rebuilds = self.window_rebuilds.saturating_add(1);
        self.window_elapsed_us = self
            .window_elapsed_us
            .saturating_add(rebuild_elapsed.as_micros().min(u128::from(u64::MAX)) as u64);

        if self.window_rebuilds < DXGI_CONTENTION_MIN_EVENTS {
            return None;
        }
        let cooldown_ok = self
            .last_warn_at
            .is_none_or(|last| now.saturating_duration_since(last) >= DXGI_CONTENTION_WARN_COOLDOWN);
        if !cooldown_ok {
            return None;
        }
        self.last_warn_at = Some(now);
        let avg_rebuild_ms =
            (self.window_elapsed_us as f64 / f64::from(self.window_rebuilds) / 1000.0) as f32;
        Some(DxgiContentionReport {
            total_rebuilds: self.total_rebuilds,
            recent_rebuilds: self.window_rebuilds,
            window_secs: DXGI_CONTENTION_WINDOW.as_secs(),
            avg_rebuild_ms,
            last_hresult: hresult,
        })
    }
}
