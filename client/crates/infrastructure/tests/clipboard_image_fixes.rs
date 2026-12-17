//! 剪贴板图片传图 4 项根因修复回归测试：
//! 1. `sync_before_paste` 超时不推进 `last_polled_seq` 与防回环游标，后续轮询必可补发；
//! 2. 截图工具同时写入原生图像与单张图片 `CF_HDROP` 时，`poll_changed_files` 自动让位给原生图像通道；
//! 3. `write()` 图片载荷单次解码并完整落盘；
//! 4. Windows 下单图片虚拟文件剪贴板对象同时暴露 `"PNG"` 与 `CF_DIB`，支持 Electron/Chromium 直粘。
//!
//! @author kongweiguang

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use nndesk_application::ports::system::{ClipboardPayload, ClipboardPort};
use nndesk_infrastructure::{
    ClipboardBackend, InfraError, MemoryClipboardBackend, SystemClipboardPort, encode_rgba_to_png,
    should_prefer_clipboard_image_over_text,
};

fn sample_png_bytes() -> Vec<u8> {
    let rgba = vec![
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
    ];
    encode_rgba_to_png(2, 2, &rgba).expect("encode 2x2 png")
}

struct SlowImageBackend {
    inner: MemoryClipboardBackend,
    delay: Duration,
    decoded_writes: AtomicUsize,
}

impl ClipboardBackend for SlowImageBackend {
    fn read_raw(&self) -> Result<Option<ClipboardPayload>, InfraError> {
        std::thread::sleep(self.delay);
        self.inner.read_raw()
    }

    fn write_raw(&self, payload: &ClipboardPayload) -> Result<(), InfraError> {
        self.inner.write_raw(payload)
    }

    fn write_image_png_decoded(
        &self,
        png: &[u8],
        _width: u32,
        _height: u32,
        _rgba: &[u8],
    ) -> Result<(), InfraError> {
        self.decoded_writes.fetch_add(1, Ordering::SeqCst);
        self.inner.write_raw(&ClipboardPayload::ImagePng(png.to_vec()))
    }

    fn change_sequence(&self) -> Option<u64> {
        self.inner.change_sequence()
    }

    fn read_files_raw(&self) -> Result<Vec<PathBuf>, InfraError> {
        self.inner.read_files_raw()
    }

    fn has_native_image_format(&self) -> bool {
        self.inner.has_native_image_format()
    }
}

#[tokio::test]
async fn sync_before_paste_timeout_does_not_swallow_image_for_subsequent_poll() {
    let backend = Arc::new(SlowImageBackend {
        inner: MemoryClipboardBackend::new(),
        delay: Duration::from_millis(120),
        decoded_writes: AtomicUsize::new(0),
    });
    let png = sample_png_bytes();
    backend
        .inner
        .simulate_local_copy(Some(ClipboardPayload::ImagePng(png.clone())))
        .expect("simulate copy");
    backend.inner.simulate_change_sequence(42);

    let port = SystemClipboardPort::with_backend(Arc::clone(&backend) as Arc<dyn ClipboardBackend>);

    // 1. 抢同步 30ms 超时返回 None
    let timed_out = port
        .sync_before_paste(Some(41), Duration::from_millis(30))
        .await
        .expect("timeout should return Ok(None)");
    assert!(timed_out.is_none());

    // 等待后台 spawn_blocking 线程完成，确认取消标志已阻止它污染 last_polled_seq
    tokio::time::sleep(Duration::from_millis(180)).await;
    assert_eq!(port.peek_last_polled_sequence(), None);

    // 2. 随后常规轮询必须仍然能够读到这张图片
    let recovered = port.poll_changed().await.expect("poll after timeout");
    assert_eq!(recovered, Some(ClipboardPayload::ImagePng(png)));
}

#[tokio::test]
async fn write_image_uses_single_decode_fast_path() {
    let backend = Arc::new(SlowImageBackend {
        inner: MemoryClipboardBackend::new(),
        delay: Duration::ZERO,
        decoded_writes: AtomicUsize::new(0),
    });
    let port = SystemClipboardPort::with_backend(Arc::clone(&backend) as Arc<dyn ClipboardBackend>);
    let png = sample_png_bytes();
    port.write(&ClipboardPayload::ImagePng(png))
        .await
        .expect("write png");
    assert_eq!(backend.decoded_writes.load(Ordering::SeqCst), 1);
}

#[test]
fn screenshot_with_both_native_image_and_single_image_hdrop_yields_to_image_channel() {
    let backend = Arc::new(MemoryClipboardBackend::new());
    backend
        .simulate_local_copy(Some(ClipboardPayload::ImagePng(sample_png_bytes())))
        .expect("simulate native image");
    backend
        .simulate_local_file_copy(vec![PathBuf::from(r"C:\Temp\wechat_shot.png")])
        .expect("simulate temp png file");
    backend.simulate_change_sequence(100);

    let port = SystemClipboardPort::with_backend(Arc::clone(&backend) as Arc<dyn ClipboardBackend>);
    // 同时含原生图像与单张临时图片文件时，文件通道必须让位给原生图像通道
    let files = port.poll_changed_files().expect("poll files");
    assert!(files.is_none());

    // 若复制的是普通非图片文件（如 .zip），文件通道仍正常发出
    backend
        .simulate_local_copy(None)
        .expect("clear native image");
    backend
        .simulate_local_file_copy(vec![PathBuf::from(r"C:\Temp\archive.zip")])
        .expect("simulate zip file");
    backend.simulate_change_sequence(101);
    let zip_files = port.poll_changed_files().expect("poll zip");
    assert_eq!(zip_files, Some(vec![PathBuf::from(r"C:\Temp\archive.zip")]));
}

#[test]
fn native_image_beats_whitespace_and_single_image_path_text_only() {
    // 1. 有原生图像 + 空白占位文本或单张临时图片路径 -> 必须优先走图像通道
    assert!(should_prefer_clipboard_image_over_text("   \t ", true));
    assert!(should_prefer_clipboard_image_over_text(
        r"C:\Users\Alice Smith\AppData\Local\Temp\WeChat_123.png",
        true
    ));
    assert!(should_prefer_clipboard_image_over_text(
        r#""C:\Temp\PixPin_2026.jpg""#,
        true
    ));
    assert!(should_prefer_clipboard_image_over_text(
        "file:///C:/Temp/WeChat%20Shot.png",
        true
    ));
    assert!(should_prefer_clipboard_image_over_text(
        "/tmp/Screenshot 2026.webp",
        true
    ));
    assert!(should_prefer_clipboard_image_over_text(
        "PixPin_2026.png",
        true
    ));

    // 2. 有原生图像 + 真正业务文本（Excel 单元格/富文本/自然语言/多行文本/非图片文件）-> 必须保留文本
    assert!(!should_prefer_clipboard_image_over_text("Hello World", true));
    assert!(!should_prefer_clipboard_image_over_text(
        "please check shot.png",
        true
    ));
    assert!(!should_prefer_clipboard_image_over_text(
        "C:\\Temp\\a.png\nC:\\Temp\\b.png",
        true
    ));
    assert!(!should_prefer_clipboard_image_over_text(
        r"C:\Temp\report.pdf",
        true
    ));

    // 3. 没有原生图像时，即便文本是图片路径也绝不丢弃文本
    assert!(!should_prefer_clipboard_image_over_text(
        r"C:\Temp\WeChat_123.png",
        false
    ));
    assert!(!should_prefer_clipboard_image_over_text("   ", false));
}

#[cfg(windows)]
#[test]
fn virtual_clipboard_single_png_file_exposes_png_and_dib_for_electron_paste() {
    use nndesk_infrastructure::{
        VirtualFileChunkSource, VirtualFileDescriptor, VirtualFileError,
        platform::win_virtual_file_drop::create_virtual_file_clipboard_data_object,
    };
    use windows::{
        Win32::{
            Foundation::S_OK,
            System::{
                Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL},
                Memory::{GlobalLock, GlobalSize, GlobalUnlock},
                Ole::{CF_DIB, ReleaseStgMedium},
            },
        },
        core::PCWSTR,
    };

    struct MemSource(Vec<u8>);
    impl VirtualFileChunkSource for MemSource {
        fn read_chunk(
            &self,
            _file_index: usize,
            offset: u64,
            max_len: usize,
        ) -> Result<Vec<u8>, VirtualFileError> {
            let start = offset as usize;
            if start >= self.0.len() {
                return Ok(Vec::new());
            }
            let end = (start + max_len).min(self.0.len());
            Ok(self.0[start..end].to_vec())
        }

        fn cancel(&self, _file_index: usize) {}
    }

    let png = sample_png_bytes();
    let desc = VirtualFileDescriptor::new("shot.png", png.len() as u64).expect("desc");
    let obj = create_virtual_file_clipboard_data_object(vec![desc], Arc::new(MemSource(png.clone())))
        .expect("create clipboard data object");

    let wide: Vec<u16> = "PNG\0".encode_utf16().collect();
    let cf_png =
        unsafe { windows::Win32::System::DataExchange::RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) }
            as u16;
    assert_ne!(cf_png, 0);

    let fmt_png = FORMATETC {
        cfFormat: cf_png,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    assert_eq!(unsafe { obj.QueryGetData(&fmt_png) }, S_OK);
    let mut med = unsafe { obj.GetData(&fmt_png) }.expect("GetData PNG");
    let hglobal = unsafe { med.u.hGlobal };
    let ptr = unsafe { GlobalLock(hglobal) }.cast::<u8>();
    let len = unsafe { GlobalSize(hglobal) };
    let read_png = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
    unsafe {
        let _ = GlobalUnlock(hglobal);
        ReleaseStgMedium(&mut med);
    }
    assert_eq!(read_png, png);

    let fmt_dib = FORMATETC {
        cfFormat: CF_DIB.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    assert_eq!(unsafe { obj.QueryGetData(&fmt_dib) }, S_OK);
    let mut med_dib = unsafe { obj.GetData(&fmt_dib) }.expect("GetData CF_DIB");
    let h_dib = unsafe { med_dib.u.hGlobal };
    assert!(unsafe { GlobalSize(h_dib) } >= 40 + 16);
    unsafe {
        ReleaseStgMedium(&mut med_dib);
    }
}

#[test]
fn trim_png_trailing_bytes_strips_win32_hglobal_zero_padding() {
    let png = sample_png_bytes();
    let mut padded = png.clone();
    padded.extend_from_slice(&[0u8; 32]);
    let trimmed = nndesk_infrastructure::platform::clipboard::trim_png_trailing_bytes(&padded);
    assert_eq!(trimmed, png.as_slice());

    // 非 PNG 字节保持原样透传
    let raw = b"not-a-png-stream";
    assert_eq!(
        nndesk_infrastructure::platform::clipboard::trim_png_trailing_bytes(raw),
        raw
    );
}

#[tokio::test]
async fn remote_image_write_marks_own_sequence_and_skips_redundant_identical_rewrite() {
    let backend = Arc::new(SlowImageBackend {
        inner: MemoryClipboardBackend::new(),
        delay: Duration::ZERO,
        decoded_writes: AtomicUsize::new(0),
    });
    backend.inner.simulate_change_sequence(101);
    let port = SystemClipboardPort::with_backend(Arc::clone(&backend) as Arc<dyn ClipboardBackend>);
    let png = sample_png_bytes();

    // 1. 首次写入落盘，登记自有远端写入序列号 101
    port.write(&ClipboardPayload::ImagePng(png.clone()))
        .await
        .expect("first write png");
    assert_eq!(backend.decoded_writes.load(Ordering::SeqCst), 1);
    assert!(port.is_own_remote_write_sequence(Some(101)));
    assert!(!port.is_own_remote_write_sequence(Some(102)));

    // 2. 相同 PNG 再次到达且系统序列号仍停留在 101 -> O(1) 幂等跳过，不再重复解码与落盘
    port.write(&ClipboardPayload::ImagePng(png.clone()))
        .await
        .expect("duplicate write png");
    assert_eq!(backend.decoded_writes.load(Ordering::SeqCst), 1);

    // 3. 系统剪贴板被本机其他应用改写（序列号变为 102）后，相同 PNG 必须重新落盘
    backend.inner.simulate_change_sequence(102);
    port.write(&ClipboardPayload::ImagePng(png))
        .await
        .expect("rewrite after sequence moved");
    assert_eq!(backend.decoded_writes.load(Ordering::SeqCst), 2);
    assert!(port.is_own_remote_write_sequence(Some(102)));
}
