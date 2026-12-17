//! 零外部依赖原生中文矢量光栅化排版引擎（供图文教程长图 PNG 与 PDF 1.4 导出复用）。
//!
//! Windows 下基于系统内置 GDI `Microsoft YaHei`（`ANTIALIASED_QUALITY` + `DrawTextW` 自动换行），
//! 通过白字黑底 32-bit DIBSection 提取纯亮度通道作为抗锯齿 Alpha 掩码，
//! 在深蓝标题条、纯白卡片与浅灰底色上均可零杂边合成清晰锐利的中文与多语种排版。
//!
//! @author kongweiguang

#[cfg(feature = "desktop")]
use image::{Rgba, RgbaImage};

/// 预测量指定宽度下 UTF-8 多行文本的精确渲染像素高度。
#[cfg(all(windows, feature = "desktop"))]
pub fn measure_utf8_text_height(max_width: u32, font_px: i32, bold: bool, text: &str) -> u32 {
    let trimmed = text.trim();
    if trimmed.is_empty() || max_width == 0 {
        return 0;
    }
    let width = max_width.max(32) as i32;
    let mut wide: Vec<u16> = trimmed.encode_utf16().collect();
    // SAFETY: 仅创建内存 DC 与逻辑字体执行只读 `DT_CALCRECT` 测量，结束前全部释放。
    unsafe {
        use windows::Win32::{
            Foundation::RECT,
            Graphics::Gdi::{
                ANTIALIASED_QUALITY, CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateFontW,
                DEFAULT_CHARSET, DT_CALCRECT, DT_NOPREFIX, DT_WORDBREAK, DeleteDC, DeleteObject,
                DrawTextW, FW_BOLD, FW_NORMAL, HDC, OUT_DEFAULT_PRECIS, SelectObject,
            },
        };
        let hdc = CreateCompatibleDC(Some(HDC::default()));
        if hdc.is_invalid() {
            return fallback_line_height(trimmed, max_width, font_px);
        }
        let hfont = CreateFontW(
            -font_px.abs().max(10),
            0,
            0,
            0,
            if bold { FW_BOLD.0 } else { FW_NORMAL.0 } as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            windows::core::w!("Microsoft YaHei"),
        );
        let old_font = if !hfont.is_invalid() {
            Some(SelectObject(hdc, hfont.into()))
        } else {
            None
        };
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: 0,
        };
        let _ = DrawTextW(
            hdc,
            &mut wide,
            &mut rect,
            DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX,
        );
        if let Some(prev) = old_font {
            let _ = SelectObject(hdc, prev);
        }
        if !hfont.is_invalid() {
            let _ = DeleteObject(hfont.into());
        }
        let _ = DeleteDC(hdc);
        (rect.bottom - rect.top).max(font_px.abs()) as u32 + 4
    }
}

/// 将 UTF-8 多行中文/英文文本以微软雅黑抗锯齿光栅化并合成到目标 `RgbaImage`，返回实际占用高度。
#[cfg(all(windows, feature = "desktop"))]
#[allow(clippy::too_many_arguments)]
pub fn draw_utf8_text_block(
    canvas: &mut RgbaImage,
    x: i32,
    y: i32,
    max_width: u32,
    font_px: i32,
    bold: bool,
    color: Rgba<u8>,
    text: &str,
) -> u32 {
    let trimmed = text.trim();
    if trimmed.is_empty() || max_width == 0 {
        return 0;
    }
    let width = max_width.max(32) as i32;
    let height = measure_utf8_text_height(max_width, font_px, bold, trimmed).clamp(16, 2048) as i32;
    let mut wide: Vec<u16> = trimmed.encode_utf16().collect();

    // SAFETY: 在独立 32 位顶向下内存 DIBSection 上执行白字黑底渲染并释放全部 GDI 句柄。
    unsafe {
        use std::ffi::c_void;
        use windows::Win32::{
            Foundation::{COLORREF, RECT},
            Graphics::Gdi::{
                ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS,
                CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS,
                DT_NOPREFIX, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, FW_BOLD, FW_NORMAL,
                HDC, OUT_DEFAULT_PRECIS, SelectObject, SetBkColor, SetBkMode, SetTextColor,
                TRANSPARENT,
            },
        };

        let hdc = CreateCompatibleDC(Some(HDC::default()));
        if hdc.is_invalid() {
            return fallback_draw_ascii(canvas, x, y, trimmed, color);
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let hbmp = match CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) {
            Ok(b) if !b.is_invalid() && !bits_ptr.is_null() => b,
            _ => {
                let _ = DeleteDC(hdc);
                return fallback_draw_ascii(canvas, x, y, trimmed, color);
            }
        };

        let old_bmp = SelectObject(hdc, hbmp.into());
        let hfont = CreateFontW(
            -font_px.abs().max(10),
            0,
            0,
            0,
            if bold { FW_BOLD.0 } else { FW_NORMAL.0 } as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            windows::core::w!("Microsoft YaHei"),
        );
        let old_font = if !hfont.is_invalid() {
            Some(SelectObject(hdc, hfont.into()))
        } else {
            None
        };

        let byte_len = (width as usize) * (height as usize) * 4;
        std::ptr::write_bytes(bits_ptr.cast::<u8>(), 0, byte_len);

        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetBkColor(hdc, COLORREF(0x0000_0000));
        let _ = SetTextColor(hdc, COLORREF(0x00FF_FFFF));

        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        let _ = DrawTextW(hdc, &mut wide, &mut rect, DT_WORDBREAK | DT_NOPREFIX);

        let slice = std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len);
        let cw = canvas.width() as i32;
        let ch = canvas.height() as i32;
        for row in 0..height {
            let dy = y + row;
            if dy < 0 || dy >= ch {
                continue;
            }
            let row_off = (row as usize) * (width as usize) * 4;
            for col in 0..width {
                let dx = x + col;
                if dx < 0 || dx >= cw {
                    continue;
                }
                let off = row_off + (col as usize) * 4;
                let mask = slice[off].max(slice[off + 1]).max(slice[off + 2]);
                if mask == 0 {
                    continue;
                }
                let eff_alpha = ((u16::from(mask) * u16::from(color[3])) / 255) as u8;
                crate::tutorial_export::blend_pixel(
                    canvas,
                    dx as u32,
                    dy as u32,
                    Rgba([color[0], color[1], color[2], eff_alpha]),
                );
            }
        }

        if let Some(prev) = old_font {
            let _ = SelectObject(hdc, prev);
        }
        if !hfont.is_invalid() {
            let _ = DeleteObject(hfont.into());
        }
        let _ = SelectObject(hdc, old_bmp);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(hdc);
    }

    height as u32
}

#[cfg(all(windows, feature = "desktop"))]
fn fallback_line_height(text: &str, max_width: u32, font_px: i32) -> u32 {
    let chars_per_line = (max_width / font_px.unsigned_abs().max(10)).max(1) as usize;
    let lines = text.chars().count().div_ceil(chars_per_line).max(1) as u32;
    lines.saturating_mul(font_px.unsigned_abs().max(12) + 4)
}

#[cfg(all(windows, feature = "desktop"))]
fn fallback_draw_ascii(
    canvas: &mut RgbaImage,
    x: i32,
    y: i32,
    text: &str,
    color: Rgba<u8>,
) -> u32 {
    if x >= 0 && y >= 0 {
        crate::tutorial_export::draw_ascii_banner(canvas, x as u32, y as u32, text, 2, color);
    }
    20
}

/// 非 Windows 平台下回退估算文本块高度。
#[cfg(all(not(windows), feature = "desktop"))]
pub fn measure_utf8_text_height(max_width: u32, font_px: i32, _bold: bool, text: &str) -> u32 {
    if text.trim().is_empty() || max_width == 0 {
        return 0;
    }
    let chars_per_line = (max_width / font_px.unsigned_abs().max(10)).max(1) as usize;
    let lines = text.chars().count().div_ceil(chars_per_line).max(1) as u32;
    lines.saturating_mul(font_px.unsigned_abs().max(12) + 4)
}

/// 非 Windows 平台下回退内置位图字形绘制。
#[cfg(all(not(windows), feature = "desktop"))]
#[allow(clippy::too_many_arguments)]
pub fn draw_utf8_text_block(
    canvas: &mut RgbaImage,
    x: i32,
    y: i32,
    _max_width: u32,
    _font_px: i32,
    _bold: bool,
    color: Rgba<u8>,
    text: &str,
) -> u32 {
    if x >= 0 && y >= 0 {
        crate::tutorial_export::draw_ascii_banner(canvas, x as u32, y as u32, text, 2, color);
    }
    20
}
