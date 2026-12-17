//! 进程内核句柄、GDI/USER 对象与工作集内存轻量遥测采样器（`dev_log_stream` 子模块）：
//! - 快路径 `sample_process_health()` 仅做只读 `GetProcessHandleCount` + `GetGuiResources` + `K32GetProcessMemoryInfo`，
//!   单次耗时 `<5µs` 且 **零额外句柄分配**，可直接嵌入 2s `[TELEMETRY]` 热路径；
//! - 异常诊断路径 `sample_process_health_with_breakdown(top_n)` 在检测到句柄偏高（`>= 2500`）或 60 秒增幅异常
//!   （`>= +300`）时，经本进程只读 `NtQueryInformationProcess(ProcessHandleInformation)` + `NtQueryObject(ObjectTypeInformation)`
//!   统计 Top-N 内核句柄对象类型分布（绝不调用 `DuplicateHandle` 或 `ObjectNameInformation`，杜绝额外句柄分配与同步管道阻塞）。

use std::{
    collections::VecDeque,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

/// 触发自动句柄告警与 Top-5 类型分解的绝对句柄数阈值。
pub const HANDLE_ALERT_ABS_THRESHOLD: u32 = 2_500;
/// 触发自动句柄告警与 Top-5 类型分解的 60 秒净增阈值。
pub const HANDLE_ALERT_DELTA_60S_THRESHOLD: i64 = 300;
/// 进程启动初始化预热期（45s）：此期间 Tokio/Iroh/GPUI/MediaFoundation 一次性初始化线程池与事件句柄，
/// 仅抑制纯增量告警（若绝对句柄数突破 `HANDLE_ALERT_ABS_THRESHOLD` 仍立即告警）。
pub const HANDLE_ALERT_STARTUP_WARMUP: Duration = Duration::from_secs(45);
/// 后台实时日志发送线程自带的周期性进程健康心跳间隔。
pub(crate) const PROCESS_HEALTH_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
/// 句柄异常时 Top-5 内核对象类型分解的最小冷却间隔，避免高频扫描。
pub(crate) const HANDLE_BREAKDOWN_COOLDOWN: Duration = Duration::from_secs(60);

const ROLLING_WINDOW: Duration = Duration::from_secs(60);
const MAX_ROLLING_SAMPLES: usize = 128;

/// 当前进程内核句柄、GDI/USER 资源与内存健康快照。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcessHealthSnapshot {
    pub handle_count: u32,
    pub gdi_objects: u32,
    pub user_objects: u32,
    pub working_set_mb: f32,
    pub handle_delta_60s: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_handle_types: Vec<(String, u32)>,
}

impl ProcessHealthSnapshot {
    /// 判断当前快照是否命中句柄偏高或 60 秒持续上涨告警阈值（不含启动预热过滤）。
    pub const fn is_handle_alert(&self) -> bool {
        self.handle_count >= HANDLE_ALERT_ABS_THRESHOLD
            || self.handle_delta_60s >= HANDLE_ALERT_DELTA_60S_THRESHOLD
    }

    /// 结合进程运行时间判定句柄告警：绝对句柄超限随时触发，纯增量告警在启动预热期后生效，避免冷启动线程池建池误报。
    pub fn is_handle_alert_at(&self, uptime: Duration) -> bool {
        self.handle_count >= HANDLE_ALERT_ABS_THRESHOLD
            || (uptime >= HANDLE_ALERT_STARTUP_WARMUP
                && self.handle_delta_60s >= HANDLE_ALERT_DELTA_60S_THRESHOLD)
    }

    /// 格式化为嵌入 `[TELEMETRY]` 摘要行的紧凑后缀（如 `hdl=1412(+0) gdi=56 usr=43 mem=71MB`）。
    pub fn compact_telemetry_tag(&self) -> String {
        let sign = if self.handle_delta_60s >= 0 { "+" } else { "" };
        format!(
            "hdl={}({sign}{}) gdi={} usr={} mem={:.0}MB",
            self.handle_count,
            self.handle_delta_60s,
            self.gdi_objects,
            self.user_objects,
            self.working_set_mb
        )
    }

    /// 格式化 Top-N 句柄类型分布字符串（如 `Event=18420,EtwRegistration=203,Desktop=142`）。
    pub fn format_top_types(&self) -> String {
        self.top_handle_types
            .iter()
            .map(|(name, count)| format!("{name}={count}"))
            .collect::<Vec<_>>()
            .join(",")
    }
}

static HANDLE_HISTORY: OnceLock<Mutex<VecDeque<(Instant, u32)>>> = OnceLock::new();
static HEALTH_SAMPLER_STARTED_AT: OnceLock<Instant> = OnceLock::new();

/// 返回健康采样器自进程首次采样起经过的时间，用于过滤冷启动一次性线程池/句柄建池抖动。
pub fn process_health_uptime() -> Duration {
    HEALTH_SAMPLER_STARTED_AT
        .get_or_init(Instant::now)
        .elapsed()
}

fn update_rolling_handle_delta(now: Instant, current: u32) -> i64 {
    let history = HANDLE_HISTORY.get_or_init(|| Mutex::new(VecDeque::with_capacity(64)));
    let mut ring = history.lock().unwrap_or_else(|p| p.into_inner());
    while ring
        .front()
        .is_some_and(|(ts, _)| now.saturating_duration_since(*ts) > ROLLING_WINDOW)
    {
        ring.pop_front();
    }
    let baseline = ring.front().map_or(current, |(_, count)| *count);
    if ring.len() >= MAX_ROLLING_SAMPLES {
        ring.pop_front();
    }
    if ring
        .back()
        .is_none_or(|(ts, _)| now.saturating_duration_since(*ts) >= Duration::from_secs(1))
    {
        ring.push_back((now, current));
    }
    i64::from(current) - i64::from(baseline)
}

/// 采样当前进程的轻量句柄、GDI/USER 对象与工作集内存指标（零额外句柄分配，适用于 2s 热路径）。
pub fn sample_process_health() -> ProcessHealthSnapshot {
    let (handle_count, gdi_objects, user_objects, working_set_mb) = sample_os_counters();
    let handle_delta_60s = update_rolling_handle_delta(Instant::now(), handle_count);
    ProcessHealthSnapshot {
        handle_count,
        gdi_objects,
        user_objects,
        working_set_mb,
        handle_delta_60s,
        top_handle_types: Vec::new(),
    }
}

/// 采样当前进程健康快照，并附带 Top-N 内核句柄对象类型分布（如 `Event`、`Desktop`、`File`、`Section`）。
pub fn sample_process_health_with_breakdown(top_n: usize) -> ProcessHealthSnapshot {
    let mut snap = sample_process_health();
    if top_n > 0 {
        snap.top_handle_types = collect_top_handle_types(top_n);
    }
    snap
}

#[cfg(windows)]
fn sample_os_counters() -> (u32, u32, u32, f32) {
    use core::ffi::c_void;

    const GR_GDIOBJECTS: u32 = 0;
    const GR_USEROBJECTS: u32 = 1;

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    type K32GetProcessMemoryInfoFn =
        unsafe extern "system" fn(*mut c_void, *mut ProcessMemoryCounters, u32) -> i32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessHandleCount(h_process: *mut c_void, pdw_handle_count: *mut u32) -> i32;
        fn GetModuleHandleA(lp_module_name: *const u8) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetGuiResources(h_process: *mut c_void, ui_flags: u32) -> u32;
    }

    static MEM_INFO_FN: OnceLock<usize> = OnceLock::new();
    let mem_fn_addr = *MEM_INFO_FN.get_or_init(|| unsafe {
        let k32 = GetModuleHandleA(c"kernel32.dll".as_ptr().cast());
        if k32.is_null() {
            return 0;
        }
        GetProcAddress(k32, c"K32GetProcessMemoryInfo".as_ptr().cast()) as usize
    });

    // SAFETY: `GetCurrentProcess()` 返回伪句柄无需关闭；三项查询均为只读进程统计。
    unsafe {
        let cur = GetCurrentProcess();
        let mut handles = 0u32;
        let _ = GetProcessHandleCount(cur, &mut handles);
        let gdi = GetGuiResources(cur, GR_GDIOBJECTS);
        let user = GetGuiResources(cur, GR_USEROBJECTS);
        let mut rss_mb = 0.0f32;
        if mem_fn_addr != 0 {
            let mem_fn: K32GetProcessMemoryInfoFn = std::mem::transmute(mem_fn_addr);
            let mut counters = ProcessMemoryCounters {
                cb: core::mem::size_of::<ProcessMemoryCounters>() as u32,
                ..Default::default()
            };
            if mem_fn(cur, &mut counters, counters.cb) != 0 {
                rss_mb = (counters.working_set_size as f64 / (1024.0 * 1024.0)) as f32;
            }
        }
        (handles, gdi, user, rss_mb)
    }
}

#[cfg(not(windows))]
fn sample_os_counters() -> (u32, u32, u32, f32) {
    #[cfg(target_os = "linux")]
    let handles = std::fs::read_dir("/proc/self/fd")
        .map(|it| it.count() as u32)
        .unwrap_or(0);
    #[cfg(not(target_os = "linux"))]
    let handles = 0u32;
    (handles, 0, 0, 0.0)
}

#[cfg(windows)]
fn collect_top_handle_types(top_n: usize) -> Vec<(String, u32)> {
    use core::ffi::c_void;
    use std::collections::HashMap;

    const PROCESS_HANDLE_INFORMATION: u32 = 51;
    const OBJECT_TYPE_INFORMATION: u32 = 2;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
    const MAX_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;
    const MAX_SCAN_HANDLES: usize = 65_536;

    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }

    #[repr(C)]
    struct ProcessHandleTableEntryInfo {
        handle_value: usize,
        handle_count: usize,
        pointer_count: usize,
        granted_access: u32,
        object_type_index: u32,
        handle_attributes: u32,
        reserved: u32,
    }

    #[repr(C)]
    struct ProcessHandleSnapshotHeader {
        number_of_handles: usize,
        reserved: usize,
    }

    type NtQueryInformationProcessFn =
        unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32, *mut u32) -> i32;
    type NtQueryObjectFn =
        unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32, *mut u32) -> i32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetModuleHandleA(lp_module_name: *const u8) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
    }

    static NTDLL_FNS: OnceLock<(usize, usize)> = OnceLock::new();
    let (qip_addr, qo_addr) = *NTDLL_FNS.get_or_init(|| unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
        if ntdll.is_null() {
            return (0, 0);
        }
        let qip = GetProcAddress(ntdll, c"NtQueryInformationProcess".as_ptr().cast()) as usize;
        let qo = GetProcAddress(ntdll, c"NtQueryObject".as_ptr().cast()) as usize;
        (qip, qo)
    });
    if qip_addr == 0 || qo_addr == 0 {
        return Vec::new();
    }

    // SAFETY: 仅查询当前进程自身句柄表的只读类型名（`ObjectTypeInformation = 2`），不复制句柄、不查对象名、零阻塞风险。
    unsafe {
        let qip: NtQueryInformationProcessFn = std::mem::transmute(qip_addr);
        let qo: NtQueryObjectFn = std::mem::transmute(qo_addr);
        let cur = GetCurrentProcess();

        let mut buf_u64 = vec![0u64; 32 * 1024]; // 256 KiB 初始缓冲
        let mut ret_len = 0u32;
        let mut status = qip(
            cur,
            PROCESS_HANDLE_INFORMATION,
            buf_u64.as_mut_ptr().cast(),
            (buf_u64.len() * 8) as u32,
            &mut ret_len,
        );
        let mut retries = 0u8;
        while status == STATUS_INFO_LENGTH_MISMATCH && retries < 4 {
            retries += 1;
            let needed = (ret_len as usize).saturating_add(65_536);
            if needed > MAX_SNAPSHOT_BYTES {
                return Vec::new();
            }
            buf_u64.resize(needed.div_ceil(8), 0);
            status = qip(
                cur,
                PROCESS_HANDLE_INFORMATION,
                buf_u64.as_mut_ptr().cast(),
                (buf_u64.len() * 8) as u32,
                &mut ret_len,
            );
        }
        if status != 0 {
            return Vec::new();
        }

        let total_bytes = buf_u64.len() * 8;
        let header_size = core::mem::size_of::<ProcessHandleSnapshotHeader>();
        let entry_size = core::mem::size_of::<ProcessHandleTableEntryInfo>();
        if total_bytes < header_size {
            return Vec::new();
        }
        let header = &*(buf_u64.as_ptr().cast::<ProcessHandleSnapshotHeader>());
        let max_entries = ((total_bytes - header_size) / entry_size).min(MAX_SCAN_HANDLES);
        let count = header.number_of_handles.min(max_entries);
        let entries_ptr = (buf_u64.as_ptr().cast::<u8>())
            .add(header_size)
            .cast::<ProcessHandleTableEntryInfo>();

        let mut type_name_cache: HashMap<u32, String> = HashMap::new();
        let mut type_counts: HashMap<String, u32> = HashMap::new();
        let mut obj_buf = [0u64; 128]; // 1 KiB 对齐缓冲

        for idx in 0..count {
            let entry = &*entries_ptr.add(idx);
            let name = if let Some(cached) = type_name_cache.get(&entry.object_type_index) {
                cached.clone()
            } else {
                let mut tr = 0u32;
                let st = qo(
                    entry.handle_value as *mut c_void,
                    OBJECT_TYPE_INFORMATION,
                    obj_buf.as_mut_ptr().cast(),
                    (obj_buf.len() * 8) as u32,
                    &mut tr,
                );
                if st == 0 {
                    let us = &*(obj_buf.as_ptr().cast::<UnicodeString>());
                    let units = usize::from(us.length / 2);
                    if units > 0 && units <= 256 && !us.buffer.is_null() {
                        let slice = core::slice::from_raw_parts(us.buffer, units);
                        let s = String::from_utf16_lossy(slice);
                        if !s.is_empty() {
                            type_name_cache.insert(entry.object_type_index, s.clone());
                            s
                        } else {
                            format!("Type#{}", entry.object_type_index)
                        }
                    } else {
                        format!("Type#{}", entry.object_type_index)
                    }
                } else {
                    format!("Type#{}", entry.object_type_index)
                }
            };
            *type_counts.entry(name).or_insert(0) += 1;
        }

        let mut sorted: Vec<(String, u32)> = type_counts.into_iter().collect();
        sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        sorted.truncate(top_n);
        sorted
    }
}

#[cfg(not(windows))]
fn collect_top_handle_types(_top_n: usize) -> Vec<(String, u32)> {
    Vec::new()
}
