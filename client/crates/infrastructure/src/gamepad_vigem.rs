//! 游戏虚拟手柄驱动探测与 ViGEmBus Xbox 360 输入接收器（借鉴 Parsec / Sunshine 游戏场景）。
//!
//! - 不静态链接外部闭源 DLL，无驱动环境零崩溃，自动上报探测状态引导安装 ViGEmBus；
//! - 接收 Plane 1 18 字节 `DatagramPacket::GamepadState`，支持最多 4 路独立虚拟手柄槽位。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 本机 ViGEmBus 虚拟手柄驱动健康探测快照。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ViGemDriverStatus {
    pub installed: bool,
    pub driver_sys_present: bool,
    pub client_dll_present: bool,
    pub detail: String,
}

/// 单个虚拟 Xbox 360 手柄的最新输入报告。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VirtualGamepadReport {
    pub seq: u32,
    pub controller_index: u8,
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub thumb_lx: i16,
    pub thumb_ly: i16,
    pub thumb_rx: i16,
    pub thumb_ry: i16,
}

/// Linux `/dev/uinput` 虚拟 Xbox 360 手柄标准输入事件三元组（`type_`, `code`, `value`），
/// 与内核 `<linux/input-event-codes.h>` 常量严格对齐，支持跨平台纯函数验证。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UinputInputEvent {
    pub event_type: u16,
    pub code: u16,
    pub value: i32,
}

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;
const SYN_REPORT: u16 = 0x00;

/// 将 `VirtualGamepadReport` 确定性映射为 Linux `uinput` Xbox 360 事件序列（含 `SYN_REPORT` 帧尾）。
pub fn plan_linux_uinput_events(report: &VirtualGamepadReport) -> Vec<UinputInputEvent> {
    let mut events = Vec::with_capacity(24);
    let btn_map: &[(u16, u16)] = &[
        (0x1000, 304), // A -> BTN_SOUTH
        (0x2000, 305), // B -> BTN_EAST
        (0x4000, 307), // X -> BTN_NORTH
        (0x8000, 308), // Y -> BTN_WEST
        (0x0100, 310), // LB -> BTN_TL
        (0x0200, 311), // RB -> BTN_TR
        (0x0020, 314), // Back -> BTN_SELECT
        (0x0010, 315), // Start -> BTN_START
        (0x0040, 317), // LThumb -> BTN_THUMBL
        (0x0080, 318), // RThumb -> BTN_THUMBR
    ];
    for &(mask, code) in btn_map {
        events.push(UinputInputEvent {
            event_type: EV_KEY,
            code,
            value: i32::from((report.buttons & mask) != 0),
        });
    }
    let hat_x =
        i32::from((report.buttons & 0x0008) != 0) - i32::from((report.buttons & 0x0004) != 0);
    let hat_y =
        i32::from((report.buttons & 0x0002) != 0) - i32::from((report.buttons & 0x0001) != 0);
    events.push(UinputInputEvent {
        event_type: EV_ABS,
        code: 16,
        value: hat_x,
    }); // ABS_HAT0X
    events.push(UinputInputEvent {
        event_type: EV_ABS,
        code: 17,
        value: hat_y,
    }); // ABS_HAT0Y
    events.push(UinputInputEvent {
        event_type: EV_ABS,
        code: 0,
        value: i32::from(report.thumb_lx),
    }); // ABS_X
    events.push(UinputInputEvent {
        event_type: EV_ABS,
        code: 1,
        value: -i32::from(report.thumb_ly),
    }); // ABS_Y
    events.push(UinputInputEvent {
        event_type: EV_ABS,
        code: 3,
        value: i32::from(report.thumb_rx),
    }); // ABS_RX
    events.push(UinputInputEvent {
        event_type: EV_ABS,
        code: 4,
        value: -i32::from(report.thumb_ry),
    }); // ABS_RY
    events.push(UinputInputEvent {
        event_type: EV_ABS,
        code: 2,
        value: i32::from(report.left_trigger),
    }); // ABS_Z
    events.push(UinputInputEvent {
        event_type: EV_ABS,
        code: 5,
        value: i32::from(report.right_trigger),
    }); // ABS_RZ
    events.push(UinputInputEvent {
        event_type: EV_SYN,
        code: SYN_REPORT,
        value: 0,
    });
    events
}

/// 探测本机是否已安装虚拟手柄驱动（Windows ViGEmBus / Linux `/dev/uinput`）。
pub fn probe_vigem_driver_status() -> ViGemDriverStatus {
    #[cfg(windows)]
    {
        let sys_root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let sys_path = sys_root.join(r"System32\drivers\ViGEmBus.sys");
        let dll_path = sys_root.join(r"System32\ViGEmClient.dll");
        let driver_sys_present = sys_path.is_file();
        let client_dll_present = dll_path.is_file();
        let installed = driver_sys_present;
        let detail = if installed {
            "检测到 ViGEmBus 虚拟手柄驱动，已支持 Xbox 360 / DS4 游戏手柄透传".to_owned()
        } else {
            "未检测到 ViGEmBus 驱动（安装 ViGEmBus 后即可启用远程游戏虚拟手柄透传）".to_owned()
        };
        ViGemDriverStatus {
            installed,
            driver_sys_present,
            client_dll_present,
            detail,
        }
    }
    #[cfg(target_os = "linux")]
    {
        let uinput_path = PathBuf::from("/dev/uinput");
        let exists = uinput_path.exists();
        let writable = std::fs::OpenOptions::new()
            .write(true)
            .open(&uinput_path)
            .is_ok();
        ViGemDriverStatus {
            installed: exists && writable,
            driver_sys_present: exists,
            client_dll_present: writable,
            detail: if exists && writable {
                "检测到可用 Linux /dev/uinput 虚拟手柄后端".to_owned()
            } else if exists {
                "检测到 /dev/uinput 但当前用户缺少写权限（请加入 input 组或配置 udev 规则）"
                    .to_owned()
            } else {
                "未检测到 /dev/uinput（请加载内核模块 sudo modprobe uinput）".to_owned()
            },
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        ViGemDriverStatus {
            installed: false,
            driver_sys_present: false,
            client_dll_present: false,
            detail: "macOS 请使用虚拟 HID 手柄或本地直连手柄".to_owned(),
        }
    }
}

/// 4 槽位虚拟手柄防乱序状态接收器（过滤迟到旧 `seq`，记录实时输入快照供驱动注入）。
#[derive(Clone, Debug, Default)]
pub struct VirtualGamepadHub {
    slots: [Option<VirtualGamepadReport>; 4],
    total_applied: u64,
}

impl VirtualGamepadHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// 提交一帧手柄报文；若序号落后于槽位最新序号则静默丢弃（防 UDP 乱序回弹）。
    pub fn submit(&mut self, report: VirtualGamepadReport) -> bool {
        let idx = usize::from(report.controller_index);
        if idx >= self.slots.len() {
            return false;
        }
        if let Some(prev) = self.slots[idx]
            && report.seq <= prev.seq
            && prev.seq.wrapping_sub(report.seq) < 10_000
        {
            return false;
        }
        self.slots[idx] = Some(report);
        self.total_applied = self.total_applied.saturating_add(1);
        true
    }

    pub fn slot(&self, controller_index: u8) -> Option<VirtualGamepadReport> {
        self.slots
            .get(usize::from(controller_index))
            .copied()
            .flatten()
    }

    pub const fn total_applied(&self) -> u64 {
        self.total_applied
    }

    /// 断开会话时自动归零全部摇杆与按键，防止游戏中角色卡死奔跑。
    pub fn reset_all(&mut self) {
        self.slots = [None; 4];
    }
}

/// 采集本机已连接的 XInput 游戏手柄状态（最多 4 路；动态加载 `xinput1_4.dll` / `xinput9_1_0.dll`，无手柄零开销零崩溃）。
pub fn poll_local_xinput_gamepads() -> Vec<VirtualGamepadReport> {
    #[cfg(windows)]
    {
        win_gamepad::poll_xinput()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// 被控端动态 `ViGEmClient.dll` Xbox 360 虚拟手柄注入器：
/// - 运行期按需动态加载 `ViGEmClient.dll`，无驱动时静默降级绝不崩溃；
/// - 会话断开或 `Drop` 时自动发送归零报告并安全拔出全部虚拟手柄，杜绝游戏角色卡死奔跑。
pub struct ViGemInjector {
    #[cfg(windows)]
    inner: Option<win_gamepad::ViGemDynamicBackend>,
    injected_count: u64,
}

impl Default for ViGemInjector {
    fn default() -> Self {
        Self::new()
    }
}

impl ViGemInjector {
    /// 创建虚拟手柄注入器（懒加载 `ViGEmClient.dll`，不会在无驱动环境下阻塞或报错）。
    pub fn new() -> Self {
        Self {
            #[cfg(windows)]
            inner: None,
            injected_count: 0,
        }
    }

    /// 注入一帧已通过 `VirtualGamepadHub` 防乱序过滤的手柄输入；返回是否成功送入驱动。
    pub fn apply(&mut self, report: VirtualGamepadReport) -> bool {
        #[cfg(windows)]
        {
            if self.inner.is_none() {
                self.inner = win_gamepad::ViGemDynamicBackend::try_open();
            }
            if let Some(ref mut backend) = self.inner
                && backend.update_x360(report)
            {
                self.injected_count = self.injected_count.saturating_add(1);
                return true;
            }
            false
        }
        #[cfg(not(windows))]
        {
            let _ = report;
            false
        }
    }

    /// 累计成功送入 ViGEmBus 驱动的手柄报文数。
    pub const fn injected_count(&self) -> u64 {
        self.injected_count
    }

    /// 归零所有活跃虚拟手柄按键与摇杆并释放虚拟设备句柄。
    pub fn reset_all(&mut self) {
        #[cfg(windows)]
        {
            if let Some(mut backend) = self.inner.take() {
                backend.shutdown();
            }
        }
    }
}

impl Drop for ViGemInjector {
    fn drop(&mut self) {
        self.reset_all();
    }
}

#[cfg(windows)]
mod win_gamepad {
    use std::{ffi::c_void, ptr, sync::OnceLock};

    use super::VirtualGamepadReport;

    const LOAD_LIBRARY_SEARCH_APPLICATION_DIR: u32 = 0x0000_0200;
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(
            lp_lib_file_name: *const u16,
            h_file: *mut c_void,
            dw_flags: u32,
        ) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
        fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
    }

    fn load_dll_safe(name: &str, flags: u32) -> *mut c_void {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` 为 NUL 结尾 UTF-16 名称，显式限定安全搜索目录以阻断 CWD DLL 劫持。
        unsafe { LoadLibraryExW(wide.as_ptr(), ptr::null_mut(), flags) }
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct XInputGamepad {
        buttons: u16,
        left_trigger: u8,
        right_trigger: u8,
        thumb_lx: i16,
        thumb_ly: i16,
        thumb_rx: i16,
        thumb_ry: i16,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct XInputState {
        packet_number: u32,
        gamepad: XInputGamepad,
    }

    type XInputGetStateFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

    fn resolve_xinput_get_state() -> Option<XInputGetStateFn> {
        static FN_PTR: OnceLock<usize> = OnceLock::new();
        let addr = *FN_PTR.get_or_init(|| unsafe {
            for dll in ["xinput1_4.dll", "xinput9_1_0.dll"] {
                let hmod = load_dll_safe(dll, LOAD_LIBRARY_SEARCH_SYSTEM32);
                if !hmod.is_null() {
                    let sym = GetProcAddress(hmod, c"XInputGetState".as_ptr().cast());
                    if !sym.is_null() {
                        return sym as usize;
                    }
                    let _ = FreeLibrary(hmod);
                }
            }
            0
        });
        if addr == 0 {
            None
        } else {
            Some(unsafe { std::mem::transmute::<usize, XInputGetStateFn>(addr) })
        }
    }

    pub(super) fn poll_xinput() -> Vec<VirtualGamepadReport> {
        let Some(get_state) = resolve_xinput_get_state() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for idx in 0..4u32 {
            let mut st = XInputState::default();
            let err = unsafe { get_state(idx, &mut st) };
            if err == 0 {
                out.push(VirtualGamepadReport {
                    seq: st.packet_number,
                    controller_index: idx as u8,
                    buttons: st.gamepad.buttons,
                    left_trigger: st.gamepad.left_trigger,
                    right_trigger: st.gamepad.right_trigger,
                    thumb_lx: st.gamepad.thumb_lx,
                    thumb_ly: st.gamepad.thumb_ly,
                    thumb_rx: st.gamepad.thumb_rx,
                    thumb_ry: st.gamepad.thumb_ry,
                });
            }
        }
        out
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct XusbReport {
        buttons: u16,
        left_trigger: u8,
        right_trigger: u8,
        thumb_lx: i16,
        thumb_ly: i16,
        thumb_rx: i16,
        thumb_ry: i16,
    }

    type VigemAllocFn = unsafe extern "C" fn() -> *mut c_void;
    type VigemFreeFn = unsafe extern "C" fn(*mut c_void);
    type VigemConnectFn = unsafe extern "C" fn(*mut c_void) -> u32;
    type VigemDisconnectFn = unsafe extern "C" fn(*mut c_void);
    type VigemTargetX360AllocFn = unsafe extern "C" fn() -> *mut c_void;
    type VigemTargetFreeFn = unsafe extern "C" fn(*mut c_void);
    type VigemTargetAddFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32;
    type VigemTargetRemoveFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32;
    type VigemTargetX360UpdateFn =
        unsafe extern "C" fn(*mut c_void, *mut c_void, XusbReport) -> u32;

    const VIGEM_ERROR_NONE: u32 = 0x2000_0000;

    pub(super) struct ViGemDynamicBackend {
        hmod: *mut c_void,
        client: *mut c_void,
        targets: [*mut c_void; 4],
        vigem_free: VigemFreeFn,
        vigem_disconnect: VigemDisconnectFn,
        target_x360_alloc: VigemTargetX360AllocFn,
        target_free: VigemTargetFreeFn,
        target_add: VigemTargetAddFn,
        target_remove: VigemTargetRemoveFn,
        target_x360_update: VigemTargetX360UpdateFn,
    }

    // ViGEmClient 句柄仅由独占持有它的单会话接收任务串行访问。
    unsafe impl Send for ViGemDynamicBackend {}

    impl ViGemDynamicBackend {
        pub(super) fn try_open() -> Option<Self> {
            unsafe {
                let hmod = load_dll_safe(
                    "ViGEmClient.dll",
                    LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                );
                if hmod.is_null() {
                    return None;
                }
                let load_sym = |name: &[u8]| -> Option<*const c_void> {
                    let p = GetProcAddress(hmod, name.as_ptr());
                    if p.is_null() { None } else { Some(p) }
                };
                let (
                    Some(p_alloc),
                    Some(p_free),
                    Some(p_connect),
                    Some(p_disconnect),
                    Some(p_t_alloc),
                    Some(p_t_free),
                    Some(p_t_add),
                    Some(p_t_remove),
                    Some(p_t_update),
                ) = (
                    load_sym(b"vigem_alloc\0"),
                    load_sym(b"vigem_free\0"),
                    load_sym(b"vigem_connect\0"),
                    load_sym(b"vigem_disconnect\0"),
                    load_sym(b"vigem_target_x360_alloc\0"),
                    load_sym(b"vigem_target_free\0"),
                    load_sym(b"vigem_target_add\0"),
                    load_sym(b"vigem_target_remove\0"),
                    load_sym(b"vigem_target_x360_update\0"),
                )
                else {
                    let _ = FreeLibrary(hmod);
                    return None;
                };

                let vigem_alloc: VigemAllocFn = std::mem::transmute(p_alloc);
                let vigem_free: VigemFreeFn = std::mem::transmute(p_free);
                let vigem_connect: VigemConnectFn = std::mem::transmute(p_connect);
                let vigem_disconnect: VigemDisconnectFn = std::mem::transmute(p_disconnect);
                let target_x360_alloc: VigemTargetX360AllocFn = std::mem::transmute(p_t_alloc);
                let target_free: VigemTargetFreeFn = std::mem::transmute(p_t_free);
                let target_add: VigemTargetAddFn = std::mem::transmute(p_t_add);
                let target_remove: VigemTargetRemoveFn = std::mem::transmute(p_t_remove);
                let target_x360_update: VigemTargetX360UpdateFn = std::mem::transmute(p_t_update);

                let client = vigem_alloc();
                if client.is_null() {
                    let _ = FreeLibrary(hmod);
                    return None;
                }
                if vigem_connect(client) != VIGEM_ERROR_NONE {
                    vigem_free(client);
                    let _ = FreeLibrary(hmod);
                    return None;
                }
                Some(Self {
                    hmod,
                    client,
                    targets: [std::ptr::null_mut(); 4],
                    vigem_free,
                    vigem_disconnect,
                    target_x360_alloc,
                    target_free,
                    target_add,
                    target_remove,
                    target_x360_update,
                })
            }
        }

        pub(super) fn update_x360(&mut self, report: VirtualGamepadReport) -> bool {
            let idx = usize::from(report.controller_index);
            if idx >= self.targets.len() {
                return false;
            }
            unsafe {
                if self.targets[idx].is_null() {
                    let pad = (self.target_x360_alloc)();
                    if pad.is_null() {
                        return false;
                    }
                    if (self.target_add)(self.client, pad) != VIGEM_ERROR_NONE {
                        (self.target_free)(pad);
                        return false;
                    }
                    self.targets[idx] = pad;
                }
                let xusb = XusbReport {
                    buttons: report.buttons,
                    left_trigger: report.left_trigger,
                    right_trigger: report.right_trigger,
                    thumb_lx: report.thumb_lx,
                    thumb_ly: report.thumb_ly,
                    thumb_rx: report.thumb_rx,
                    thumb_ry: report.thumb_ry,
                };
                (self.target_x360_update)(self.client, self.targets[idx], xusb) == VIGEM_ERROR_NONE
            }
        }

        pub(super) fn shutdown(&mut self) {
            unsafe {
                let neutral = XusbReport::default();
                for slot in &mut self.targets {
                    if !slot.is_null() {
                        let _ = (self.target_x360_update)(self.client, *slot, neutral);
                        let _ = (self.target_remove)(self.client, *slot);
                        (self.target_free)(*slot);
                        *slot = std::ptr::null_mut();
                    }
                }
                if !self.client.is_null() {
                    (self.vigem_disconnect)(self.client);
                    (self.vigem_free)(self.client);
                    self.client = std::ptr::null_mut();
                }
                if !self.hmod.is_null() {
                    let _ = FreeLibrary(self.hmod);
                    self.hmod = std::ptr::null_mut();
                }
            }
        }
    }
}
