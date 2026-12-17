//! 跨平台硬件原始相对鼠标输入与光标锁定引擎（`PointerLockHandle`）：
//! - **Windows**：在会话窗口主线程挂载 `SetWindowSubclass` 拦截 `WM_INPUT`，锁鼠态调用 `RegisterRawInputDevices`
//!   读取真实硬件原始鼠标增量 `(RAWMOUSE.lLastX, lLastY)`，同时将隐藏系统光标持续回中（`SetCursorPos`）并辅以精确客户区
//!   `ClipCursor`，彻底根除过去仅靠窗口坐标相减导致光标抵住边缘 `dx=0, dy=0` 无法 360° 旋转的顽疾；
//! - **macOS**：调用 CoreGraphics `CGAssociateMouseAndMouseCursorPosition(false)` 解耦光标与物理鼠标位移，
//!   并在锁鼠生命周期内以高刷采样线程读取 `CGGetLastMouseDelta` 真实硬件位移；
//! - **Linux X11**：按需动态加载 `libX11.so.6` 与 `libXi.so.6` 订阅 `XI_RawMotion` 硬件增量并持续回中指针；
//! - 停用、窗口失焦（`WM_ACTIVATE(WA_INACTIVE)` / `WM_KILLFOCUS`）或 `Drop` 时无条件释放约束，确保零泄漏。
//!
//! @author kongweiguang

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use crate::win_window_ops::SessionWindowTarget;

#[cfg(target_os = "linux")]
#[path = "x11_cursor_lock.rs"]
mod x11_raw;

#[cfg(target_os = "macos")]
#[path = "macos_cursor_lock.rs"]
mod macos_raw;

/// 硬件原始鼠标相对位移回调签名 `(dx, dy)`。
pub type RawMouseDeltaCallback = Arc<dyn Fn(i16, i16) + Send + Sync>;

/// 全局活跃指针锁计数，确保最后一个持有者退出时立即解除全局系统光标约束与 RawInput 订阅。
static ACTIVE_LOCK_COUNT: AtomicUsize = AtomicUsize::new(0);

/// 将任意 `i32` 原始硬件鼠标位移无损拆分为若干个 `i16` 步进投递给回调，防止超高 CPI 甩枪溢出截断。
pub fn emit_split_raw_delta(raw_dx: i32, raw_dy: i32, on_delta: &dyn Fn(i16, i16)) {
    let mut rem_x = raw_dx;
    let mut rem_y = raw_dy;
    while rem_x != 0 || rem_y != 0 {
        let step_x = rem_x.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        let step_y = rem_y.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        on_delta(step_x, step_y);
        rem_x -= i32::from(step_x);
        rem_y -= i32::from(step_y);
    }
}

/// 单个远控会话窗口持有的跨平台原始锁鼠句柄；支持重入开关并在 `Drop` 时自动解除全部系统约束。
pub struct PointerLockHandle {
    active: AtomicBool,
    hardware_raw_active: AtomicBool,
    win32_hwnd: AtomicIsize,
    x11_window: AtomicU64,
    on_delta: Option<RawMouseDeltaCallback>,
    worker_stop: Mutex<Option<Arc<AtomicBool>>>,
    raw_delta_seen: Arc<AtomicBool>,
    activated_at: Mutex<Option<Instant>>,
}

impl PointerLockHandle {
    /// 在 GPUI 主线程绑定精确会话窗口目标；Windows 下同步挂载安全的窗口子类化过程以接收 `WM_INPUT`。
    pub fn attach_window_on_gui_thread(&self, target: &SessionWindowTarget) {
        if let Some(hwnd) = target.win32_hwnd.filter(|h| *h != 0) {
            self.win32_hwnd.store(hwnd, Ordering::Release);
            #[cfg(windows)]
            if let Some(cb) = &self.on_delta {
                win32_raw::install_subclass_on_gui_thread(hwnd, Arc::clone(cb));
            }
        }
        if let Some(xid) = target.x11_window.filter(|w| *w != 0) {
            self.x11_window.store(xid, Ordering::Release);
        }
    }

    /// 返回当前是否已由底层 OS RawInput / CoreGraphics / XInput2 直接接管相对位移采集；
    /// 为 `true` 时上层桥接必须忽略普通窗口 `MouseMove` 坐标差分，避免 `SetCursorPos` 回中引发反向抵消或双倍位移。
    pub fn delivers_hardware_deltas(&self) -> bool {
        self.hardware_raw_active.load(Ordering::Acquire)
    }

    /// 启用或停用当前会话窗口的独立系统光标隐藏（仅作用于本会话 `HWND` 客户区，绝不污染同线程的主控主界面）。
    pub fn set_window_cursor_hidden(&self, hidden: bool) {
        #[cfg(windows)]
        {
            let hwnd = self.win32_hwnd.load(Ordering::Acquire);
            if hwnd != 0 {
                win32_raw::set_cursor_hidden_for_hwnd(hwnd, hidden);
            }
        }
        #[cfg(not(windows))]
        {
            let _ = hidden;
        }
    }

    /// 更新当前会话窗口关联的 Windows 原生硬件光标 `HCURSOR`（`None` 清空并销毁句柄恢复默认系统箭头）。
    pub fn set_native_cursor_shape(
        &self,
        update: Option<&nndesk_application::CursorShapeUpdate>,
    ) {
        #[cfg(windows)]
        {
            let hwnd = self.win32_hwnd.load(Ordering::Acquire);
            if hwnd != 0 {
                win32_raw::set_native_cursor_shape_for_hwnd(hwnd, update);
            }
        }
        #[cfg(not(windows))]
        {
            let _ = update;
        }
    }

    /// 切换当前会话窗口的原生硬件光标接管态（指针在远端画面内为 `active = true`，远端主动隐藏光标为 `remote_hidden = true`）。
    pub fn set_native_cursor_active(&self, active: bool, remote_hidden: bool) {
        #[cfg(windows)]
        {
            let hwnd = self.win32_hwnd.load(Ordering::Acquire);
            if hwnd != 0 {
                win32_raw::set_native_cursor_active_for_hwnd(hwnd, active, remote_hidden);
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (active, remote_hidden);
        }
    }

    /// 启用或停用当前会话窗口的硬件原始锁鼠与光标持续回中。
    pub fn set_active(&self, active: bool) {
        if active {
            if self.activate_platform_raw_lock() {
                self.raw_delta_seen.store(false, Ordering::Release);
                *self.activated_at.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
                self.hardware_raw_active.store(true, Ordering::Release);
                if !self.active.swap(true, Ordering::AcqRel) {
                    ACTIVE_LOCK_COUNT.fetch_add(1, Ordering::AcqRel);
                }
            } else {
                self.release_if_held();
            }
        } else {
            self.release_if_held();
        }
    }

    /// 激活当前平台的底层原始鼠标采集与光标锁定，成功返回 `true`。
    fn activate_platform_raw_lock(&self) -> bool {
        let Some(cb) = &self.on_delta else {
            return false;
        };

        #[cfg(windows)]
        {
            let hwnd = self.win32_hwnd.load(Ordering::Acquire);
            win32_raw::activate_for_hwnd(hwnd, Arc::clone(cb))
        }

        #[cfg(target_os = "macos")]
        {
            self.stop_worker_thread();
            macos_raw::activate(Arc::clone(cb), &self.worker_stop)
        }

        #[cfg(target_os = "linux")]
        {
            self.stop_worker_thread();
            let x11_win = self.x11_window.load(Ordering::Acquire);
            x11_raw::activate(x11_win, Arc::clone(cb), &self.worker_stop)
        }

        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        {
            let _ = cb;
            false
        }
    }

    /// 若当前句柄持有锁鼠状态，则立即停用后台采集、递减全局计数并在最后一个持有者退出时释放系统级光标锁。
    fn release_if_held(&self) {
        self.raw_delta_seen.store(false, Ordering::Release);
        *self.activated_at.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.hardware_raw_active.store(false, Ordering::Release);
        self.stop_worker_thread();

        #[cfg(windows)]
        {
            let hwnd = self.win32_hwnd.load(Ordering::Acquire);
            if hwnd != 0 {
                win32_raw::deactivate_for_hwnd(hwnd);
            }
        }

        if self.active.swap(false, Ordering::AcqRel) {
            let prev = ACTIVE_LOCK_COUNT.fetch_sub(1, Ordering::AcqRel);
            if prev <= 1 {
                release_global_platform_lock();
            }
        }
    }

    /// 判断窗口坐标差分是否应被硬件原始输入路径抑制：
    /// - 原始输入已实际交付过事件时抑制，避免双倍位移；
    /// - 激活后短暂宽限期内先抑制，避免首个 GPUI 事件早于 WM_INPUT 导致重复；
    /// - 长时间完全没有原始事件（触控板绝对模式、驱动/窗口挂钩失效等）则放行窗口差分兜底。
    pub fn should_drop_window_relative_deltas(&self, grace: Duration) -> bool {
        if !self.hardware_raw_active.load(Ordering::Acquire) {
            return false;
        }
        if self.raw_delta_seen.load(Ordering::Acquire) {
            return true;
        }
        self.activated_at
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some_and(|activated| activated.elapsed() < grace)
    }

    /// 通知非 Windows 平台的锁鼠采样线程立即退出。
    fn stop_worker_thread(&self) {
        if let Some(stop) = self
            .worker_stop
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            stop.store(true, Ordering::Release);
        }
    }
}

impl Drop for PointerLockHandle {
    /// 句柄销毁时无条件解除锁鼠约束并清理窗口槽位映射，防止窗口关闭或异常退出导致系统鼠标被困。
    fn drop(&mut self) {
        self.release_if_held();
        #[cfg(windows)]
        {
            let hwnd = self.win32_hwnd.load(Ordering::Acquire);
            if hwnd != 0 {
                win32_raw::unregister_slot(hwnd);
            }
        }
    }
}

/// 创建一个未绑定回调的占位锁鼠句柄（用于仅测试状态切换的轻量场景）。
pub fn new_pointer_lock_handle() -> PointerLockHandle {
    PointerLockHandle {
        active: AtomicBool::new(false),
        hardware_raw_active: AtomicBool::new(false),
        win32_hwnd: AtomicIsize::new(0),
        x11_window: AtomicU64::new(0),
        on_delta: None,
        worker_stop: Mutex::new(None),
        raw_delta_seen: Arc::new(AtomicBool::new(false)),
        activated_at: Mutex::new(None),
    }
}

/// 创建绑定原始硬件位移回调的锁鼠句柄，供会话桥接将 `(dx, dy)` 零损直推 Plane 1 Datagram 发送队列。
pub fn new_pointer_lock_handle_with_callback(on_delta: RawMouseDeltaCallback) -> PointerLockHandle {
    let raw_delta_seen = Arc::new(AtomicBool::new(false));
    let seen_for_callback = Arc::clone(&raw_delta_seen);
    let wrapped: RawMouseDeltaCallback = Arc::new(move |dx, dy| {
        seen_for_callback.store(true, Ordering::Release);
        on_delta(dx, dy);
    });
    PointerLockHandle {
        active: AtomicBool::new(false),
        hardware_raw_active: AtomicBool::new(false),
        win32_hwnd: AtomicIsize::new(0),
        x11_window: AtomicU64::new(0),
        on_delta: Some(wrapped),
        worker_stop: Mutex::new(None),
        raw_delta_seen,
        activated_at: Mutex::new(None),
    }
}

/// 释放全局平台级鼠标约束（当 `ACTIVE_LOCK_COUNT` 归零时调用）。
fn release_global_platform_lock() {
    #[cfg(windows)]
    win32_raw::release_global_raw_and_clip();

    #[cfg(target_os = "macos")]
    macos_raw::release_association();
}

/// 主控制台等非会话窗口激活时的安全兜底：若前台并非处于锁鼠态的远程会话窗，则无条件解除残留 `ClipCursor` 并恢复系统光标计数。
pub fn release_stray_cursor_lock_and_restore_cursor() {
    #[cfg(windows)]
    win32_raw::release_stray_cursor_lock_and_restore_cursor();
}

/// 为主控制台等非会话窗口挂载轻量光标恢复守卫：窗口被点击或激活时自动解除残留锁鼠并恢复系统光标可见性。
pub fn install_console_cursor_guard(window: &gpui_kit::Window) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(handle) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            win32_raw::install_console_cursor_guard_on_gui_thread(win32.hwnd.get());
        }
    }
    #[cfg(not(windows))]
    {
        let _ = window;
    }
}

#[cfg(windows)]
mod win32_raw {
    use std::{
        collections::HashMap,
        sync::{
            Arc, Mutex, OnceLock,
            atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering},
        },
    };

    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            BI_BITFIELDS, BITMAPINFOHEADER, BITMAPV5HEADER, ClientToScreen, CreateBitmap,
            CreateDIBSection, DIB_RGB_COLORS, DeleteObject, GetDC, ReleaseDC, ScreenToClient,
        },
        UI::{
            Input::{
                GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE,
                RAWINPUTHEADER, RID_INPUT, RIDEV_REMOVE, RIM_TYPEMOUSE, RegisterRawInputDevices,
            },
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                ClipCursor, CreateIconIndirect, DestroyIcon, GA_ROOT, GetAncestor, GetClientRect,
                GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId, HCURSOR, HICON,
                HTCLIENT, ICONINFO, IDC_ARROW, IsWindow, LoadCursorW, SetCursor, SetCursorPos,
                ShowCursor, WA_INACTIVE, WM_ACTIVATE, WM_INPUT, WM_KILLFOCUS, WM_MOUSEACTIVATE,
                WM_NCDESTROY, WM_SETCURSOR, WindowFromPoint,
            },
        },
    };

    use super::{RawMouseDeltaCallback, emit_split_raw_delta};

    const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
    const HID_USAGE_GENERIC_MOUSE: u16 = 0x02;
    const CURSOR_LOCK_SUBCLASS_ID: usize = 0x4E4E_444B;
    const CONSOLE_CURSOR_GUARD_SUBCLASS_ID: usize = 0x4E4E_444C;
    const SAFE_CLIP_INSET_PX: i32 = 8;
    const MAX_NATIVE_CURSOR_DIM: u16 = 256;

    pub(super) struct Win32RawSlot {
        pub(super) active: AtomicBool,
        pub(super) hide_cursor: AtomicBool,
        pub(super) use_native_cursor: AtomicBool,
        pub(super) native_cursor_hidden: AtomicBool,
        pub(super) native_hcursor: AtomicIsize,
        pub(super) native_cursor_shape_id: AtomicU64,
        pub(super) native_cursor_hotspot_packed: AtomicU64,
        pub(super) on_delta: RawMouseDeltaCallback,
    }

    impl Win32RawSlot {
        pub(super) fn new(on_delta: RawMouseDeltaCallback) -> Self {
            Self {
                active: AtomicBool::new(false),
                hide_cursor: AtomicBool::new(false),
                use_native_cursor: AtomicBool::new(false),
                native_cursor_hidden: AtomicBool::new(false),
                native_hcursor: AtomicIsize::new(0),
                native_cursor_shape_id: AtomicU64::new(0),
                native_cursor_hotspot_packed: AtomicU64::new(0),
                on_delta,
            }
        }

        pub(super) fn replace_native_hcursor(&self, next: isize) {
            let prev = self.native_hcursor.swap(next, Ordering::AcqRel);
            if prev != 0 && prev != next {
                // SAFETY: `prev` 由 `CreateIconIndirect` 创建且由本槽位独占所有权。
                unsafe {
                    let _ = DestroyIcon(prev as HICON);
                }
            }
        }
    }

    impl Drop for Win32RawSlot {
        fn drop(&mut self) {
            self.replace_native_hcursor(0);
        }
    }

    static SLOTS: OnceLock<Mutex<HashMap<isize, Arc<Win32RawSlot>>>> = OnceLock::new();

    pub(super) fn slots() -> &'static Mutex<HashMap<isize, Arc<Win32RawSlot>>> {
        SLOTS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// 将协议层 RGBA32 远端光标载荷直接转换为 Windows 原生硬件 `HCURSOR`（32 位带 Alpha ARGB `CreateIconIndirect`）。
    pub(super) fn create_native_hcursor_from_rgba(
        width: u16,
        height: u16,
        hotspot_x: u16,
        hotspot_y: u16,
        rgba_pixels: &[u8],
    ) -> isize {
        if width == 0
            || height == 0
            || width > MAX_NATIVE_CURSOR_DIM
            || height > MAX_NATIVE_CURSOR_DIM
        {
            return 0;
        }
        let expected_len = usize::from(width) * usize::from(height) * 4;
        if rgba_pixels.len() != expected_len {
            return 0;
        }
        // SAFETY: 标准 GDI `CreateDIBSection` + `CreateBitmap` + `CreateIconIndirect` 生命周期配对释放，绝不泄漏 GDI 对象。
        unsafe {
            let mut bi: BITMAPV5HEADER = std::mem::zeroed();
            bi.bV5Size = std::mem::size_of::<BITMAPV5HEADER>() as u32;
            bi.bV5Width = i32::from(width);
            bi.bV5Height = -i32::from(height);
            bi.bV5Planes = 1;
            bi.bV5BitCount = 32;
            bi.bV5Compression = BI_BITFIELDS;
            bi.bV5RedMask = 0x00FF_0000;
            bi.bV5GreenMask = 0x0000_FF00;
            bi.bV5BlueMask = 0x0000_00FF;
            bi.bV5AlphaMask = 0xFF00_0000;

            let hdc = GetDC(std::ptr::null_mut());
            let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbm_color = CreateDIBSection(
                hdc,
                (&bi as *const BITMAPV5HEADER).cast::<windows_sys::Win32::Graphics::Gdi::BITMAPINFO>(),
                DIB_RGB_COLORS,
                &mut bits_ptr,
                std::ptr::null_mut(),
                0,
            );
            let _ = ReleaseDC(std::ptr::null_mut(), hdc);
            if hbm_color.is_null() || bits_ptr.is_null() {
                if !hbm_color.is_null() {
                    let _ = DeleteObject(hbm_color);
                }
                return 0;
            }

            let dst = std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), expected_len);
            for (src_px, dst_px) in rgba_pixels
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<4>().0.iter_mut())
            {
                dst_px[0] = src_px[2]; // B
                dst_px[1] = src_px[1]; // G
                dst_px[2] = src_px[0]; // R
                dst_px[3] = src_px[3]; // A
            }

            let hbm_mask = CreateBitmap(
                i32::from(width),
                i32::from(height),
                1,
                1,
                std::ptr::null(),
            );
            if hbm_mask.is_null() {
                let _ = DeleteObject(hbm_color);
                return 0;
            }

            let info = ICONINFO {
                fIcon: 0,
                xHotspot: u32::from(hotspot_x.min(width.saturating_sub(1))),
                yHotspot: u32::from(hotspot_y.min(height.saturating_sub(1))),
                hbmMask: hbm_mask,
                hbmColor: hbm_color,
            };
            let hcursor = CreateIconIndirect(&info);
            let _ = DeleteObject(hbm_mask);
            let _ = DeleteObject(hbm_color);
            let _ = std::mem::size_of::<BITMAPINFOHEADER>();
            hcursor as isize
        }
    }

    /// 无 `SendMessageW` 重入风险的即时光标刷新：仅当系统鼠标确实位于目标窗口客户区内时直接调用 `SetCursor`。
    fn apply_slot_cursor_now(hwnd: HWND, slot: &Win32RawSlot) {
        // SAFETY: 仅调用只读 Win32 坐标查询与非重入 `SetCursor` / `LoadCursorW`，绝不向 GPUI WndProc 发送同步 `SendMessageW`。
        unsafe {
            if IsWindow(hwnd) == 0 {
                return;
            }
            let mut pt: POINT = std::mem::zeroed();
            if GetCursorPos(&mut pt) == 0 {
                return;
            }
            let under = WindowFromPoint(pt);
            if under.is_null() {
                return;
            }
            let root = GetAncestor(under, GA_ROOT);
            if root != hwnd && under != hwnd {
                return;
            }
            let mut client_pt = pt;
            let mut client_rc: RECT = std::mem::zeroed();
            if ScreenToClient(hwnd, &mut client_pt) == 0 || GetClientRect(hwnd, &mut client_rc) == 0
            {
                return;
            }
            let in_client = client_pt.x >= client_rc.left
                && client_pt.x < client_rc.right
                && client_pt.y >= client_rc.top
                && client_pt.y < client_rc.bottom;
            if !in_client {
                return;
            }
            if slot.active.load(Ordering::Acquire) || slot.hide_cursor.load(Ordering::Acquire) {
                let _ = SetCursor(std::ptr::null_mut());
                return;
            }
            if slot.use_native_cursor.load(Ordering::Acquire) {
                if slot.native_cursor_hidden.load(Ordering::Acquire) {
                    let _ = SetCursor(std::ptr::null_mut());
                    return;
                }
                let hcur = slot.native_hcursor.load(Ordering::Acquire);
                if hcur != 0 {
                    let _ = SetCursor(hcur as HCURSOR);
                    return;
                }
            }
            let arrow = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
            if !arrow.is_null() {
                let _ = SetCursor(arrow);
            }
        }
    }

    /// 在 GPUI STA 主线程为指定会话 `HWND` 安装幂等子类过程，拦截 `WM_INPUT` 与失焦保护。
    pub(super) fn install_subclass_on_gui_thread(hwnd_raw: isize, on_delta: RawMouseDeltaCallback) {
        let hwnd = hwnd_raw as HWND;
        // SAFETY: 仅在窗口所属本进程主线程安装子类化回调，生命周期由 `WM_NCDESTROY` 自动卸载闭合。
        unsafe {
            if IsWindow(hwnd) == 0 {
                return;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == 0 || pid != std::process::id() {
                return;
            }
            slots()
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(hwnd_raw, Arc::new(Win32RawSlot::new(on_delta)));
            let installed = SetWindowSubclass(
                hwnd,
                Some(raw_input_subclass_proc),
                CURSOR_LOCK_SUBCLASS_ID,
                0,
            );
            if installed == 0 {
                slots()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&hwnd_raw);
            }
        }
    }

    /// 为已绑定会话 `HWND` 启用 `RegisterRawInputDevices` 鼠标原始增量订阅、客户区中心回中与 `ClipCursor`。
    pub(super) fn activate_for_hwnd(hwnd_raw: isize, on_delta: RawMouseDeltaCallback) -> bool {
        if hwnd_raw == 0 {
            return false;
        }
        let hwnd = hwnd_raw as HWND;
        // SAFETY: 校验 `hwnd` 有效、属于本进程且当前处于前台激活态，防止后台窗口抢夺用户鼠标。
        unsafe {
            if IsWindow(hwnd) == 0 || GetForegroundWindow() != hwnd {
                return false;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == 0 || pid != std::process::id() {
                return false;
            }
        }

        let slot = {
            let mut guard = slots().lock().unwrap_or_else(|p| p.into_inner());
            Arc::clone(
                guard
                    .entry(hwnd_raw)
                    .or_insert_with(|| Arc::new(Win32RawSlot::new(on_delta))),
            )
        };
        // SAFETY: 确保 WM_INPUT 子类过程确实存在；若挂钩失败则回退 GPUI 窗口差分路径，绝不静默吞掉位移。
        let subclass_ready = unsafe {
            SetWindowSubclass(
                hwnd,
                Some(raw_input_subclass_proc),
                CURSOR_LOCK_SUBCLASS_ID,
                0,
            ) != 0
        };
        if !subclass_ready {
            return false;
        }

        let rid = RAWINPUTDEVICE {
            usUsagePage: HID_USAGE_PAGE_GENERIC,
            usUsage: HID_USAGE_GENERIC_MOUSE,
            dwFlags: 0,
            hwndTarget: hwnd,
        };
        // SAFETY: 向当前会话窗口注册标准 HID 鼠标原始输入（`dwFlags = 0` 仅在窗口聚焦时投递 `WM_INPUT`）。
        let registered = unsafe {
            RegisterRawInputDevices(&rid, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32) != 0
        };
        if !registered || !recenter_and_clip_hwnd(hwnd) {
            return false;
        }
        slot.active.store(true, Ordering::Release);
        true
    }

    /// 切换指定远程会话 `HWND` 客户区内的独立光标隐藏态（经由 `WM_SETCURSOR` 隔离，绝不影响同线程主控主界面）。
    pub(super) fn set_cursor_hidden_for_hwnd(hwnd_raw: isize, hidden: bool) {
        if let Some(slot) = slots()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&hwnd_raw)
            .cloned()
        {
            slot.hide_cursor.store(hidden, Ordering::Release);
            apply_slot_cursor_now(hwnd_raw as HWND, &slot);
        }
    }

    /// 为指定会话 `HWND` 构造或清空原生硬件 `HCURSOR`（按 `shape_id + hotspot` 去重，避免重复调用 GDI）。
    pub(super) fn set_native_cursor_shape_for_hwnd(
        hwnd_raw: isize,
        update: Option<&nndesk_application::CursorShapeUpdate>,
    ) {
        let Some(slot) = slots()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&hwnd_raw)
            .cloned()
        else {
            return;
        };
        let Some(shape) = update else {
            slot.native_cursor_hidden.store(false, Ordering::Release);
            slot.native_cursor_shape_id.store(0, Ordering::Release);
            slot.native_cursor_hotspot_packed
                .store(0, Ordering::Release);
            slot.replace_native_hcursor(0);
            apply_slot_cursor_now(hwnd_raw as HWND, &slot);
            return;
        };
        if !shape.visible || shape.width == 0 || shape.height == 0 {
            slot.native_cursor_hidden.store(true, Ordering::Release);
            slot.native_cursor_shape_id
                .store(shape.shape_id, Ordering::Release);
            slot.replace_native_hcursor(0);
            apply_slot_cursor_now(hwnd_raw as HWND, &slot);
            return;
        }
        let hotspot_packed =
            (u64::from(shape.width) << 48)
                | (u64::from(shape.height) << 32)
                | (u64::from(shape.hotspot_x) << 16)
                | u64::from(shape.hotspot_y);
        let unchanged = slot.native_cursor_shape_id.load(Ordering::Acquire) == shape.shape_id
            && slot.native_cursor_hotspot_packed.load(Ordering::Acquire) == hotspot_packed
            && slot.native_hcursor.load(Ordering::Acquire) != 0;
        slot.native_cursor_hidden.store(false, Ordering::Release);
        if !unchanged {
            let hcur = create_native_hcursor_from_rgba(
                shape.width,
                shape.height,
                shape.hotspot_x,
                shape.hotspot_y,
                &shape.rgba_pixels,
            );
            slot.native_cursor_shape_id
                .store(shape.shape_id, Ordering::Release);
            slot.native_cursor_hotspot_packed
                .store(hotspot_packed, Ordering::Release);
            slot.replace_native_hcursor(hcur);
        }
        apply_slot_cursor_now(hwnd_raw as HWND, &slot);
    }

    /// 切换指定会话 `HWND` 是否激活原生硬件光标覆盖（指针在有效远端画面内开启，移出黑边/顶栏/弹窗恢复系统箭头）。
    pub(super) fn set_native_cursor_active_for_hwnd(
        hwnd_raw: isize,
        active: bool,
        remote_hidden: bool,
    ) {
        if let Some(slot) = slots()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&hwnd_raw)
            .cloned()
        {
            slot.use_native_cursor.store(active, Ordering::Release);
            slot.native_cursor_hidden
                .store(remote_hidden, Ordering::Release);
            apply_slot_cursor_now(hwnd_raw as HWND, &slot);
        }
    }

    /// 为主控制台窗口挂载幂等光标恢复子类过程：激活或点击进入时无条件清理残留 `ClipCursor` 并恢复系统光标计数。
    pub(super) fn install_console_cursor_guard_on_gui_thread(hwnd_raw: isize) {
        let hwnd = hwnd_raw as HWND;
        // SAFETY: 仅在主控制台窗口所属本进程主线程安装轻量守卫，生命周期由 `WM_NCDESTROY` 自动卸载。
        unsafe {
            if IsWindow(hwnd) == 0 {
                return;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == 0 || pid != std::process::id() {
                return;
            }
            let _ = SetWindowSubclass(
                hwnd,
                Some(console_cursor_guard_subclass_proc),
                CONSOLE_CURSOR_GUARD_SUBCLASS_ID,
                0,
            );
        }
    }

    unsafe extern "system" fn console_cursor_guard_subclass_proc(
        hwnd: HWND,
        umsg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _uidsubclass: usize,
        _dwrefdata: usize,
    ) -> LRESULT {
        match umsg {
            WM_MOUSEACTIVATE => {
                release_stray_cursor_lock_and_restore_cursor();
            }
            WM_ACTIVATE => {
                let state = (wparam & 0xFFFF) as u32;
                if state != WA_INACTIVE {
                    release_stray_cursor_lock_and_restore_cursor();
                }
            }
            WM_NCDESTROY => unsafe {
                let _ = RemoveWindowSubclass(
                    hwnd,
                    Some(console_cursor_guard_subclass_proc),
                    CONSOLE_CURSOR_GUARD_SUBCLASS_ID,
                );
            },
            _ => {}
        }
        unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
    }

    /// 兜底释放非锁鼠前台时的残留 `ClipCursor` 并归零恢复线程级 `ShowCursor` 计数。
    pub(super) fn release_stray_cursor_lock_and_restore_cursor() {
        let fg_locked = unsafe {
            let fg = GetForegroundWindow() as isize;
            fg != 0
                && slots()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&fg)
                    .is_some_and(|s| s.active.load(Ordering::Acquire))
        };
        if !fg_locked {
            unsafe {
                let _ = ClipCursor(std::ptr::null());
            }
        }
        unsafe {
            for _ in 0..32 {
                if ShowCursor(1) >= 0 {
                    break;
                }
            }
        }
    }

    /// 停用指定会话窗口的锁鼠标记（可跨线程安全调用）。
    pub(super) fn deactivate_for_hwnd(hwnd_raw: isize) {
        if let Some(slot) = slots()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&hwnd_raw)
        {
            slot.active.store(false, Ordering::Release);
        }
    }

    /// 从全局映射表移除已销毁句柄槽位并立即销毁其持有的原生 `HCURSOR` 句柄。
    pub(super) fn unregister_slot(hwnd_raw: isize) {
        if let Some(slot) = slots()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&hwnd_raw)
        {
            slot.active.store(false, Ordering::Release);
            slot.hide_cursor.store(false, Ordering::Release);
            slot.use_native_cursor.store(false, Ordering::Release);
            slot.native_cursor_hidden.store(false, Ordering::Release);
            slot.replace_native_hcursor(0);
        }
    }

    /// 注销本进程鼠标 RawInput 订阅并调用 `ClipCursor(NULL)` 释放系统光标范围。
    pub(super) fn release_global_raw_and_clip() {
        let rid = RAWINPUTDEVICE {
            usUsagePage: HID_USAGE_PAGE_GENERIC,
            usUsage: HID_USAGE_GENERIC_MOUSE,
            dwFlags: RIDEV_REMOVE,
            hwndTarget: std::ptr::null_mut(),
        };
        // SAFETY: `RIDEV_REMOVE` 要求 `hwndTarget == NULL`，`ClipCursor(NULL)` 为标准解锁调用。
        unsafe {
            let _ = RegisterRawInputDevices(&rid, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32);
            let _ = ClipCursor(std::ptr::null());
        }
    }

    /// 计算精确客户区屏幕坐标，将系统光标回中并刷新 `ClipCursor` 边界，确保无限 360° 旋转绝不触边。
    fn recenter_and_clip_hwnd(hwnd: HWND) -> bool {
        // SAFETY: `hwnd` 已校验有效；通过 `GetClientRect` + `ClientToScreen` 精确转换客户区屏幕坐标。
        unsafe {
            let mut client: RECT = std::mem::zeroed();
            if GetClientRect(hwnd, &mut client) == 0 {
                return false;
            }
            let width = client.right - client.left;
            let height = client.bottom - client.top;
            if width <= SAFE_CLIP_INSET_PX * 2 || height <= SAFE_CLIP_INSET_PX * 2 {
                return false;
            }
            let mut top_left = POINT {
                x: client.left,
                y: client.top,
            };
            let mut bottom_right = POINT {
                x: client.right,
                y: client.bottom,
            };
            if ClientToScreen(hwnd, &mut top_left) == 0
                || ClientToScreen(hwnd, &mut bottom_right) == 0
            {
                return false;
            }
            let clip = RECT {
                left: top_left.x + SAFE_CLIP_INSET_PX,
                top: top_left.y + SAFE_CLIP_INSET_PX,
                right: bottom_right.x - SAFE_CLIP_INSET_PX,
                bottom: bottom_right.y - SAFE_CLIP_INSET_PX,
            };
            if clip.right <= clip.left || clip.bottom <= clip.top {
                return false;
            }
            let center_x = (clip.left + clip.right) / 2;
            let center_y = (clip.top + clip.bottom) / 2;
            let _ = ClipCursor(&clip);
            let _ = SetCursorPos(center_x, center_y);
            true
        }
    }

    /// 会话窗口子类化回调：读取 `WM_INPUT` 原始硬件鼠标位移并持续将隐藏光标拉回窗口中心。
    unsafe extern "system" fn raw_input_subclass_proc(
        hwnd: HWND,
        umsg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _uidsubclass: usize,
        _dwrefdata: usize,
    ) -> LRESULT {
        let hwnd_key = hwnd as isize;
        match umsg {
            WM_SETCURSOR => {
                let hit_test = (lparam & 0xFFFF) as u32;
                if hit_test == HTCLIENT {
                    let cursor_action = slots()
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .get(&hwnd_key)
                        .and_then(|s| {
                            if s.active.load(Ordering::Acquire)
                                || s.hide_cursor.load(Ordering::Acquire)
                            {
                                return Some(0isize);
                            }
                            if s.use_native_cursor.load(Ordering::Acquire) {
                                if s.native_cursor_hidden.load(Ordering::Acquire) {
                                    return Some(0isize);
                                }
                                let hcur = s.native_hcursor.load(Ordering::Acquire);
                                if hcur != 0 {
                                    return Some(hcur);
                                }
                            }
                            None
                        });
                    if let Some(hcur) = cursor_action {
                        unsafe {
                            let _ = SetCursor(hcur as HCURSOR);
                        }
                        return 1;
                    }
                }
            }
            WM_INPUT => {
                let maybe_slot = slots()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&hwnd_key)
                    .cloned();
                if let Some(slot) = maybe_slot
                    && slot.active.load(Ordering::Acquire)
                {
                    // 兜底复核前台窗口归属：防止 UAC / 切桌面 / 焦点竞态丢弃 WM_ACTIVATE 时误将本机光标继续锁死在窗口内。
                    if unsafe { GetForegroundWindow() } != hwnd {
                        unsafe {
                            let _ = ClipCursor(std::ptr::null());
                        }
                        return unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
                    }
                    let mut raw: RAWINPUT = unsafe { std::mem::zeroed() };
                    let mut size = std::mem::size_of::<RAWINPUT>() as u32;
                    let copied = unsafe {
                        GetRawInputData(
                            lparam as HRAWINPUT,
                            RID_INPUT,
                            (&mut raw as *mut RAWINPUT).cast(),
                            &mut size,
                            std::mem::size_of::<RAWINPUTHEADER>() as u32,
                        )
                    };
                    if copied != u32::MAX && raw.header.dwType == RIM_TYPEMOUSE {
                        let mouse = unsafe { raw.data.mouse };
                        if (mouse.usFlags & MOUSE_MOVE_ABSOLUTE) == 0
                            && (mouse.lLastX != 0 || mouse.lLastY != 0)
                        {
                            emit_split_raw_delta(mouse.lLastX, mouse.lLastY, &*slot.on_delta);
                            let _ = recenter_and_clip_hwnd(hwnd);
                        }
                    }
                }
            }
            WM_KILLFOCUS => {
                if let Some(slot) = slots()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&hwnd_key)
                {
                    slot.hide_cursor.store(false, Ordering::Release);
                    slot.use_native_cursor.store(false, Ordering::Release);
                }
                unsafe {
                    let _ = ClipCursor(std::ptr::null());
                }
            }
            WM_ACTIVATE => {
                let state = (wparam & 0xFFFF) as u32;
                if state == WA_INACTIVE {
                    if let Some(slot) = slots()
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .get(&hwnd_key)
                    {
                        slot.hide_cursor.store(false, Ordering::Release);
                        slot.use_native_cursor.store(false, Ordering::Release);
                    }
                    unsafe {
                        let _ = ClipCursor(std::ptr::null());
                    }
                } else {
                    let is_locked = slots()
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .get(&hwnd_key)
                        .is_some_and(|s| s.active.load(Ordering::Acquire));
                    if is_locked {
                        let _ = recenter_and_clip_hwnd(hwnd);
                    }
                }
            }
            WM_NCDESTROY => {
                unregister_slot(hwnd_key);
                unsafe {
                    let _ = ClipCursor(std::ptr::null());
                    let _ = RemoveWindowSubclass(
                        hwnd,
                        Some(raw_input_subclass_proc),
                        CURSOR_LOCK_SUBCLASS_ID,
                    );
                }
            }
            _ => {}
        }
        unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
    }
}

#[cfg(test)]
#[path = "../tests/suites/win_cursor_lock_isolation.rs"]
mod cursor_lock_tests;
