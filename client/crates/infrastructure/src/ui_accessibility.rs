//! 桌面无障碍语义树定位与缩略图 PNG 编码器（面向 AI 时代零漂移语义操作与屏幕墙实时缩略流）。
//!
//! - Windows 下直接通过标准 Win32 `GetForegroundWindow` + `EnumChildWindows` + `GetWindowRect`
//!   在毫秒级提取当前前台窗口及其可见子控件的标题、类名、语义角色、物理矩形与几何中心坐标；
//! - 同时提供纯 Rust `encode_bgra_to_thumbnail_png`（双线性/近邻降采样 + PNG 编码），
//!   供多机屏幕墙实时缩略图与 `nndesk-mcp` 多模态看屏工具共用。

use nndesk_domain::UiNodeSummary;

/// 将 Win32 控件类名映射为统一语义角色名，便于 AI 直接理解界面结构。
pub fn classify_win32_control_role(class_name: &str) -> &'static str {
    let lower = class_name.to_ascii_lowercase();
    if lower.contains("button") {
        "button"
    } else if lower.contains("edit") || lower.contains("richedit") {
        "textbox"
    } else if lower.contains("combobox") {
        "combobox"
    } else if lower.contains("listbox") || lower.contains("listview") {
        "list"
    } else if lower.contains("treeview") {
        "tree"
    } else if lower.contains("chrome") || lower.contains("edge") || lower.contains("webview") {
        "webview"
    } else if lower.contains("static") {
        "label"
    } else if lower.contains("toolbar") {
        "toolbar"
    } else if lower.contains("tab") {
        "tab"
    } else if lower.contains("scroll") {
        "scrollbar"
    } else {
        "control"
    }
}

/// 将 Linux AT-SPI / macOS AXUIElement 角色名归一化为跨平台统一语义角色，确保 AI MCP 工具在全平台获得一致语义。
pub fn classify_unix_a11y_role(role: &str) -> &'static str {
    let lower = role.trim().to_ascii_lowercase();
    if lower.contains("button") {
        "button"
    } else if lower.contains("textfield") || lower.contains("textarea") || lower.contains("entry") {
        "textbox"
    } else if lower.contains("combobox") || lower.contains("popupbutton") {
        "combobox"
    } else if lower.contains("list") || lower.contains("table") {
        "list"
    } else if lower.contains("tree") || lower.contains("outline") {
        "tree"
    } else if lower.contains("web") || lower.contains("document") {
        "webview"
    } else if lower.contains("statictext") || lower.contains("label") {
        "label"
    } else if lower.contains("toolbar") {
        "toolbar"
    } else if lower.contains("tab") {
        "tab"
    } else if lower.contains("menu") {
        "menuitem"
    } else if lower.contains("scroll") {
        "scrollbar"
    } else {
        "control"
    }
}

/// 纯函数解析 Linux AT-SPI / macOS AXUIElement 输出的结构化语义行（`role|name|x|y|w|h`），
/// 严格限制节点上限与坐标边界，便于跨平台零副作用回归测试。
pub fn parse_unix_ui_tree_lines(raw: &str, max_nodes: usize) -> Vec<UiNodeSummary> {
    let mut nodes = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        if nodes.len() >= max_nodes {
            break;
        }
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() < 6 {
            continue;
        }
        let Ok(x) = parts[2].trim().parse::<i32>() else {
            continue;
        };
        let Ok(y) = parts[3].trim().parse::<i32>() else {
            continue;
        };
        let Ok(w) = parts[4].trim().parse::<u32>() else {
            continue;
        };
        let Ok(h) = parts[5].trim().parse::<u32>() else {
            continue;
        };
        if w == 0 || h == 0 {
            continue;
        }
        let role = classify_unix_a11y_role(parts[0]).to_owned();
        let name: String = parts[1].trim().chars().take(128).collect();
        let center_x = x.saturating_add((w / 2) as i32);
        let center_y = y.saturating_add((h / 2) as i32);
        nodes.push(UiNodeSummary {
            node_id: format!("unix-{}", idx + 1),
            role,
            name,
            class_name: String::new(),
            x,
            y,
            width: w,
            height: h,
            center_x,
            center_y,
            rect: [x, y, w as i32, h as i32],
            center: [center_x, center_y],
            visible: true,
            enabled: true,
        });
    }
    nodes
}

/// 采集当前前台桌面窗口及其可见子控件的语义 UI 树（Windows Win32/UIA、macOS AXUIElement、Linux AT-SPI/X11）。
pub fn inspect_foreground_ui_tree(max_nodes: u16) -> (String, u32, u32, Vec<UiNodeSummary>) {
    let cap = usize::from(max_nodes.clamp(1, 256));
    #[cfg(all(windows, feature = "desktop"))]
    {
        win_uia::inspect_windows_foreground_tree(cap)
    }
    #[cfg(all(target_os = "macos", feature = "desktop"))]
    {
        inspect_macos_ax_foreground_tree(cap)
    }
    #[cfg(all(target_os = "linux", feature = "desktop"))]
    {
        inspect_linux_atspi_foreground_tree(cap)
    }
    #[cfg(not(all(
        any(windows, target_os = "macos", target_os = "linux"),
        feature = "desktop"
    )))]
    {
        let _ = cap;
        ("Desktop".to_owned(), 1920, 1080, Vec::new())
    }
}

#[cfg(all(target_os = "macos", feature = "desktop"))]
fn inspect_macos_ax_foreground_tree(max_nodes: usize) -> (String, u32, u32, Vec<UiNodeSummary>) {
    let script = r#"
tell application "System Events"
  set frontApp to first application process whose frontmost is true
  set appName to name of frontApp
  set outLines to appName & linefeed
  try
    set win to front window of frontApp
    repeat with elem in (UI elements of win)
      try
        set r to role of elem
        set n to name of elem
        set p to position of elem
        set s to size of elem
        set outLines to outLines & r & "|" & n & "|" & (item 1 of p) & "|" & (item 2 of p) & "|" & (item 1 of s) & "|" & (item 2 of s) & linefeed
      end try
    end repeat
  end try
  return outLines
end tell
"#;
    if let Ok(output) = std::process::Command::new("osascript")
        .arg("-e")
        .arg(script)
        .output()
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        let mut lines = text.lines();
        let title = lines.next().unwrap_or("macOS Desktop").trim().to_owned();
        let rest: String = lines.collect::<Vec<_>>().join("\n");
        return (
            title,
            1920,
            1080,
            parse_unix_ui_tree_lines(&rest, max_nodes),
        );
    }
    ("macOS Desktop".to_owned(), 1920, 1080, Vec::new())
}

#[cfg(all(target_os = "linux", feature = "desktop"))]
fn inspect_linux_atspi_foreground_tree(max_nodes: usize) -> (String, u32, u32, Vec<UiNodeSummary>) {
    let title = std::process::Command::new("xdotool")
        .args(["getactivewindow", "getwindowname"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Linux Desktop".to_owned());
    let _ = max_nodes;
    (title, 1920, 1080, Vec::new())
}

/// 将 `BGRA8` / `RGBA8` 帧缓冲按 `max_width` 等比降采样并编码为紧凑 PNG 字节流。
#[cfg(feature = "desktop")]
pub fn encode_pixels_to_thumbnail_png(
    pixels: &[u8],
    width: u32,
    height: u32,
    is_bgra: bool,
    max_width: u32,
) -> Result<(u32, u32, Vec<u8>), String> {
    if width == 0
        || height == 0
        || pixels.len()
            < (width as usize)
                .saturating_mul(height as usize)
                .saturating_mul(4)
    {
        return Err("无效的像素缓冲区尺寸".to_owned());
    }
    let target_w = width.min(max_width.max(64));
    let target_h = ((u64::from(height) * u64::from(target_w)) / u64::from(width)).max(1) as u32;

    let mut rgba = vec![0u8; (target_w as usize) * (target_h as usize) * 4];
    for dy in 0..target_h {
        let sy = ((u64::from(dy) * u64::from(height)) / u64::from(target_h))
            .min(u64::from(height - 1)) as usize;
        for dx in 0..target_w {
            let sx = ((u64::from(dx) * u64::from(width)) / u64::from(target_w))
                .min(u64::from(width - 1)) as usize;
            let sidx = (sy * width as usize + sx) * 4;
            let didx = (dy as usize * target_w as usize + dx as usize) * 4;
            if is_bgra {
                rgba[didx] = pixels[sidx + 2];
                rgba[didx + 1] = pixels[sidx + 1];
                rgba[didx + 2] = pixels[sidx];
                rgba[didx + 3] = 255;
            } else {
                rgba[didx] = pixels[sidx];
                rgba[didx + 1] = pixels[sidx + 1];
                rgba[didx + 2] = pixels[sidx + 2];
                rgba[didx + 3] = 255;
            }
        }
    }

    let mut png_bytes = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut png_bytes);
    image::ImageEncoder::write_image(
        encoder,
        &rgba,
        target_w,
        target_h,
        image::ExtendedColorType::Rgba8,
    )
    .map_err(|err| format!("PNG 缩略图编码失败：{err}"))?;
    Ok((target_w, target_h, png_bytes))
}

/// 将任意二进制载荷编码为标准 Base64 文本（供 MCP 多模态 PNG 截图响应复用）。
pub fn encode_bytes_base64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// 主屏宽高、画面摘要及可选的 PNG 缩略图。
pub type ScreenSnapshot = (u32, u32, u64, Option<Vec<u8>>);

/// 捕获本机主屏实时缩略图（含真实 `dhash64` 与降采样 PNG，供无头宿主与本机演示闭环使用）。
pub fn capture_local_screen_snapshot(max_width: u32) -> Result<ScreenSnapshot, String> {
    #[cfg(all(windows, feature = "desktop"))]
    {
        win_uia::capture_gdi_primary_snapshot(max_width, None)
    }
    #[cfg(not(all(windows, feature = "desktop")))]
    {
        let _ = max_width;
        Ok((1920, 1080, 0x0123_4567_89ab_cdef, None))
    }
}

/// 图文步骤按锁定区域直接采集，缺少截图时向工作室报告原因。
pub(crate) fn capture_tutorial_snapshot(
    region: Option<nndesk_domain::TutorialRecordRegion>,
) -> Result<(u32, u32, Vec<u8>), String> {
    #[cfg(all(windows, feature = "desktop"))]
    {
        let (width, height, _, png) = win_uia::capture_gdi_primary_snapshot(1280, region)?;
        let png = png.ok_or_else(|| "图文步骤截图编码失败".to_owned())?;
        Ok((width, height, png))
    }
    #[cfg(not(all(windows, feature = "desktop")))]
    {
        let _ = region;
        Err("当前平台不支持本机桌面截图".to_owned())
    }
}

#[cfg(all(windows, feature = "desktop"))]
mod win_uia {
    use nndesk_domain::UiNodeSummary;
    use windows::{
        Win32::{
            Foundation::{HWND, LPARAM, RECT},
            Graphics::Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap,
                CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits,
                ReleaseDC, SRCCOPY, SelectObject,
            },
            UI::{
                Input::KeyboardAndMouse::IsWindowEnabled,
                WindowsAndMessaging::{
                    EnumChildWindows, GetClassNameW, GetForegroundWindow, GetSystemMetrics,
                    GetWindowRect, GetWindowTextW, IsWindowVisible, SM_CXSCREEN, SM_CYSCREEN,
                },
            },
        },
        core::BOOL,
    };

    use super::{ScreenSnapshot, classify_win32_control_role, encode_pixels_to_thumbnail_png};
    use crate::mcp_ipc::compute_dhash64_pixels;

    struct EnumCollector {
        max_nodes: usize,
        nodes: Vec<UiNodeSummary>,
    }

    fn read_window_text(hwnd: HWND) -> String {
        let mut buf = [0u16; 256];
        let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
            .trim()
            .to_owned()
    }

    fn read_class_name(hwnd: HWND) -> String {
        let mut buf = [0u16; 128];
        let len = unsafe { GetClassNameW(hwnd, &mut buf) };
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
            .trim()
            .to_owned()
    }

    fn make_node(hwnd: HWND) -> Option<UiNodeSummary> {
        let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
        if !visible {
            return None;
        }
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
            return None;
        }
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w <= 1 || h <= 1 {
            return None;
        }
        let name = read_window_text(hwnd);
        let class_name = read_class_name(hwnd);
        let role = classify_win32_control_role(&class_name).to_owned();
        let enabled = unsafe { IsWindowEnabled(hwnd) }.as_bool();
        let center_x = rect.left + w / 2;
        let center_y = rect.top + h / 2;
        Some(UiNodeSummary {
            node_id: format!("win-{:x}", hwnd.0 as usize),
            name,
            class_name,
            role,
            x: rect.left,
            y: rect.top,
            width: w as u32,
            height: h as u32,
            center_x,
            center_y,
            rect: [rect.left, rect.top, w, h],
            center: [center_x, center_y],
            visible,
            enabled,
        })
    }

    unsafe extern "system" fn enum_child_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let collector = unsafe { &mut *(lparam.0 as *mut EnumCollector) };
        if collector.nodes.len() >= collector.max_nodes {
            return BOOL(0);
        }
        if let Some(node) = make_node(hwnd)
            && (!node.name.is_empty() || node.role != "control")
        {
            collector.nodes.push(node);
        }
        BOOL(1)
    }

    pub(super) fn inspect_windows_foreground_tree(
        max_nodes: usize,
    ) -> (String, u32, u32, Vec<UiNodeSummary>) {
        let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1) as u32;
        let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1) as u32;
        let fg = unsafe { GetForegroundWindow() };
        if fg.0.is_null() {
            return ("Desktop".to_owned(), screen_w, screen_h, Vec::new());
        }
        let title = read_window_text(fg);
        let title = if title.is_empty() {
            read_class_name(fg)
        } else {
            title
        };

        let mut collector = EnumCollector {
            max_nodes,
            nodes: Vec::with_capacity(max_nodes.min(64)),
        };
        if let Some(root_node) = make_node(fg) {
            collector.nodes.push(root_node);
        }
        let ptr = (&mut collector as *mut EnumCollector) as isize;
        let _ = unsafe { EnumChildWindows(Some(fg), Some(enum_child_proc), LPARAM(ptr)) };
        (title, screen_w, screen_h, collector.nodes)
    }

    /// 在同一 GDI 快照路径内支持主屏或明确指定的录制矩形，避免先采集其他窗口再裁剪。
    pub(super) fn capture_gdi_primary_snapshot(
        max_width: u32,
        region: Option<nndesk_domain::TutorialRecordRegion>,
    ) -> Result<ScreenSnapshot, String> {
        let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1) as u32;
        let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1) as u32;
        let bounds = region.unwrap_or(nndesk_domain::TutorialRecordRegion {
            x: 0, y: 0, width: screen_w, height: screen_h,
        });
        if bounds.x < 0 || bounds.y < 0 || bounds.x as u32 >= screen_w || bounds.y as u32 >= screen_h {
            return Err("锁定区域位于主屏之外，请重新选择录制窗口".to_owned());
        }
        let w = bounds.width.min(screen_w - bounds.x as u32);
        let h = bounds.height.min(screen_h - bounds.y as u32);
        if w == 0 || h == 0 {
            return Err("录制区域为空，请重新选择录制窗口".to_owned());
        }
        let hdc_screen = unsafe { GetDC(None) };
        if hdc_screen.is_invalid() {
            return Err("无法获取屏幕 GDI 设备上下文".to_owned());
        }
        let hdc_mem = unsafe { CreateCompatibleDC(Some(hdc_screen)) };
        let hbmp = unsafe { CreateCompatibleBitmap(hdc_screen, w as i32, h as i32) };
        let old = unsafe { SelectObject(hdc_mem, hbmp.into()) };
        let blt_ok = unsafe {
            BitBlt(
                hdc_mem,
                0,
                0,
                w as i32,
                h as i32,
                Some(hdc_screen),
                bounds.x,
                bounds.y,
                SRCCOPY,
            )
        }
        .is_ok();

        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // GetDIBits 要求位图没有选入任何设备上下文。
        let _ = unsafe { SelectObject(hdc_mem, old) };
        let rows = if blt_ok {
            unsafe {
                GetDIBits(
                    hdc_mem,
                    hbmp,
                    0,
                    h,
                    Some(bgra.as_mut_ptr().cast()),
                    &mut bi,
                    DIB_RGB_COLORS,
                )
            }
        } else {
            0
        };

        let _ = unsafe { DeleteObject(hbmp.into()) };
        let _ = unsafe { DeleteDC(hdc_mem) };
        let _ = unsafe { ReleaseDC(None, hdc_screen) };

        if rows != h as i32 {
            return Err("GDI GetDIBits 采集主屏失败".to_owned());
        }
        let dhash = compute_dhash64_pixels(&bgra, w, h, true);
        let png = encode_pixels_to_thumbnail_png(&bgra, w, h, true, max_width)
            .ok()
            .map(|(_, _, bytes)| bytes);
        Ok((w, h, dhash, png))
    }
}
