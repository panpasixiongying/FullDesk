//! 图文录制的输入来源、单录制有界队列与顺序落盘。
//!
//! @author kongweiguang

#[cfg(all(windows, feature = "desktop"))]
mod desktop;

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
};

use nndesk_application::{KeyState, ModifierFlags, MouseButton, NormalizedCoord, ReliableInputEvent, hid};
use nndesk_domain::{SessionId, TutorialActionKind, TutorialRecordRegion};

use super::{RecorderInner, TutorialRecorderService, append_captured_step_shared, current_unix_ms};

/// 明确区分工作室、单会话画布与由 AI 执行器主动提供的步骤。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TutorialCaptureSource {
    Desktop,
    Session(SessionId, Option<u16>),
    Agent,
}

#[derive(Default)]
pub(super) struct CaptureProgress {
    pub(super) steps: Arc<AtomicUsize>,
    warning: Mutex<Option<String>>,
}

impl CaptureProgress {
    /// 录制告警独立于文档锁，避免输入投递线程等候 PNG 编码或磁盘写入。
    pub(super) fn warn(&self, message: String) {
        *self.warning.lock().unwrap_or_else(|p| p.into_inner()) = Some(message);
    }

    /// 快照保留最近一次问题，供工作室在录制中、完成后都能提示。
    pub(super) fn warning(&self) -> Option<String> {
        self.warning.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

/// 快捷键白名单与本机监听共用，只生成动作说明，不记录普通键或输入文本。
fn shortcut_label(modifiers: ModifierFlags, key: &str) -> Option<&'static str> {
    match (modifiers.0, key) {
        (ModifierFlags::CTRL, "s") => Some("Ctrl+S"),
        (ModifierFlags::CTRL, "c") => Some("Ctrl+C"),
        (ModifierFlags::CTRL, "v") => Some("Ctrl+V"),
        (ModifierFlags::CTRL, "z") => Some("Ctrl+Z"),
        (ModifierFlags::CTRL, "f") => Some("Ctrl+F"),
        (ModifierFlags::META, "r") => Some("Win+R"),
        (ModifierFlags::META, "e") => Some("Win+E"),
        (ModifierFlags::META, "d") => Some("Win+D"),
        (ModifierFlags::ALT, "tab") => Some("Alt+Tab"),
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum Action {
    Left,
    Right,
    Shortcut(&'static str),
}

struct SessionInput {
    source: TutorialCaptureSource,
    action: Action,
    point: Option<NormalizedCoord>,
    timestamp_ms: u64,
}

type FrameEncoder = Box<dyn FnOnce() -> Result<(u32, u32, Vec<u8>), String> + Send>;

/// 只保留事件发生时已经渲染的帧句柄。发送失败或录制已结束时直接释放。
pub struct PendingSessionStep {
    input: SessionInput,
    queue: Weak<SyncSender<(SessionInput, FrameEncoder)>>,
    paused: Arc<AtomicBool>,
    progress: Arc<CaptureProgress>,
}

impl PendingSessionStep {
    /// 可靠输入发送成功才入队。编码闭包由录制线程执行，队满立即报告并释放帧引用。
    pub fn submit(self, encode: impl FnOnce() -> Result<(u32, u32, Vec<u8>), String> + Send + 'static) {
        if self.paused.load(Ordering::Acquire) {
            return;
        }
        if let Some(queue) = self.queue.upgrade() {
            match queue.try_send((self.input, Box::new(encode))) {
                Ok(()) => {}
                Err(mpsc::TrySendError::Full(_)) => self.progress.warn("操作过快，部分图文步骤未保存，请检查并补截。".to_owned()),
                Err(mpsc::TrySendError::Disconnected(_)) => self.progress.warn("图文录制线程已退出，请结束本次录制并重试。".to_owned()),
            }
        }
    }
}

impl TutorialRecorderService {
    /// 只有已开启录制、匹配所选会话及主副屏的画布操作才能申请帧快照。
    /// 窗口工具栏事件不进入可靠输入通道。窗口锁定时额外校验当前窗口矩形。
    pub fn prepare_session_step(
        &self,
        session: SessionId,
        secondary_display: Option<u16>,
        event: &ReliableInputEvent,
        window_region: impl FnOnce() -> Option<TutorialRecordRegion>,
    ) -> Option<PendingSessionStep> {
        let (action, point) = match *event {
            ReliableInputEvent::MouseButton { button, state: KeyState::Pressed, pos: Some(point), display_id }
                if secondary_display.is_none_or(|id| id == display_id) => {
                let action = match button {
                    MouseButton::Left => Action::Left,
                    MouseButton::Right => Action::Right,
                    _ => return None,
                };
                (action, Some(point))
            }
            ReliableInputEvent::Key { scancode, hid_usage, state: KeyState::Pressed, modifiers } => {
                let key = hid::hid_to_key_name(hid::resolve_hid_usage(scancode, hid_usage)?)?;
                (Action::Shortcut(shortcut_label(modifiers, key)?), None)
            }
            _ => return None,
        };
        // 启停过程中直接放弃此次候选步骤，不能让会话可靠输入泵等待录制线程排空。
        let guard = self.worker.try_lock().ok()?;
        let worker = guard.as_ref()?;
        if worker.paused.load(Ordering::Acquire) {
            return None;
        }
        let source = TutorialCaptureSource::Session(session, secondary_display);
        if worker.source == TutorialCaptureSource::Desktop {
            if worker.region.is_some() && window_region() != worker.region {
                return None;
            }
        } else if source != worker.source {
            return None;
        }
        Some(PendingSessionStep {
            input: SessionInput {source, action, point, timestamp_ms: current_unix_ms()},
            queue: Arc::downgrade(worker.queue.as_ref()?),
            paused: Arc::clone(&worker.paused),
            progress: Arc::clone(&worker.progress),
        })
    }
}

pub(super) struct CaptureWorker {
    source: TutorialCaptureSource,
    pub(super) region: Option<TutorialRecordRegion>,
    paused: Arc<AtomicBool>,
    progress: Arc<CaptureProgress>,
    queue: Option<Arc<SyncSender<(SessionInput, FrameEncoder)>>>,
    handle: Option<JoinHandle<()>>,
}

impl CaptureWorker {
    /// 每份教程独占一个接收端，最多暂存三帧，防止快速点击时逐帧复制或无限积压。
    pub(super) fn spawn(
        recorder: &TutorialRecorderService,
        source: TutorialCaptureSource,
        region: Option<TutorialRecordRegion>,
        progress: Arc<CaptureProgress>,
    ) -> Result<Option<Self>, String> {
        if source == TutorialCaptureSource::Agent {
            return Ok(None);
        }
        let local = source == TutorialCaptureSource::Desktop;
        let region = if local { region } else { None };
        let paused = Arc::new(AtomicBool::new(true));
        let (tx, rx) = mpsc::sync_channel(3);
        let sink = StepSink {
            inner: Arc::clone(&recorder.inner),
            root: recorder.root_dir.clone(),
            progress: Arc::clone(&progress),
            last_left: None,
            last_shortcut: None,
        };
        let pause_flag = Arc::clone(&paused);
        let handle = thread::Builder::new().name("nndesk-tutorial-recorder".into())
            .spawn(move || sink.run(rx, local, region, pause_flag))
            .map_err(|err| format!("图文步骤监听启动失败：{err}"))?;
        Ok(Some(Self {source, region, paused, progress, queue: Some(Arc::new(tx)), handle: Some(handle)}))
    }

    /// 暂停仅阻止新事件，已发送成功的步骤仍由队列按顺序保存。
    pub(super) fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }
}

impl Drop for CaptureWorker {
    /// 先停止接收，等已入队步骤落盘后才允许整理文档。迟到的旧会话票据不能进入下一份教程。
    fn drop(&mut self) {
        self.set_paused(true);
        drop(self.queue.take());
        if let Some(handle) = self.handle.take() && handle.join().is_err() {
            self.progress.warn("图文监听异常退出，请检查已保存的步骤。".to_owned());
        }
    }
}

struct StepSink {
    inner: Arc<Mutex<RecorderInner>>,
    root: PathBuf,
    progress: Arc<CaptureProgress>,
    last_left: Option<(TutorialCaptureSource, u64, i32, i32)>,
    last_shortcut: Option<(TutorialCaptureSource, u64, &'static str)>,
}

impl StepSink {
    /// 工作室模式轮询前台输入。指定会话与非 Windows 平台只等待画布事件，不读取本机键鼠。
    fn run(
        mut self,
        rx: Receiver<(SessionInput, FrameEncoder)>,
        local: bool,
        region: Option<TutorialRecordRegion>,
        paused: Arc<AtomicBool>,
    ) {
        #[cfg(all(windows, feature = "desktop"))]
        if local {
            let mut watcher = desktop::DesktopWatcher::default();
            loop {
                match rx.recv_timeout(std::time::Duration::from_millis(16)) {
                    Ok((input, frame)) => self.remote(input, frame),
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if paused.load(Ordering::Acquire) {
                            watcher = desktop::DesktopWatcher::default();
                        } else if let Err(err) = watcher.poll(&mut self, region) {
                            self.progress.warn(err);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        }
        #[cfg(not(all(windows, feature = "desktop")))]
        if local {
            let _ = (region, paused);
            self.progress.warn("当前平台仅支持自动记录远程画布操作，本机点击监听需要 Windows 桌面版。".to_owned());
        }
        for (input, frame) in rx {
            self.remote(input, frame);
        }
    }

    /// 在已呈现帧上还原点击像素，避免窗口缩放、留黑、DPI 与本机工具栏影响标注。
    fn remote(&mut self, input: SessionInput, frame: FrameEncoder) {
        let (width, height, png) = match frame() {
            Ok(frame) => frame,
            Err(err) => {
                self.progress.warn(err);
                return;
            }
        };
        let point = input.point.map(|pos| {
            let (x, y) = pos.to_pixel(width, height);
            (x as i32, y as i32)
        });
        let title = match input.source {
            TutorialCaptureSource::Session(_, Some(id)) => format!("远程桌面 · 显示屏 {}", u32::from(id) + 1),
            _ => "远程桌面".to_owned(),
        };
        self.record(input.source, input.action, input.timestamp_ms, point, (title, String::new(), String::new()), (width, height, png));
    }

    /// 使用触发时刻判定双击和快捷键重复，避免编码耗时改变事件语义或跨窗口合并。
    fn record(
        &mut self,
        source: TutorialCaptureSource,
        action: Action,
        now: u64,
        point: Option<(i32, i32)>,
        (title, name, role): (String, String, String),
        (width, height, png): (u32, u32, Vec<u8>),
    ) {
        let previous = self.last_left.take();
        let (kind, detail) = match action {
            Action::Right => (TutorialActionKind::RightClick, None),
            Action::Left => {
                let Some((x, y)) = point else { return };
                let is_double = previous.is_some_and(|(origin, when, px, py)| {
                    origin == source && now.saturating_sub(when) <= 420 && x.abs_diff(px) <= 12 && y.abs_diff(py) <= 12
                });
                if is_double {
                    (TutorialActionKind::DoubleClick, None)
                } else {
                    self.last_left = Some((source, now, x, y));
                    (TutorialActionKind::LeftClick, None)
                }
            }
            Action::Shortcut(key) => {
                if self.last_shortcut.is_some_and(|(origin, when, label)| origin == source && label == key && now.saturating_sub(when) < 350) {
                    return;
                }
                self.last_shortcut = Some((source, now, key));
                (TutorialActionKind::KeyShortcut, Some(key))
            }
        };
        if let Err(err) = append_captured_step_shared(&self.root, &self.inner, kind, title, name, role, detail, point, (width, height), Some(&png), now) {
            self.progress.warn(err);
        }
    }
}
