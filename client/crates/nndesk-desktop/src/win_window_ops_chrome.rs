//! 主控制台托盘显隐与「本机被控中」防采集悬浮胶囊窗的原生窗口属性辅助（`win_window_ops` 子模块）。
//!
//! @author kongweiguang

#[cfg(windows)]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// 会话窗口与调用方同属 GPUI 主线程，必须同步还原后再激活，不能排队异步显示。
pub(crate) fn focus_session(window: &mut gpui_kit::Window) {
    #[cfg(windows)]
    if let Some(hwnd) = resolve_verified_gpui_hwnd(window) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, SW_RESTORE, ShowWindow};
        focus_in_order(
            unsafe { IsIconic(hwnd) != 0 },
            || unsafe {
                ShowWindow(hwnd, SW_RESTORE);
            },
            || window.activate_window(),
        );
        return;
    }
    window.activate_window();
}

/// 仅最小化时恢复，避免普通聚焦破坏已最大化的布局。
#[cfg(windows)]
fn focus_in_order(iconic: bool, restore: impl FnOnce(), activate: impl FnOnce()) {
    if iconic {
        restore();
    }
    activate();
}

#[cfg(all(test, windows))]
#[path = "../tests/suites/focus_session.rs"]
mod focus_tests;

/// 从 GPUI `Window` 提取并核验归属当前进程的 Win32 `HWND`（无效或跨进程句柄一律返回 `None`）。
#[cfg(windows)]
fn resolve_verified_gpui_hwnd(
    window: &gpui_kit::Window,
) -> Option<windows_sys::Win32::Foundation::HWND> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow};

    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return None;
    };
    let raw = win32.hwnd.get();
    if raw == 0 {
        return None;
    }
    let hwnd = raw as windows_sys::Win32::Foundation::HWND;

    // SAFETY: `IsWindow` 与 `GetWindowThreadProcessId` 均为无副作用只读校验，确认句柄存活且归属当前进程。
    unsafe {
        if IsWindow(hwnd) == 0 {
            return None;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid != std::process::id() {
            return None;
        }
    }
    Some(hwnd)
}

/// 将主控制台窗口隐藏到系统托盘（Windows 下异步执行 `SW_HIDE` 从任务栏移除但保持进程与被控服务常驻）；
/// 非 Windows 或句柄不可用时返回 `false`，由调用方回退至常规最小化。
pub fn hide_console_window_to_tray(window: &gpui_kit::Window) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindowAsync};

        let Some(hwnd) = resolve_verified_gpui_hwnd(window) else {
            return false;
        };
        // SAFETY: `hwnd` 已核验存活且归属当前进程；使用 `ShowWindowAsync` 避免在 `WM_CLOSE` 回调栈内同步重入 `WndProc`。
        unsafe {
            let _ = ShowWindowAsync(hwnd, SW_HIDE);
        }
        true
    }
    #[cfg(target_os = "macos")]
    {
        crate::mac_window_ops::hide_console_window(window)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = window;
        false
    }
}

/// 将已隐藏至托盘或最小化的主控制台窗口恢复可见（保持隐藏前的最大化/常规尺寸状态），供托盘点击与单实例唤醒复用；
/// 返回 `true` 表示本次确实触发了异步恢复显示（调用方可据此补做一次延后前置激活，避免 `SW_SHOW` 尚未生效前调用 `SetForegroundWindow` 落空）。
pub fn restore_console_window_from_tray(window: &gpui_kit::Window) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOW, ShowWindowAsync,
        };

        let Some(hwnd) = resolve_verified_gpui_hwnd(window) else {
            return false;
        };
        // SAFETY: `hwnd` 已核验存活且归属当前进程；仅在最小化或隐藏态投递异步显示消息，避免将最大化窗口误还原为小窗。
        unsafe {
            if IsIconic(hwnd) != 0 {
                let _ = ShowWindowAsync(hwnd, SW_RESTORE);
                return true;
            }
            if IsWindowVisible(hwnd) == 0 {
                let _ = ShowWindowAsync(hwnd, SW_SHOW);
                return true;
            }
        }
        false
    }
    #[cfg(target_os = "macos")]
    {
        crate::mac_window_ops::restore_console_window(window)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = window;
        false
    }
}

/// Win32 扩展窗口样式位常量（跨平台定义以便零硬件单测验证防捕获胶囊窗的鼠标穿透与防抢焦语义）。
pub const HOST_BANNER_EX_TRANSPARENT: i32 = 0x0000_0020;
pub const HOST_BANNER_EX_TOOLWINDOW: i32 = 0x0000_0080;
pub const HOST_BANNER_EX_LAYERED: i32 = 0x0008_0000;
pub const HOST_BANNER_EX_NOACTIVATE: i32 = 0x0800_0000;

/// 纯函数：计算「本机被控中」防捕获悬浮胶囊窗的目标 Win32 扩展样式：
/// - 始终开启 `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`，绝不抢占宿主机前台窗口焦点；
/// - 当 `click_passthrough == true` 时同时开启 `WS_EX_LAYERED | WS_EX_TRANSPARENT`，
///   确保对主控端不可见（`WDA_EXCLUDEFROMCAPTURE`）的置顶胶囊绝不拦截远端鼠标点击，
///   彻底修复远端能看见却无法选中宿主机 `nnDesk` 主界面或顶部按钮的问题。
pub const fn compute_host_banner_ex_style(current_ex_style: i32, click_passthrough: bool) -> i32 {
    let base = current_ex_style | HOST_BANNER_EX_NOACTIVATE | HOST_BANNER_EX_TOOLWINDOW;
    if click_passthrough {
        base | HOST_BANNER_EX_LAYERED | HOST_BANNER_EX_TRANSPARENT
    } else {
        base & !HOST_BANNER_EX_TRANSPARENT
    }
}

/// 将桌面「本机被控中」悬浮胶囊窗配置为全局无激活置顶、鼠标事件穿透并启用防录屏采集隔离
/// （Windows: `HWND_TOPMOST` + `WDA_EXCLUDEFROMCAPTURE` + `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT`；
/// macOS: `NSFloatingWindowLevel` + `NSWindowSharingNone`），
/// 确保被控端屏幕采集既不会录制回传本地提示条，也不会因隐形置顶窗拦截远控端鼠标点击。
pub fn configure_host_controlled_banner_window(window: &gpui_kit::Window) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongW, HWND_TOPMOST, LWA_ALPHA, SWP_FRAMECHANGED, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, SetLayeredWindowAttributes, SetWindowDisplayAffinity,
            SetWindowLongW, SetWindowPos, WDA_EXCLUDEFROMCAPTURE,
        };

        let Some(hwnd) = resolve_verified_gpui_hwnd(window) else {
            return;
        };

        // SAFETY: `hwnd` 已核验存活且归属当前进程；仅在扩展样式尚未到位时一次性写入
        // `WS_EX_LAYERED | WS_EX_TRANSPARENT`、`LWA_ALPHA`、`SWP_FRAMECHANGED` 与防录屏亲和性，
        // 避免周期同步反复触发 DWM 桌面重合成闪烁。
        unsafe {
            let current_ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
            let target_ex = compute_host_banner_ex_style(current_ex, true);
            if target_ex != current_ex {
                SetWindowLongW(hwnd, GWL_EXSTYLE, target_ex);
                let _ = SetLayeredWindowAttributes(hwnd, 0, 232, LWA_ALPHA);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
                if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) == 0 {
                    tracing::warn!("为被控悬浮胶囊窗设置 WDA_EXCLUDEFROMCAPTURE 防录屏标志失败");
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        crate::mac_window_ops::configure_controlled_banner(window);
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = window;
    }
}
