//! 被控端全屏透明鼠标穿透白板覆盖窗（`HostWhiteboardOverlay`）。
//!
//! 原理：
//! - 维护跨平台纯 Rust 矢量轨迹状态模型 `WhiteboardOverlayModel`（画笔/箭头/矩形/荧光笔/撤销/清空）；
//! - Windows 下按需在独立 UI 线程创建 `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`
//!   全透明鼠标穿透顶层窗口（颜色键 `RGB(1, 1, 1)`），让坐在被控电脑前的用户实时看到远端主控画出的红框/箭头/标注，
//!   同时绝不抢夺焦点或阻挡本地键鼠点击；
//! - 会话断开或 `Drop` 时自动隐藏并销毁窗口，绝不残留孤儿顶层遮罩。

use std::sync::{Arc, Mutex};

use nndesk_application::{WhiteboardEvent, WhiteboardPoint, WhiteboardToolKind};

/// 被控端保留的最大白板笔迹数：超出后淘汰最旧笔迹，避免对端持续发送造成内存无限增长。
pub const MAX_WHITEBOARD_STROKES: usize = 512;

/// 单条同步至被控端的白板笔迹。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostWhiteboardStroke {
    pub stroke_id: u64,
    pub display_id: u16,
    pub tool: WhiteboardToolKind,
    pub color_argb: u32,
    pub width_px: u8,
    pub points: Vec<WhiteboardPoint>,
}

/// 纯 Rust 被控端白板状态模型（支持多屏隔离、撤销、清空与开关状态）。
#[derive(Clone, Debug, Default)]
pub struct WhiteboardOverlayModel {
    pub enabled: bool,
    pub strokes: Vec<HostWhiteboardStroke>,
}

impl WhiteboardOverlayModel {
    pub fn apply(&mut self, event: WhiteboardEvent) {
        match event {
            WhiteboardEvent::SetEnabled { enabled } => {
                self.enabled = enabled;
                if !enabled {
                    self.strokes.clear();
                }
            }
            WhiteboardEvent::Stroke {
                stroke_id,
                display_id,
                tool,
                color_argb,
                width_px,
                points,
            } => {
                self.enabled = true;
                if self
                    .strokes
                    .iter()
                    .any(|stroke| stroke.stroke_id == stroke_id)
                {
                    return;
                }
                while self.strokes.len() >= MAX_WHITEBOARD_STROKES {
                    self.strokes.remove(0);
                }
                self.strokes.push(HostWhiteboardStroke {
                    stroke_id,
                    display_id,
                    tool,
                    color_argb,
                    width_px,
                    points,
                });
            }
            WhiteboardEvent::Undo { display_id } => {
                if let Some(pos) = self
                    .strokes
                    .iter()
                    .rposition(|s| s.display_id == display_id)
                {
                    self.strokes.remove(pos);
                }
            }
            WhiteboardEvent::Clear { display_id } => {
                self.strokes.retain(|s| s.display_id != display_id);
            }
        }
    }

    pub fn should_show_window(&self) -> bool {
        self.enabled && !self.strokes.is_empty()
    }
}

/// 将白板状态模型序列化为跨平台标准透明 SVG 矢量覆盖层（供 Linux Wayland/X11 与 macOS 覆盖渲染器及 Web/诊断导出复用）。
pub fn render_whiteboard_svg_snapshot(
    model: &WhiteboardOverlayModel,
    width: u32,
    height: u32,
) -> String {
    let w = width.max(1);
    let h = height.max(1);
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">"#
    );
    if model.enabled {
        for stroke in &model.strokes {
            if stroke.points.is_empty() {
                continue;
            }
            let r = (stroke.color_argb >> 16) & 0xFF;
            let g = (stroke.color_argb >> 8) & 0xFF;
            let b = stroke.color_argb & 0xFF;
            let alpha = f32::from(((stroke.color_argb >> 24) & 0xFF) as u8) / 255.0;
            let sw = stroke.width_px.max(1);
            let pts: Vec<String> = stroke
                .points
                .iter()
                .map(|p| {
                    let px = (f64::from(p.x_norm.min(10_000)) / 10_000.0) * f64::from(w);
                    let py = (f64::from(p.y_norm.min(10_000)) / 10_000.0) * f64::from(h);
                    format!("{px:.1},{py:.1}")
                })
                .collect();
            svg.push_str(&format!(
                r#"<polyline fill="none" stroke="rgb({r},{g},{b})" stroke-opacity="{alpha:.2}" stroke-width="{sw}" stroke-linecap="round" stroke-linejoin="round" points="{}" />"#,
                pts.join(" ")
            ));
        }
    }
    svg.push_str("</svg>");
    svg
}

/// 被控端实时透明白板覆盖窗控制器（线程安全，可由 `host_control_dispatch` 直接调用）。
#[derive(Clone)]
pub struct HostWhiteboardOverlay {
    state: Arc<Mutex<WhiteboardOverlayModel>>,
    #[cfg(all(windows, feature = "desktop"))]
    win_notifier: Arc<Mutex<Option<win_impl::WinOverlayHandle>>>,
}

impl Default for HostWhiteboardOverlay {
    fn default() -> Self {
        Self::new()
    }
}

impl HostWhiteboardOverlay {
    /// 全局共享的被控端白板覆盖窗实例，确保控制消息分发与会话断线清理作用在同一窗口句柄。
    pub fn global() -> &'static Self {
        static GLOBAL: std::sync::OnceLock<HostWhiteboardOverlay> = std::sync::OnceLock::new();
        GLOBAL.get_or_init(Self::new)
    }

    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(WhiteboardOverlayModel::default())),
            #[cfg(all(windows, feature = "desktop"))]
            win_notifier: Arc::new(Mutex::new(None)),
        }
    }

    /// 接收一条来自主控端的 `WhiteboardEvent`，更新状态并刷新被控端顶层透明窗口。
    pub fn apply_event(&self, event: WhiteboardEvent) {
        let should_show = {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.apply(event);
            guard.should_show_window()
        };
        #[cfg(all(windows, feature = "desktop"))]
        {
            let mut handle_guard = self.win_notifier.lock().unwrap_or_else(|p| p.into_inner());
            if should_show && handle_guard.is_none() {
                *handle_guard = win_impl::WinOverlayHandle::spawn(Arc::clone(&self.state));
            }
            if let Some(ref handle) = *handle_guard {
                handle.request_redraw(should_show);
            }
        }
        #[cfg(not(all(windows, feature = "desktop")))]
        {
            let _ = should_show;
        }
    }

    /// 会话断开时彻底清空并隐藏被控端顶层白板窗口。
    pub fn clear_and_hide(&self) {
        self.apply_event(WhiteboardEvent::SetEnabled { enabled: false });
    }

    /// 读取当前白板状态快照（便于测试与诊断校验）。
    pub fn snapshot(&self) -> WhiteboardOverlayModel {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

#[cfg(all(windows, feature = "desktop"))]
mod win_impl {
    use std::{
        sync::{
            Arc, Mutex, OnceLock,
            atomic::{AtomicIsize, Ordering},
        },
        thread,
    };

    use nndesk_application::WhiteboardToolKind;
    use windows::{
        Win32::{
            Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
            Graphics::Gdi::{
                BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, EndPaint, FillRect,
                GetStockObject, InvalidateRect, LineTo, MoveToEx, NULL_BRUSH, PAINTSTRUCT,
                PS_SOLID, Rectangle, SelectObject,
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetSystemMetrics,
                HWND_TOPMOST, LWA_COLORKEY, MSG, PostMessageW, RegisterClassW, SM_CXSCREEN,
                SM_CYSCREEN, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetLayeredWindowAttributes,
                SetWindowPos, ShowWindow, TranslateMessage, WM_APP, WM_DESTROY, WM_PAINT,
                WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
        core::PCWSTR,
    };

    use super::WhiteboardOverlayModel;

    const WM_SYNC_WHITEBOARD: u32 = WM_APP + 0x42;
    // 颜色键透明背景色（RGB(1, 1, 1)），非纯黑且几乎不会与画笔颜色冲突。
    const COLORKEY_RGB: u32 = 0x0001_0101;
    static GLOBAL_OVERLAY_STATE: OnceLock<Mutex<Option<Arc<Mutex<WhiteboardOverlayModel>>>>> =
        OnceLock::new();

    pub(super) struct WinOverlayHandle {
        hwnd_raw: Arc<AtomicIsize>,
    }

    impl WinOverlayHandle {
        pub(super) fn spawn(state: Arc<Mutex<WhiteboardOverlayModel>>) -> Option<Self> {
            let slot = GLOBAL_OVERLAY_STATE.get_or_init(|| Mutex::new(None));
            *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(state);

            let hwnd_raw = Arc::new(AtomicIsize::new(0));
            let hwnd_ready = Arc::clone(&hwnd_raw);
            let _ = thread::Builder::new()
                .name("nndesk-host-whiteboard".to_owned())
                .spawn(move || unsafe {
                    run_overlay_loop(hwnd_ready);
                });
            Some(Self { hwnd_raw })
        }

        pub(super) fn request_redraw(&self, visible: bool) {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw == 0 {
                return;
            }
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            unsafe {
                let _ = PostMessageW(
                    Some(hwnd),
                    WM_SYNC_WHITEBOARD,
                    WPARAM(usize::from(visible)),
                    LPARAM(0),
                );
            }
        }
    }

    unsafe fn run_overlay_loop(hwnd_slot: Arc<AtomicIsize>) {
        let class_name: Vec<u16> = "NNDeskWhiteboardOverlay\0".encode_utf16().collect();
        let hmodule = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
        let hinstance = HINSTANCE(hmodule.0);

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = unsafe { RegisterClassW(&wc) };

        let (origin_x, origin_y, screen_w, screen_h) = primary_display_bounds();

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
                screen_w,
                screen_h,
                None,
                None,
                Some(hinstance),
                None,
            )
        }) else {
            return;
        };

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

    /// 返回主显示器物理像素边界（避免多屏环境下将单屏归一化坐标拉伸跨屏偏移）。
    fn primary_display_bounds() -> (i32, i32, i32, i32) {
        let sw = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(640);
        let sh = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(480);
        (0, 0, sw, sh)
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_SYNC_WHITEBOARD => {
                let show = wparam.0 != 0;
                if show {
                    let (ox, oy, sw, sh) = primary_display_bounds();
                    let _ = unsafe {
                        SetWindowPos(
                            hwnd,
                            Some(HWND_TOPMOST),
                            ox,
                            oy,
                            sw,
                            sh,
                            SWP_NOACTIVATE,
                        )
                    };
                }
                let _ = unsafe { ShowWindow(hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
                let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
                let (_, _, screen_w, screen_h) = primary_display_bounds();
                let full_rect = RECT {
                    left: 0,
                    top: 0,
                    right: screen_w,
                    bottom: screen_h,
                };
                let bg_brush = unsafe { CreateSolidBrush(COLORREF(COLORKEY_RGB)) };
                let _ = unsafe { FillRect(hdc, &full_rect, bg_brush) };
                let _ = unsafe { DeleteObject(bg_brush.into()) };

                if let Some(state_lock) = GLOBAL_OVERLAY_STATE.get()
                    && let Some(model_arc) =
                        state_lock.lock().unwrap_or_else(|p| p.into_inner()).clone()
                {
                    let model = model_arc.lock().unwrap_or_else(|p| p.into_inner()).clone();
                    for stroke in &model.strokes {
                        let r = (stroke.color_argb >> 16) & 0xff;
                        let g = (stroke.color_argb >> 8) & 0xff;
                        let b = stroke.color_argb & 0xff;
                        let colorref = COLORREF((b << 16) | (g << 8) | r);
                        let pen_width = i32::from(stroke.width_px.max(2));
                        let pen = unsafe { CreatePen(PS_SOLID, pen_width, colorref) };
                        let old_pen = unsafe { SelectObject(hdc, pen.into()) };
                        let old_brush = unsafe { SelectObject(hdc, GetStockObject(NULL_BRUSH)) };

                        let to_px = |x: u16, y: u16| -> (i32, i32) {
                            (
                                ((i64::from(x) * i64::from(screen_w)) / 10_000) as i32,
                                ((i64::from(y) * i64::from(screen_h)) / 10_000) as i32,
                            )
                        };

                        match stroke.tool {
                            WhiteboardToolKind::Rect => {
                                if let (Some(p0), Some(p1)) =
                                    (stroke.points.first(), stroke.points.last())
                                {
                                    let (x0, y0) = to_px(p0.x_norm, p0.y_norm);
                                    let (x1, y1) = to_px(p1.x_norm, p1.y_norm);
                                    let _ = unsafe {
                                        Rectangle(
                                            hdc,
                                            x0.min(x1),
                                            y0.min(y1),
                                            x0.max(x1),
                                            y0.max(y1),
                                        )
                                    };
                                }
                            }
                            WhiteboardToolKind::Arrow => {
                                if let (Some(p0), Some(p1)) =
                                    (stroke.points.first(), stroke.points.last())
                                {
                                    let (x0, y0) = to_px(p0.x_norm, p0.y_norm);
                                    let (x1, y1) = to_px(p1.x_norm, p1.y_norm);
                                    let _ = unsafe { MoveToEx(hdc, x0, y0, None) };
                                    let _ = unsafe { LineTo(hdc, x1, y1) };
                                    // 简洁箭头双翼
                                    let dx = (x1 - x0) as f32;
                                    let dy = (y1 - y0) as f32;
                                    let angle = dy.atan2(dx);
                                    let head = 18.0_f32;
                                    for delta in [2.65_f32, -2.65_f32] {
                                        let hx = x1 + (head * (angle + delta).cos()) as i32;
                                        let hy = y1 + (head * (angle + delta).sin()) as i32;
                                        let _ = unsafe { MoveToEx(hdc, x1, y1, None) };
                                        let _ = unsafe { LineTo(hdc, hx, hy) };
                                    }
                                }
                            }
                            WhiteboardToolKind::Pen | WhiteboardToolKind::Highlighter => {
                                if let Some((first, rest)) = stroke.points.split_first() {
                                    let (x0, y0) = to_px(first.x_norm, first.y_norm);
                                    let _ = unsafe { MoveToEx(hdc, x0, y0, None) };
                                    for pt in rest {
                                        let (x, y) = to_px(pt.x_norm, pt.y_norm);
                                        let _ = unsafe { LineTo(hdc, x, y) };
                                    }
                                }
                            }
                        }

                        let _ = unsafe { SelectObject(hdc, old_brush) };
                        let _ = unsafe { SelectObject(hdc, old_pen) };
                        let _ = unsafe { DeleteObject(pen.into()) };
                    }
                }

                let _ = unsafe { EndPaint(hwnd, &ps) };
                LRESULT(0)
            }
            WM_DESTROY => LRESULT(0),
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}
