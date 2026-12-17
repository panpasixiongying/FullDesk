//! 基于持久单线程 `arboard` 与系统文件列表（`CF_HDROP`）的操作系统剪贴板后端实现。
//!
//! @author kongweiguang

#[cfg(not(windows))]
use std::borrow::Cow;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use nndesk_application::ports::system::ClipboardPayload;

use crate::{
    error::InfraError,
    platform::{
        clipboard_codec::{
            MAX_CLIPBOARD_PAYLOAD_BYTES, SAFE_SINGLE_FRAME_PNG_BUDGET_BYTES, decode_png_to_rgba,
            encode_rgba_to_png_fitting_budget,
        },
        clipboard_files::{
            ClipboardBackend, SingleThreadClipboardDriver, decode_file_uri_list,
            is_clipboard_image_file_path, read_system_clipboard_files,
            write_system_clipboard_files,
        },
        clipboard_privacy::{
            system_clipboard_change_sequence, system_clipboard_has_any_format,
            system_clipboard_privacy_marked,
        },
        clipboard_worker::PersistentClipboardWorkerBackend,
        win_virtual_file_drop::system_clipboard_has_virtual_origin_marker,
    },
};

/// 判断在剪贴板同时包含文本与原生图像格式时，是否应优先读取图像载荷而非文本。
///
/// - 微信 / QQ / Snipaste / PixPin 等截图工具常在写入原生图片（`"PNG"` / `CF_DIB` / `CF_BITMAP`）的同时，
///   附带空白占位文本或单张临时图片文件路径（如 `C:\Temp\shot.png` / `file:///...`）；
/// - Excel / Word / IDE 等富文本应用复制文字时也会附带位图预览，此时文本属于真实业务内容，绝不误判为截图。
pub fn should_prefer_clipboard_image_over_text(text: &str, has_native_image: bool) -> bool {
    if !has_native_image {
        return false;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.contains('\n') || trimmed.contains('\r') {
        return false;
    }
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| trimmed.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(trimmed)
        .trim();
    if unquoted.is_empty() {
        return true;
    }
    if unquoted
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file://"))
    {
        let normalized_uri = format!("file://{}", &unquoted[7..]);
        if let Ok(paths) = decode_file_uri_list(&normalized_uri)
            && paths.len() == 1
        {
            return is_clipboard_image_file_path(&paths[0]);
        }
        return false;
    }
    let bytes = unquoted.as_bytes();
    let is_windows_drive_path = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let is_unc_or_unix_abs = unquoted.starts_with(r"\\") || unquoted.starts_with('/');
    if is_windows_drive_path || is_unc_or_unix_abs {
        return is_clipboard_image_file_path(Path::new(unquoted));
    }
    if !unquoted.chars().any(char::is_whitespace) {
        return is_clipboard_image_file_path(Path::new(unquoted));
    }
    false
}

struct ArboardSingleThreadDriver {
    clipboard: arboard::Clipboard,
}

/// Windows 上其他应用（Office、浏览器、剪贴板管理器）短暂持有剪贴板时会返回
/// `ClipboardOccupied`（`OpenClipboard` 的 `ERROR_ACCESS_DENIED`）；在专用剪贴板线程内
/// 做有界退避重试，避免单次抢锁失败直接丢弃用户复制内容，同时不阻塞主控/控制线程。
fn retry_clipboard_occupied<T>(
    mut operation: impl FnMut() -> Result<T, arboard::Error>,
) -> Result<T, arboard::Error> {
    let mut retries = 0_u32;
    loop {
        match operation() {
            Err(arboard::Error::ClipboardOccupied) if retries < 4 => {
                retries += 1;
                std::thread::sleep(Duration::from_millis(5 * u64::from(retries)));
            }
            result => return result,
        }
    }
}

impl ArboardSingleThreadDriver {
    /// 附着活动输入桌面后创建唯一 `arboard` 实例。
    fn open() -> Result<Self, InfraError> {
        let _ = crate::platform::win_session::sync_current_thread_to_active_input_desktop();
        let clipboard = arboard::Clipboard::new().map_err(|err| InfraError::Clipboard {
            reason: format!("初始化系统剪贴板失败：{err}"),
        })?;
        Ok(Self { clipboard })
    }

    /// Windows 桌面在 `Winlogon` ↔ `Default` 切换后将当前剪贴板线程重新附着至最新活动桌面并重建句柄。
    fn sync_desktop_and_reopen(&mut self) -> bool {
        if !crate::platform::win_session::sync_current_thread_to_active_input_desktop() {
            return false;
        }
        if let Ok(reopened) = arboard::Clipboard::new() {
            self.clipboard = reopened;
            true
        } else {
            false
        }
    }

    /// O(1) 检测系统剪贴板是否存在原生图像格式（非 Windows 平台返回 `true` 以便在命中可疑占位文本时尝试读取图像并安全回退）。
    fn has_native_image_for_text_arbitration(&self) -> bool {
        #[cfg(windows)]
        {
            crate::platform::clipboard_win_image::windows_clipboard_has_native_image()
        }
        #[cfg(not(windows))]
        {
            true
        }
    }

    /// 读取系统剪贴板中的原生图像载荷（Windows 优先直读 `"PNG"` 零重编码，缺失时兼容 `arboard` 与 `CF_DIBV5`/`CF_DIB`/`CF_BITMAP`）。
    fn read_image_once(&mut self) -> Result<Option<ClipboardPayload>, InfraError> {
        #[cfg(windows)]
        if let Some(png) = crate::platform::clipboard_win_image::read_windows_clipboard_png_fast()?
        {
            return Ok(Some(ClipboardPayload::ImagePng(png)));
        }

        match retry_clipboard_occupied(|| self.clipboard.get_image()) {
            Ok(image_data) => {
                let width = u32::try_from(image_data.width).map_err(|_| InfraError::Clipboard {
                    reason: "剪贴板图像宽度超出 u32 范围".to_owned(),
                })?;
                let height =
                    u32::try_from(image_data.height).map_err(|_| InfraError::Clipboard {
                        reason: "剪贴板图像高度超出 u32 范围".to_owned(),
                    })?;
                let png = encode_rgba_to_png_fitting_budget(
                    width,
                    height,
                    image_data.bytes.as_ref(),
                    SAFE_SINGLE_FRAME_PNG_BUDGET_BYTES,
                )?;
                Ok(Some(ClipboardPayload::ImagePng(png)))
            }
            Err(arboard::Error::ContentNotAvailable) => {
                #[cfg(windows)]
                if let Some(png) =
                    crate::platform::clipboard_win_image::read_windows_legacy_clipboard_image_png()?
                {
                    return Ok(Some(ClipboardPayload::ImagePng(png)));
                }
                Ok(None)
            }
            Err(err) => {
                // Windows 上 Win+Shift+S / 微信 / QQ / Snipaste 写入的某些 CF_DIBV5/BI_BITFIELDS 位图会导致
                // arboard 返回 ConversionFailure/Unknown 而非 ContentNotAvailable；必须先走 Win32 GDI 兜底读取。
                #[cfg(windows)]
                if let Ok(Some(png)) =
                    crate::platform::clipboard_win_image::read_windows_legacy_clipboard_image_png()
                {
                    return Ok(Some(ClipboardPayload::ImagePng(png)));
                }
                Err(InfraError::Clipboard {
                    reason: format!("读取系统剪贴板图像失败：{err}"),
                })
            }
        }
    }

    /// 读取系统剪贴板文本或图像：
    /// - 常规文本直接返回；
    /// - 若同时存在原生图像且文本仅为空白占位或单张临时图片路径（截图工具常见行为），优先读取图像，
    ///   图像读取为空或失败时安全回退至原文本。
    fn read_once(&mut self) -> Result<Option<ClipboardPayload>, InfraError> {
        let mut fallback_text: Option<String> = None;
        match retry_clipboard_occupied(|| self.clipboard.get_text()) {
            Ok(text) if !text.is_empty() => {
                if text.len() > MAX_CLIPBOARD_PAYLOAD_BYTES {
                    return Err(InfraError::Clipboard {
                        reason: format!(
                            "剪贴板文本超过上限（{} > {MAX_CLIPBOARD_PAYLOAD_BYTES} 字节）",
                            text.len()
                        ),
                    });
                }
                let has_native_image = self.has_native_image_for_text_arbitration();
                if should_prefer_clipboard_image_over_text(&text, has_native_image) {
                    fallback_text = Some(text);
                } else {
                    return Ok(Some(ClipboardPayload::Text(text)));
                }
            }
            // 某些截图工具会同时写入空文本占位与图像，空文本不能盖住真正的截图。
            Ok(_) => {}
            Err(arboard::Error::ContentNotAvailable) => {}
            Err(err) => {
                return Err(InfraError::Clipboard {
                    reason: format!("读取系统剪贴板文本失败：{err}"),
                });
            }
        }

        match self.read_image_once() {
            Ok(Some(image_payload)) => Ok(Some(image_payload)),
            Ok(None) => Ok(fallback_text.map(ClipboardPayload::Text)),
            Err(err) => {
                if let Some(text) = fallback_text {
                    Ok(Some(ClipboardPayload::Text(text)))
                } else {
                    Err(err)
                }
            }
        }
    }

    /// 写入文本或解码后的 RGBA 图像。
    fn write_once(&mut self, payload: &ClipboardPayload) -> Result<(), InfraError> {
        match payload {
            ClipboardPayload::Text(text) => {
                if text.len() > MAX_CLIPBOARD_PAYLOAD_BYTES {
                    return Err(InfraError::Clipboard {
                        reason: "待写入剪贴板文本超过大小上限".to_owned(),
                    });
                }
                retry_clipboard_occupied(|| self.clipboard.set_text(text.as_str())).map_err(|err| {
                    InfraError::Clipboard {
                        reason: format!("写入系统剪贴板文本失败：{err}"),
                    }
                })
            }
            ClipboardPayload::ImagePng(png) => {
                let (width, height, rgba) = decode_png_to_rgba(png)?;
                self.write_decoded_image_once(png, width, height, &rgba)
            }
        }
    }

    /// 将已解码的 PNG + RGBA8 直接写入系统剪贴板（Windows 同事务写入 `"PNG"` + 标准 32 位 `BI_RGB` `CF_DIB`）。
    fn write_decoded_image_once(
        &mut self,
        png: &[u8],
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), InfraError> {
        #[cfg(windows)]
        {
            crate::platform::clipboard_win_image::write_windows_clipboard_png_and_dib(
                png, width, height, rgba,
            )
        }
        #[cfg(not(windows))]
        {
            let _ = png;
            retry_clipboard_occupied(|| {
                let image_data = arboard::ImageData {
                    width: width as usize,
                    height: height as usize,
                    bytes: Cow::Borrowed(rgba),
                };
                self.clipboard.set_image(image_data)
            })
            .map_err(|err| InfraError::Clipboard {
                reason: format!("写入系统剪贴板图像失败：{err}"),
            })
        }
    }
}

impl SingleThreadClipboardDriver for ArboardSingleThreadDriver {
    /// 在单线程驱动上同步当前输入桌面并读取一次文本或图像。
    fn read(&mut self) -> Result<Option<ClipboardPayload>, InfraError> {
        let _ = crate::platform::win_session::sync_current_thread_to_active_input_desktop();
        match self.read_once() {
            Ok(val) => Ok(val),
            Err(first_err) => {
                if self.sync_desktop_and_reopen() {
                    self.read_once()
                } else {
                    Err(first_err)
                }
            }
        }
    }

    /// 在单线程驱动上同步当前输入桌面并写入一次文本或图像。
    fn write(&mut self, payload: &ClipboardPayload) -> Result<(), InfraError> {
        let _ = crate::platform::win_session::sync_current_thread_to_active_input_desktop();
        match self.write_once(payload) {
            Ok(()) => Ok(()),
            Err(first_err) => {
                if self.sync_desktop_and_reopen() {
                    self.write_once(payload)
                } else {
                    Err(first_err)
                }
            }
        }
    }

    /// 在单线程驱动上同步当前输入桌面并直接写入已解码的 PNG + RGBA 图像。
    fn write_decoded_image(
        &mut self,
        png: &[u8],
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), InfraError> {
        let _ = crate::platform::win_session::sync_current_thread_to_active_input_desktop();
        match self.write_decoded_image_once(png, width, height, rgba) {
            Ok(()) => Ok(()),
            Err(first_err) => {
                if self.sync_desktop_and_reopen() {
                    self.write_decoded_image_once(png, width, height, rgba)
                } else {
                    Err(first_err)
                }
            }
        }
    }

    /// 在剪贴板专用线程（已附着活动输入桌面）上探测隐私标记，与实际读取看到同一剪贴板。
    fn is_privacy_marked(&mut self) -> bool {
        let _ = crate::platform::win_session::sync_current_thread_to_active_input_desktop();
        system_clipboard_privacy_marked()
    }
}

/// 基于 `arboard` 与系统文件剪贴板（`CF_HDROP`）的真实操作系统剪贴板后端。
pub struct ArboardClipboardBackend {
    worker: PersistentClipboardWorkerBackend,
}

impl Default for ArboardClipboardBackend {
    /// 构造默认操作系统剪贴板后端。
    fn default() -> Self {
        Self::new()
    }
}

impl ArboardClipboardBackend {
    /// 构造默认操作系统剪贴板后端。
    pub fn new() -> Self {
        Self {
            worker: PersistentClipboardWorkerBackend::from_factory(ArboardSingleThreadDriver::open),
        }
    }
}

impl ClipboardBackend for ArboardClipboardBackend {
    /// 经持久单线程工作器读取系统剪贴板原始文本或图像载荷。
    fn read_raw(&self) -> Result<Option<ClipboardPayload>, InfraError> {
        self.worker.read_raw()
    }

    /// 经持久单线程工作器向系统剪贴板写入文本或图像载荷。
    fn write_raw(&self, payload: &ClipboardPayload) -> Result<(), InfraError> {
        self.worker.write_raw(payload)
    }

    /// 经持久单线程工作器将已解码 PNG + RGBA 直接写入系统剪贴板（零二次 PNG 解码）。
    fn write_image_png_decoded(
        &self,
        png: &[u8],
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), InfraError> {
        self.worker.write_image_png_decoded(png, width, height, rgba)
    }

    /// 无阻塞查询当前操作系统剪贴板单调变更序列号。
    fn change_sequence(&self) -> Option<u64> {
        system_clipboard_change_sequence()
    }

    /// 读取宿主系统剪贴板中的本地文件列表（自动跳过远端虚拟文件挂载标记）。
    fn read_files_raw(&self) -> Result<Vec<PathBuf>, InfraError> {
        read_system_clipboard_files()
    }

    /// 将本地文件路径列表写入宿主系统剪贴板。
    fn write_files_raw(&self, paths: &[PathBuf]) -> Result<(), InfraError> {
        write_system_clipboard_files(paths)
    }

    /// 经专用剪贴板线程探测密码管理器隐私豁免标记。
    fn is_privacy_marked(&self) -> bool {
        self.worker.probe_privacy_marked()
    }

    /// 检测系统剪贴板当前是否持有非空的非文本/图像格式数据。
    fn has_non_empty_non_payload_format(&self) -> bool {
        system_clipboard_has_any_format()
    }

    /// 检测系统剪贴板当前是否持有本机挂载的远端虚拟文件来源标记 `NNDeskVirtualClipboardOrigin`。
    fn is_virtual_clipboard_origin(&self) -> bool {
        system_clipboard_has_virtual_origin_marker()
    }

    /// 无锁检测系统剪贴板当前是否包含原生图片格式（`"PNG"` / `CF_DIBV5` / `CF_DIB` / `CF_BITMAP`）。
    fn has_native_image_format(&self) -> bool {
        #[cfg(windows)]
        {
            crate::platform::clipboard_win_image::windows_clipboard_has_native_image()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}
