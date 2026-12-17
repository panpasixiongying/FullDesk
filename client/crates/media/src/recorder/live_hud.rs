//! 录屏期间系统级防录屏实况 HUD 与镜头取景框（Windows `WDA_EXCLUDEFROMCAPTURE`）。
//!
//! 设计要点：
//! - 通过 `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` 保证窗口对 DXGI/WGC 抓屏 100% 不可见，
//!   仅呈现给屏幕前的录制者，绝不污染录制出的 MP4 成片；
//! - 顶部居中状态胶囊实时展示：已录时长、当前究竟处于「全景 1.0×」还是「已放大 X.XX× · 跟鼠中（余 X.Xs）」
//!   或「Alt+Z 手动锁定」，彻底消除黑盒不确定感；
//! - 镜头放大期间同步在屏幕对应位置绘制虚线取景框，直观标出当前被特写裁切的真实画面范围。
//!
//! @author kongweiguang

use nndesk_domain::{AutoZoomTriggerMode, ClampedViewport, LiveCameraStatus};

/// 传给实况 HUD 窗口的一帧轻量状态快照。
#[derive(Clone, Debug)]
pub(crate) struct LiveViewfinderState {
    pub region_w: u32,
    pub region_h: u32,
    pub elapsed_ms: u64,
    pub paused: bool,
    pub status: LiveCameraStatus,
    pub viewport: ClampedViewport,
}

impl Default for LiveViewfinderState {
    fn default() -> Self {
        Self {
            region_w: 1920,
            region_h: 1080,
            elapsed_ms: 0,
            paused: false,
            status: LiveCameraStatus {
                is_zoomed: false,
                is_following: false,
                manual_locked: false,
                current_zoom: 1.0,
                remaining_hold_ms: 0,
                trigger_mode: AutoZoomTriggerMode::SmartAuto,
            },
            viewport: ClampedViewport {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
                zoom: 1.0,
            },
        }
    }
}

/// 实况防录屏取景器句柄（Drop 时自动销毁顶层覆盖窗口并退出消息线程）。
pub(crate) struct LiveViewfinderOverlay {
    #[cfg(windows)]
    inner: Option<win_hud::WinHudHandle>,
}

impl LiveViewfinderOverlay {
    pub(crate) fn spawn(
        enabled: bool,
        screen_origin_x: i32,
        screen_origin_y: i32,
        region_w: u32,
        region_h: u32,
    ) -> Self {
        #[cfg(windows)]
        {
            let inner = if enabled {
                win_hud::WinHudHandle::spawn(screen_origin_x, screen_origin_y, region_w, region_h)
            } else {
                None
            };
            Self { inner }
        }
        #[cfg(not(windows))]
        {
            let _ = (enabled, screen_origin_x, screen_origin_y, region_w, region_h);
            Self {}
        }
    }

    pub(crate) fn update(&self, next: LiveViewfinderState) {
        #[cfg(windows)]
        if let Some(ref handle) = self.inner {
            handle.update(next);
        }
        #[cfg(not(windows))]
        {
            let _ = next;
        }
    }
}

impl Drop for LiveViewfinderOverlay {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(handle) = self.inner.take() {
            handle.close();
        }
    }
}

#[cfg(windows)]
mod win_hud {
    use std::{
        sync::{
            Arc, Mutex, OnceLock,
            atomic::{AtomicIsize, Ordering},
        },
        thread::{self, JoinHandle},
    };

    use windows::{
        Win32::{
            Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
            Graphics::Gdi::{
                BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW,
                EndPaint, FillRect, GetStockObject, InvalidateRect, NULL_BRUSH, PAINTSTRUCT,
                PS_DASH, PS_SOLID, Rectangle, RoundRect, SelectObject, SetBkMode, SetTextColor,
                TRANSPARENT, DT_CENTER, DT_SINGLELINE, DT_VCENTER,
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
                LWA_COLORKEY, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
                SW_SHOWNOACTIVATE, SetLayeredWindowAttributes, SetWindowDisplayAffinity,
                ShowWindow, TranslateMessage, WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_CLOSE,
                WM_DESTROY, WM_PAINT, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
        core::PCWSTR,
    };

    use super::LiveViewfinderState;

    const WM_HUD_REFRESH: u32 = WM_APP + 0x51;
    const COLORKEY_RGB: u32 = 0x0001_0101;

    static HUD_STATE: OnceLock<Mutex<LiveViewfinderState>> = OnceLock::new();

    pub(super) struct WinHudHandle {
        hwnd_raw: Arc<AtomicIsize>,
        thread: Option<JoinHandle<()>>,
    }

    impl WinHudHandle {
        pub(super) fn spawn(origin_x: i32, origin_y: i32, width: u32, height: u32) -> Option<Self> {
            let slot = HUD_STATE.get_or_init(|| Mutex::new(LiveViewfinderState::default()));
            {
                let mut g = slot.lock().unwrap_or_else(|p| p.into_inner());
                *g = LiveViewfinderState {
                    region_w: width.max(64),
                    region_h: height.max(64),
                    ..LiveViewfinderState::default()
                };
            }
            let hwnd_raw = Arc::new(AtomicIsize::new(0));
            let hwnd_slot = Arc::clone(&hwnd_raw);
            let w = width.max(64) as i32;
            let h = height.max(64) as i32;
            let join = thread::Builder::new()
                .name("nndesk-recorder-hud".to_owned())
                .spawn(move || unsafe {
                    run_hud_loop(hwnd_slot, origin_x, origin_y, w, h);
                })
                .ok()?;
            Some(Self {
                hwnd_raw,
                thread: Some(join),
            })
        }

        pub(super) fn update(&self, next: LiveViewfinderState) {
            if let Some(slot) = HUD_STATE.get() {
                *slot.lock().unwrap_or_else(|p| p.into_inner()) = next;
            }
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                let hwnd = HWND(raw as *mut core::ffi::c_void);
                let _ = unsafe { PostMessageW(Some(hwnd), WM_HUD_REFRESH, WPARAM(0), LPARAM(0)) };
            }
        }

        pub(super) fn close(mut self) {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                let hwnd = HWND(raw as *mut core::ffi::c_void);
                let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    unsafe fn run_hud_loop(
        hwnd_slot: Arc<AtomicIsize>,
        origin_x: i32,
        origin_y: i32,
        width: i32,
        height: i32,
    ) {
        let class_name: Vec<u16> = "NNDeskRecorderViewfinderHud\0".encode_utf16().collect();
        let hmodule = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
        let hinstance = HINSTANCE(hmodule.0);

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = unsafe { RegisterClassW(&wc) };

        let Ok(hwnd) = (unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(class_name.as_ptr()),
                WS_POPUP,
                origin_x,
                origin_y,
                width,
                height,
                None,
                None,
                Some(hinstance),
                None,
            )
        }) else {
            return;
        };

        // 核心防污染保障：WDA_EXCLUDEFROMCAPTURE 确保 DXGI/WGC 录屏完全看不到本 HUD 与虚线取景框。
        if unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }.is_err() {
            // 若旧系统不支持 WDA_EXCLUDEFROMCAPTURE，绝不显示窗口以免污染录屏画面。
            let _ = unsafe { DestroyWindow(hwnd) };
            return;
        }
        let _ =
            unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(COLORKEY_RGB), 255, LWA_COLORKEY) };
        hwnd_slot.store(hwnd.0 as isize, Ordering::Release);
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };

        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
            let _ = unsafe { TranslateMessage(&msg) };
            unsafe { DispatchMessageW(&msg) };
        }
        hwnd_slot.store(0, Ordering::Release);
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_HUD_REFRESH => {
                let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = unsafe { BeginPaint(hwnd, &mut ps) };

                let state = HUD_STATE
                    .get()
                    .map(|s| s.lock().unwrap_or_else(|p| p.into_inner()).clone())
                    .unwrap_or_default();

                let rw = state.region_w.max(64) as i32;
                let rh = state.region_h.max(64) as i32;
                let full = RECT {
                    left: 0,
                    top: 0,
                    right: rw,
                    bottom: rh,
                };
                let key_brush = unsafe { CreateSolidBrush(COLORREF(COLORKEY_RGB)) };
                let _ = unsafe { FillRect(hdc, &full, key_brush) };
                let _ = unsafe { DeleteObject(key_brush.into()) };

                // 1) 当处于放大态（zoom > 1.03）时，绘制精确的虚线镜头取景框，让录制者直观看到放大裁切范围。
                if state.viewport.zoom > 1.03 {
                    let frame_color = if state.status.manual_locked {
                        COLORREF(0x001E_B4FF) // 琥珀金 (BGR)
                    } else {
                        COLORREF(0x00FF_B830) // 亮青蓝 (BGR)
                    };
                    let pen = unsafe { CreatePen(PS_DASH, 2, frame_color) };
                    let old_pen = unsafe { SelectObject(hdc, pen.into()) };
                    let old_brush = unsafe { SelectObject(hdc, GetStockObject(NULL_BRUSH)) };
                    let _ = unsafe { SetBkMode(hdc, TRANSPARENT) };
                    let vx0 = (state.viewport.x.round() as i32).clamp(1, rw - 4);
                    let vy0 = (state.viewport.y.round() as i32).clamp(1, rh - 4);
                    let vx1 = ((state.viewport.x + state.viewport.width).round() as i32)
                        .clamp(vx0 + 4, rw - 1);
                    let vy1 = ((state.viewport.y + state.viewport.height).round() as i32)
                        .clamp(vy0 + 4, rh - 1);
                    let _ = unsafe { Rectangle(hdc, vx0, vy0, vx1, vy1) };
                    let _ = unsafe { SelectObject(hdc, old_brush) };
                    let _ = unsafe { SelectObject(hdc, old_pen) };
                    let _ = unsafe { DeleteObject(pen.into()) };
                }

                // 2) 顶部居中实时状态胶囊（全景 vs 自动跟鼠放大 vs Alt+Z 手动锁定）
                let secs = state.elapsed_ms / 1000;
                let clock = format!("{:02}:{:02}", secs / 60, secs % 60);
                let label = if state.paused {
                    format!("❚❚ 录屏已暂停 {clock} ｜ 不录进成片")
                } else if state.status.manual_locked {
                    format!(
                        "● 录屏 {clock} ｜ Alt+Z 手动锁定 {:.2}× · 跟鼠中 ｜ 再按 Alt+Z 退回",
                        state.status.current_zoom
                    )
                } else if state.status.is_zoomed || state.status.is_following {
                    let rem_s = (state.status.remaining_hold_ms as f64) / 1000.0;
                    format!(
                        "● 录屏 {clock} ｜ 已放大 {:.2}× · 跟鼠中 (余 {rem_s:.1}s) ｜ Alt+Z 退回",
                        state.status.current_zoom
                    )
                } else {
                    format!(
                        "● 录屏 {clock} ｜ 全景 1.0×（{}）｜ Alt+Z 手动放大",
                        state.status.trigger_mode.label()
                    )
                };

                let (pill_bg, border_col, text_col) = if state.paused {
                    (
                        COLORREF(0x0033_3333),
                        COLORREF(0x0088_8888),
                        COLORREF(0x00EE_EEEE),
                    )
                } else if state.status.manual_locked {
                    (
                        COLORREF(0x0016_2C4A),
                        COLORREF(0x001E_B4FF),
                        COLORREF(0x00FF_FFFF),
                    )
                } else if state.status.is_zoomed || state.status.is_following {
                    (
                        COLORREF(0x0046_2A12),
                        COLORREF(0x00FF_B830),
                        COLORREF(0x00FF_FFFF),
                    )
                } else {
                    (
                        COLORREF(0x0026_1E18),
                        COLORREF(0x0078_6A5E),
                        COLORREF(0x00F2_F2F2),
                    )
                };

                let pill_w = 500.min(rw.saturating_sub(24)).max(240);
                let pill_h = 32;
                let px0 = (rw - pill_w) / 2;
                let py0 = 12;
                let mut pill_rect = RECT {
                    left: px0,
                    top: py0,
                    right: px0 + pill_w,
                    bottom: py0 + pill_h,
                };

                let bg_brush = unsafe { CreateSolidBrush(pill_bg) };
                let border_pen = unsafe { CreatePen(PS_SOLID, 2, border_col) };
                let old_brush = unsafe { SelectObject(hdc, bg_brush.into()) };
                let old_pen = unsafe { SelectObject(hdc, border_pen.into()) };
                let _ = unsafe {
                    RoundRect(
                        hdc,
                        pill_rect.left,
                        pill_rect.top,
                        pill_rect.right,
                        pill_rect.bottom,
                        16,
                        16,
                    )
                };
                let _ = unsafe { SelectObject(hdc, old_pen) };
                let _ = unsafe { SelectObject(hdc, old_brush) };
                let _ = unsafe { DeleteObject(border_pen.into()) };
                let _ = unsafe { DeleteObject(bg_brush.into()) };

                let font_name: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
                let font = unsafe {
                    CreateFontW(
                        -14,
                        0,
                        0,
                        0,
                        600,
                        0,
                        0,
                        0,
                        windows::Win32::Graphics::Gdi::FONT_CHARSET(1),
                        windows::Win32::Graphics::Gdi::FONT_OUTPUT_PRECISION(0),
                        windows::Win32::Graphics::Gdi::FONT_CLIP_PRECISION(0),
                        windows::Win32::Graphics::Gdi::FONT_QUALITY(5),
                        0,
                        PCWSTR(font_name.as_ptr()),
                    )
                };
                let old_font = unsafe { SelectObject(hdc, font.into()) };
                let _ = unsafe { SetBkMode(hdc, TRANSPARENT) };
                let _ = unsafe { SetTextColor(hdc, text_col) };
                let mut text_wide: Vec<u16> = label.encode_utf16().collect();
                let _ = unsafe {
                    DrawTextW(
                        hdc,
                        &mut text_wide,
                        &mut pill_rect,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    )
                };
                let _ = unsafe { SelectObject(hdc, old_font) };
                let _ = unsafe { DeleteObject(font.into()) };

                let _ = unsafe { EndPaint(hwnd, &ps) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}
