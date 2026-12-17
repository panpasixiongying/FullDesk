//! Windows 本机桌面图文录制输入边沿监听器（左键/右键点击与白名单快捷键，自动忽略本进程控制台点击）。
//!
//! @author kongweiguang

use nndesk_application::ModifierFlags;
use nndesk_domain::TutorialRecordRegion;
use windows::Win32::{
    Foundation::POINT,
    System::Threading::GetCurrentProcessId,
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_CONTROL, VK_LBUTTON, VK_LWIN, VK_MENU, VK_RBUTTON, VK_RWIN,
            VK_TAB,
        },
        WindowsAndMessaging::{GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId},
    },
};

use super::{Action, StepSink, TutorialCaptureSource, shortcut_label};
use crate::{
    tutorial_recorder::{current_unix_ms, hit_test_ui_node},
    ui_accessibility::{capture_tutorial_snapshot, inspect_foreground_ui_tree},
};

const WATCHED_SHORTCUT_KEYS: [(i32, &str); 9] = [
    (0x53, "s"),
    (0x43, "c"),
    (0x56, "v"),
    (0x5A, "z"),
    (0x46, "f"),
    (0x52, "r"),
    (0x45, "e"),
    (0x44, "d"),
    (VK_TAB.0 as i32, "tab"),
];

#[derive(Default)]
pub(super) struct DesktopWatcher {
    prev_left: bool,
    prev_right: bool,
    prev_keys: [bool; WATCHED_SHORTCUT_KEYS.len()],
}

impl DesktopWatcher {
    /// 轮询一次本机前台输入状态，对鼠标左右键与白名单快捷键做上升沿检测并落盘步骤截图。
    pub(super) fn poll(
        &mut self,
        sink: &mut StepSink,
        region: Option<TutorialRecordRegion>,
    ) -> Result<(), String> {
        let left_down = key_down(VK_LBUTTON.0 as i32);
        let right_down = key_down(VK_RBUTTON.0 as i32);
        let left_edge = left_down && !self.prev_left;
        let right_edge = right_down && !self.prev_right;
        self.prev_left = left_down;
        self.prev_right = right_down;

        let modifiers = current_modifiers();
        let mut triggered_shortcut: Option<&'static str> = None;
        for (idx, &(vk, name)) in WATCHED_SHORTCUT_KEYS.iter().enumerate() {
            let down = key_down(vk);
            let edge = down && !self.prev_keys[idx];
            self.prev_keys[idx] = down;
            if edge && triggered_shortcut.is_none() {
                triggered_shortcut = shortcut_label(modifiers, name);
            }
        }

        let action = if left_edge {
            Action::Left
        } else if right_edge {
            Action::Right
        } else if let Some(label) = triggered_shortcut {
            Action::Shortcut(label)
        } else {
            return Ok(());
        };

        if foreground_belongs_to_current_process() {
            return Ok(());
        }

        let click_abs = match action {
            Action::Left | Action::Right => cursor_pos(),
            Action::Shortcut(_) => None,
        };
        if let (Some((x, y)), Some(r)) = (click_abs, region) {
            let inside = x >= r.x
                && y >= r.y
                && x < r.x.saturating_add(r.width as i32)
                && y < r.y.saturating_add(r.height as i32);
            if !inside {
                return Ok(());
            }
        }

        let (title, _, _, nodes) = inspect_foreground_ui_tree(48);
        let (elem_name, elem_role) = click_abs
            .and_then(|(x, y)| hit_test_ui_node(&nodes, x, y))
            .unwrap_or_else(|| (String::new(), String::new()));
        let snapshot = capture_tutorial_snapshot(region)?;
        let rel_point = click_abs.map(|(x, y)| region.map_or((x, y), |r| (x - r.x, y - r.y)));

        sink.record(
            TutorialCaptureSource::Desktop,
            action,
            current_unix_ms(),
            rel_point,
            (title, elem_name, elem_role),
            snapshot,
        );
        Ok(())
    }
}

fn key_down(vk: i32) -> bool {
    // SAFETY: `GetAsyncKeyState` 为只读虚拟键状态查询，无内存生命周期副作用。
    (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
}

fn current_modifiers() -> ModifierFlags {
    let mut bits = 0u8;
    if key_down(VK_CONTROL.0 as i32) {
        bits |= ModifierFlags::CTRL;
    }
    if key_down(VK_MENU.0 as i32) {
        bits |= ModifierFlags::ALT;
    }
    if key_down(VK_LWIN.0 as i32) || key_down(VK_RWIN.0 as i32) {
        bits |= ModifierFlags::META;
    }
    ModifierFlags(bits)
}

fn cursor_pos() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    // SAFETY: `pt` 为栈上有效可写结构体。
    unsafe { GetCursorPos(&mut pt) }.ok()?;
    Some((pt.x, pt.y))
}

fn foreground_belongs_to_current_process() -> bool {
    // SAFETY: `GetForegroundWindow` / `GetWindowThreadProcessId` / `GetCurrentProcessId` 均为只读 Win32 查询。
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid != 0 && pid == GetCurrentProcessId()
    }
}
