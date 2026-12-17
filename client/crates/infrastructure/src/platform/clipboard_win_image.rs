//! Windows 原生剪贴板图片读写辅助：
//! - 写入时在单次 `OpenClipboard` + `EmptyClipboard` 事务中同时写入注册格式 `"PNG"`（原始无损 PNG 字节流）
//!   与标准 32 位 `BI_RGB` 自底向上 `CF_DIB`，兼顾 Chromium/Electron（优先读 `"PNG"`）与旧 Win32 应用（读 `CF_DIB`），
//!   并彻底规避 Windows 11 `BI_BITFIELDS` 12 字节掩码偏移转换缺陷；
//! - 读取时优先直读 `"PNG"`（零重编码快路径），缺失时兜底兼容 `CF_DIB` / `CF_BITMAP`（PixPin 等截图工具）。
//!
//! @author kongweiguang

#![cfg(windows)]

use std::{mem::size_of, ptr, sync::OnceLock};

use windows::{
    Win32::{
        Foundation::{HANDLE, HGLOBAL},
        Graphics::Gdi::{
            BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS,
            DeleteDC, GetDIBits, GetObjectW, HBITMAP, HGDIOBJ,
        },
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
                OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{CF_BITMAP, CF_DIB, CF_DIBV5},
        },
    },
    core::PCWSTR,
};

use crate::{
    error::InfraError,
    platform::clipboard_codec::{
        SAFE_SINGLE_FRAME_PNG_BUDGET_BYTES, decode_png_to_rgba, encode_rgba_to_png_fitting_budget,
        trim_png_trailing_bytes,
    },
};

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
static CF_PNG_FORMAT: OnceLock<u32> = OnceLock::new();

/// 注册并缓存 Windows 剪贴板 `"PNG"` 格式编号（幂等全局原子表）。
pub(crate) fn clipboard_format_png() -> Option<u32> {
    if let Some(&id) = CF_PNG_FORMAT.get() {
        return (id != 0).then_some(id);
    }
    let wide: Vec<u16> = "PNG\0".encode_utf16().collect();
    // SAFETY: `wide` 为以 NUL 结尾的 UTF-16 常量字符串切片。
    let id = unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) };
    if id != 0 {
        let _ = CF_PNG_FORMAT.set(id);
        Some(id)
    } else {
        None
    }
}

/// 非阻塞探测 Windows 系统剪贴板当前是否包含原生图片格式（`"PNG"` / `CF_DIBV5` / `CF_DIB` / `CF_BITMAP`）。
pub(crate) fn windows_clipboard_has_native_image() -> bool {
    let png_avail = clipboard_format_png()
        .is_some_and(|fmt| unsafe { IsClipboardFormatAvailable(fmt) }.is_ok());
    if png_avail {
        return true;
    }
    [
        u32::from(CF_DIBV5.0),
        u32::from(CF_DIB.0),
        u32::from(CF_BITMAP.0),
    ]
    .into_iter()
    .any(|fmt| unsafe { IsClipboardFormatAvailable(fmt) }.is_ok())
}

struct ClipboardGuard;

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: 与成功的 `OpenClipboard` 1:1 配对关闭。
        let _ = unsafe { CloseClipboard() };
    }
}

fn open_clipboard_with_retry() -> Result<ClipboardGuard, InfraError> {
    for _ in 0..8 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return Ok(ClipboardGuard);
        }
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    Err(InfraError::Clipboard {
        reason: "打开 Windows 系统剪贴板失败（可能正被其他进程占用）".to_owned(),
    })
}

fn alloc_hglobal_from_bytes(bytes: &[u8]) -> Result<HGLOBAL, InfraError> {
    // 紧接着通过 `copy_nonoverlapping` 全量覆写，使用 `GMEM_MOVEABLE` 省去 `GHND` 的整块零初始化开销。
    let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }.map_err(|err| {
        InfraError::Clipboard {
            reason: format!("分配 Windows 剪贴板全局内存失败：{err}"),
        }
    })?;
    let ptr_mem = unsafe { GlobalLock(hglobal) }.cast::<u8>();
    if ptr_mem.is_null() {
        let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(hglobal)) };
        return Err(InfraError::Clipboard {
            reason: "锁定 Windows 剪贴板全局内存失败".to_owned(),
        });
    }
    // SAFETY: `hglobal` 已按 `bytes.len()` 精确分配且不重叠。
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), ptr_mem, bytes.len());
        let _ = GlobalUnlock(hglobal);
    }
    Ok(hglobal)
}

/// 将 RGBA8 像素缓冲编码为标准 32 位 `BI_RGB` 自底向上 `CF_DIB` 字节块（40B `BITMAPINFOHEADER` + BGRA 像素）。
///
/// 不使用 `BI_BITFIELDS` 附加 12 字节颜色掩码，彻底规避 Windows 11 `CF_DIB`→`CF_DIBV5` 自动转换 3 像素偏移缺陷。
pub(crate) fn encode_rgba_to_cf_dib(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, InfraError> {
    let pixel_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| InfraError::Clipboard {
            reason: "构造 CF_DIB 时图像像素尺寸溢出".to_owned(),
        })?;
    if rgba.len() != pixel_bytes {
        return Err(InfraError::Clipboard {
            reason: format!(
                "构造 CF_DIB 时 RGBA 长度不匹配：期望 {pixel_bytes}，实际 {}",
                rgba.len()
            ),
        });
    }
    let header_size = size_of::<BITMAPINFOHEADER>();
    let mut dib = vec![0u8; header_size + pixel_bytes];
    let header = BITMAPINFOHEADER {
        biSize: header_size as u32,
        biWidth: width as i32,
        biHeight: height as i32, // 正值表示标准自底向上扫描行，兼容所有 Win32/GDI/Office/Electron 应用
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: pixel_bytes as u32,
        ..Default::default()
    };
    // SAFETY: `dib` 长度至少为 `size_of::<BITMAPINFOHEADER>()`，按非对齐安全写入头部。
    unsafe {
        ptr::write_unaligned(dib.as_mut_ptr().cast::<BITMAPINFOHEADER>(), header);
    }
    let row_bytes = (width as usize) * 4;
    for y in 0..(height as usize) {
        let src_row = &rgba[y * row_bytes..(y + 1) * row_bytes];
        let dst_y = (height as usize) - 1 - y;
        let dst_row =
            &mut dib[header_size + dst_y * row_bytes..header_size + (dst_y + 1) * row_bytes];
        for (src_px, dst_px) in src_row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
        {
            dst_px[0] = src_px[2]; // B
            dst_px[1] = src_px[1]; // G
            dst_px[2] = src_px[0]; // R
            dst_px[3] = src_px[3]; // A
        }
    }
    Ok(dib)
}

/// 在单次 Windows 剪贴板事务中同时写入注册格式 `"PNG"`（原始无损 PNG）与标准 `CF_DIB`。
pub(crate) fn write_windows_clipboard_png_and_dib(
    png: &[u8],
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), InfraError> {
    if png.is_empty() {
        return Err(InfraError::Clipboard {
            reason: "待写入 Windows 剪贴板的 PNG 字节为空".to_owned(),
        });
    }
    let dib_bytes = encode_rgba_to_cf_dib(width, height, rgba)?;
    let _guard = open_clipboard_with_retry()?;
    unsafe { EmptyClipboard() }.map_err(|err| InfraError::Clipboard {
        reason: format!("清空 Windows 系统剪贴板失败：{err}"),
    })?;

    let mut wrote_any = false;
    let mut last_err_detail: Option<String> = None;
    if let Some(cf_png) = clipboard_format_png() {
        let h_png = alloc_hglobal_from_bytes(png)?;
        // SAFETY: `SetClipboardData` 成功后由系统接管 `h_png` 所有权；失败时手动释放。
        match unsafe { SetClipboardData(cf_png, Some(HANDLE(h_png.0))) } {
            Ok(_) => wrote_any = true,
            Err(err) => {
                last_err_detail = Some(format!("PNG={err}"));
                let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(h_png)) };
            }
        }
    }

    let h_dib = alloc_hglobal_from_bytes(&dib_bytes)?;
    match unsafe { SetClipboardData(u32::from(CF_DIB.0), Some(HANDLE(h_dib.0))) } {
        Ok(_) => wrote_any = true,
        Err(err) => {
            let detail = format!("CF_DIB={err}");
            last_err_detail = Some(match last_err_detail {
                Some(prev) => format!("{prev}, {detail}"),
                None => detail,
            });
            let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(h_dib)) };
        }
    }

    if !wrote_any {
        return Err(InfraError::Clipboard {
            reason: format!(
                "写入 Windows 剪贴板 PNG 与 CF_DIB 均失败（{}）",
                last_err_detail.unwrap_or_else(|| "未知错误".to_owned())
            ),
        });
    }
    Ok(())
}

/// 优先直读 Windows 剪贴板中的注册格式 `"PNG"`（预算内零重编码），加速 `Ctrl+V` 80ms 抢同步。
pub(crate) fn read_windows_clipboard_png_fast() -> Result<Option<Vec<u8>>, InfraError> {
    let Some(cf_png) = clipboard_format_png() else {
        return Ok(None);
    };
    if unsafe { IsClipboardFormatAvailable(cf_png) }.is_err() {
        return Ok(None);
    }
    let Ok(_guard) = open_clipboard_with_retry() else {
        return Ok(None);
    };
    let Ok(handle) = (unsafe { GetClipboardData(cf_png) }) else {
        return Ok(None);
    };
    let Some(raw) = read_hglobal_bytes(handle) else {
        return Ok(None);
    };
    let trimmed = trim_png_trailing_bytes(&raw);
    if trimmed.len() < PNG_MAGIC.len() || &trimmed[..PNG_MAGIC.len()] != PNG_MAGIC {
        return Ok(None);
    }
    if trimmed.len() <= SAFE_SINGLE_FRAME_PNG_BUDGET_BYTES {
        // 校验 PNG 合法性与安全像素边界；通过后直接零重编码返回裁剪后的精确 PNG 字节流。
        if decode_png_to_rgba(trimmed).is_ok() {
            return Ok(Some(trimmed.to_vec()));
        }
        return Ok(None);
    }
    let (width, height, rgba) = decode_png_to_rgba(trimmed)?;
    let fitted = encode_rgba_to_png_fitting_budget(
        width,
        height,
        &rgba,
        SAFE_SINGLE_FRAME_PNG_BUDGET_BYTES,
    )?;
    Ok(Some(fitted))
}

/// Windows 截图工具兼容兜底：arboard 遇到 `BI_BITFIELDS` / `CF_DIBV5` 变体或仅含 `CF_DIB`/`CF_BITMAP`
/// 的截图（Win+Shift+S / 微信 / QQ / Snipaste / PixPin）时可能返回 `ConversionFailure`/`ContentNotAvailable`。
/// 此处优先尝试 `CF_DIB`/`CF_DIBV5` 解码，失败时由 GDI `CF_BITMAP` + `GetDIBits` 万能兜底转 RGBA PNG。
pub(crate) fn read_windows_legacy_clipboard_image_png() -> Result<Option<Vec<u8>>, InfraError> {
    let has_dib = unsafe { IsClipboardFormatAvailable(u32::from(CF_DIB.0)) }.is_ok();
    let has_dibv5 = unsafe { IsClipboardFormatAvailable(u32::from(CF_DIBV5.0)) }.is_ok();
    let has_bmp = unsafe { IsClipboardFormatAvailable(u32::from(CF_BITMAP.0)) }.is_ok();
    if !has_dib && !has_dibv5 && !has_bmp {
        return Ok(None);
    }
    let Ok(_guard) = open_clipboard_with_retry() else {
        return Ok(None);
    };

    let mut rgba: Option<(u32, u32, Vec<u8>)> = None;
    if has_dib
        && let Ok(handle) = unsafe { GetClipboardData(u32::from(CF_DIB.0)) }
        && let Some(bytes) = read_hglobal_bytes(handle)
        && let Some(img) = decode_dib_to_rgba(&bytes)
    {
        rgba = Some(img);
    }
    if rgba.is_none()
        && has_dibv5
        && let Ok(handle) = unsafe { GetClipboardData(u32::from(CF_DIBV5.0)) }
        && let Some(bytes) = read_hglobal_bytes(handle)
        && let Some(img) = decode_dib_to_rgba(&bytes)
    {
        rgba = Some(img);
    }
    if rgba.is_none()
        && has_bmp
        && let Ok(handle) = unsafe { GetClipboardData(u32::from(CF_BITMAP.0)) }
    {
        rgba = bitmap_handle_to_rgba(handle);
    }
    let Some((width, height, rgba)) = rgba else {
        return Ok(None);
    };
    let png = encode_rgba_to_png_fitting_budget(
        width,
        height,
        &rgba,
        SAFE_SINGLE_FRAME_PNG_BUDGET_BYTES,
    )?;
    Ok(Some(png))
}

fn read_hglobal_bytes(handle: HANDLE) -> Option<Vec<u8>> {
    let hglobal = HGLOBAL(handle.0);
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return None;
    }
    let len = unsafe { GlobalSize(hglobal) };
    let bytes = if len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec() }
    };
    let _ = unsafe { GlobalUnlock(hglobal) };
    Some(bytes)
}

fn decode_dib_to_rgba(dib: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    if header_size < 40 || dib.len() < header_size {
        return None;
    }
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let clr_used = if header_size >= 40 && dib.len() >= 36 {
        u32::from_le_bytes(dib[32..36].try_into().ok()?)
    } else {
        0
    };
    let masks_bytes = if compression == 3 && header_size == 40 {
        12
    } else {
        0
    };
    let palette_entries = if clr_used != 0 {
        clr_used
    } else if bit_count <= 8 {
        1u32 << bit_count
    } else {
        0
    };
    let pixel_offset = 14usize
        .saturating_add(header_size)
        .saturating_add(masks_bytes)
        .saturating_add((palette_entries as usize).saturating_mul(4));
    if pixel_offset > 14 + dib.len() {
        return None;
    }
    let mut bmp = Vec::with_capacity(14 + dib.len());
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&((14 + dib.len()) as u32).to_le_bytes());
    bmp.extend_from_slice(&[0, 0, 0, 0]);
    bmp.extend_from_slice(&(pixel_offset as u32).to_le_bytes());
    bmp.extend_from_slice(dib);
    let img = image::load_from_memory_with_format(&bmp, image::ImageFormat::Bmp).ok()?;
    let rgba = img.to_rgba8();
    Some((rgba.width(), rgba.height(), rgba.into_raw()))
}

fn bitmap_handle_to_rgba(handle: HANDLE) -> Option<(u32, u32, Vec<u8>)> {
    let hbitmap = HBITMAP(handle.0);
    let mut bitmap = BITMAP::default();
    let got = unsafe {
        GetObjectW(
            HGDIOBJ(hbitmap.0),
            size_of::<BITMAP>() as i32,
            Some((&mut bitmap as *mut BITMAP).cast()),
        )
    };
    if got == 0 || bitmap.bmWidth <= 0 || bitmap.bmHeight <= 0 {
        return None;
    }
    let width = u32::try_from(bitmap.bmWidth).ok()?;
    let height = u32::try_from(bitmap.bmHeight).ok()?;
    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.0.is_null() {
        return None;
    }
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bitmap.bmWidth,
            biHeight: -bitmap.bmHeight,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let byte_len = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)?;
    let mut bgra = vec![0u8; byte_len];
    let lines = unsafe {
        GetDIBits(
            hdc,
            hbitmap,
            0,
            height,
            Some(bgra.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        )
    };
    let _ = unsafe { DeleteDC(hdc) };
    if lines == 0 {
        return None;
    }
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    Some((width, height, bgra))
}
