//! Windows 绝对定位与按键的共用派发前核验。
//!
//! @author kongweiguang

use super::*;
use crate::input::cached_topology_matches_virtual_desktop;

/// 抬起携带本注入器的按下账本，避免对被拦截的按下补发孤立抬起。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PointerIntent {
    Move,
    Press,
    Release { held: bool },
}

/// 明确区分允许定位、仅原位释放与整条丢弃，便于无系统输入地验证热插拔竞态。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PointerPlan {
    Target(DesktopRect),
    ReleaseOnly,
    Skip,
}

pub(super) struct PointerProbe {
    at: Instant,
    bounds: VirtualDesktopBounds,
    verified: bool,
}

impl WinSendInputInjector {
    /// 按钮在系统派发前再核对实际监视器，防止刚拔掉同尺寸旧屏；
    /// 优先通过微秒级 Win32 GDI `EnumDisplayMonitors + GetMonitorInfoW` 完成实时拓扑核验，
    /// 彻底消除每次鼠标按下/抬起同步执行 `CreateDXGIFactory1` + `QueryDisplayConfig` 造成的点击卡顿与 GPU 锁竞争。
    pub(super) fn checked_pointer(
        &mut self,
        display_id: u16,
        intent: PointerIntent,
    ) -> (PointerPlan, VirtualDesktopBounds) {
        let bounds = query_virtual_desktop_bounds();
        let known_ids: Vec<(u16, String)> = self
            .topology
            .rects_map()
            .keys()
            .filter_map(|&id| {
                self.topology
                    .device_name(id)
                    .map(|name| (id, name.to_owned()))
            })
            .collect();
        let plan = self.plan_pointer(display_id, bounds, Instant::now(), intent, || {
            let displays = match enumerate_live_monitors_gdi(&known_ids) {
                Some(list) if !list.is_empty() => list,
                _ => crate::capture::win_dxgi_enum::enumerate_dxgi_displays()?,
            };
            if query_virtual_desktop_bounds() != bounds {
                return Err(AppError::Media("核验输入期间虚拟桌面边界已改变".into()));
            }
            Ok(displays)
        });
        if intent != PointerIntent::Move
            && let PointerPlan::Target(rect) = plan
            && !self
                .topology
                .device_name(display_id)
                .is_some_and(|name| live_target_matches(name, rect))
        {
            self.topology.needs_resync = true;
            self.last_probe = None;
            let rejected = if matches!(intent, PointerIntent::Release { held: true }) {
                PointerPlan::ReleaseOnly
            } else {
                PointerPlan::Skip
            };
            return (rejected, bounds);
        }
        (plan, bounds)
    }

    /// 移动复用快照前仍须逐次核验目标位置上的实际设备，按钮始终走完整枚举。
    pub fn plan_pointer(
        &mut self,
        display_id: u16,
        vdesk: VirtualDesktopBounds,
        now: Instant,
        intent: PointerIntent,
        enumerate: impl FnOnce() -> Result<Vec<DisplayInfo>, AppError>,
    ) -> PointerPlan {
        self.plan_pointer_with_probe(
            display_id,
            vdesk,
            now,
            intent,
            live_target_matches,
            enumerate,
        )
    }

    /// 将轻量的单屏检查与全量枚举分别注入，便于无系统输入地重放同边界替换设备的时序。
    pub fn plan_pointer_with_probe(
        &mut self,
        display_id: u16,
        vdesk: VirtualDesktopBounds,
        now: Instant,
        intent: PointerIntent,
        verify: impl Fn(&str, DesktopRect) -> bool,
        enumerate: impl FnOnce() -> Result<Vec<DisplayInfo>, AppError>,
    ) -> PointerPlan {
        if matches!(intent, PointerIntent::Release { held: false }) {
            return PointerPlan::Skip;
        }
        let rejected = if matches!(intent, PointerIntent::Release { .. }) {
            PointerPlan::ReleaseOnly
        } else {
            PointerPlan::Skip
        };
        if self.topology.ambiguous(display_id) {
            return rejected;
        }
        if intent == PointerIntent::Move
            && let Some(probe) = &self.last_probe
            && probe.bounds == vdesk
        {
            let fresh = now.saturating_duration_since(probe.at) < Duration::from_millis(250);
            if fresh && !probe.verified {
                return rejected;
            }
            if probe.verified {
                match self.topology.resolve_input_target(display_id, vdesk) {
                    Some(rect)
                        if self
                            .topology
                            .device_name(display_id)
                            .is_some_and(|name| verify(name, rect)) =>
                    {
                        return PointerPlan::Target(rect);
                    }
                    None if fresh => return rejected,
                    _ => {}
                }
            }
        }
        let verified = match enumerate() {
            Ok(displays) => {
                let rects = displays
                    .iter()
                    .map(|display| (display.id, DesktopRect::from_display(display)))
                    .collect();
                if cached_topology_matches_virtual_desktop(&rects, vdesk)
                    && rects.len() == displays.len()
                {
                    self.topology.reconcile_live_displays(&displays);
                    true
                } else {
                    false
                }
            }
            Err(error) => {
                tracing::debug!(%error, "无法核验定位输入目标");
                false
            }
        };
        let target = if verified {
            self.topology.resolve_input_target(display_id, vdesk)
        } else {
            None
        };
        let verified = verified
            && (intent != PointerIntent::Move
                || target.is_none_or(|rect| {
                    self.topology
                        .device_name(display_id)
                        .is_some_and(|name| verify(name, rect))
                }));
        self.topology.needs_resync |= !verified;
        self.last_probe = Some(PointerProbe {
            at: now,
            bounds: vdesk,
            verified,
        });
        if !verified {
            return rejected;
        }
        target.map_or(rejected, PointerPlan::Target)
    }
}

/// 复用同一坐标换算，将点击的定位和按钮交给同一次 SendInput，缩小两者之间的竞态窗口。
pub(super) fn absolute_move(
    rect: DesktopRect,
    bounds: VirtualDesktopBounds,
    x_norm: u16,
    y_norm: u16,
) -> INPUT {
    let (dx, dy) = map_normalized_to_virtual_desktop(rect, bounds, x_norm, y_norm);
    build_mouse_input(
        dx,
        dy,
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )
}

/// 无坐标的按下依赖系统光标位置，无法确认其属于目标屏时禁止点击。
pub(super) fn cursor_inside(rect: DesktopRect) -> bool {
    use windows::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }.is_ok()
        && (0..i64::from(rect.width)).contains(&(i64::from(point.x) - i64::from(rect.left)))
        && (0..i64::from(rect.height)).contains(&(i64::from(point.y) - i64::from(rect.top)))
}

/// 通过纯 GDI `EnumDisplayMonitors + GetMonitorInfoW` 微秒级枚举当前在线显示器拓扑，
/// 避免每次鼠标点击在输入热路径上同步执行 `CreateDXGIFactory1` / `QueryDisplayConfig` 导致卡顿或丢点。
fn enumerate_live_monitors_gdi(known_ids: &[(u16, String)]) -> Option<Vec<DisplayInfo>> {
    use windows::{
        Win32::{
            Foundation::{LPARAM, RECT},
            Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW},
            UI::WindowsAndMessaging::MONITORINFOF_PRIMARY,
        },
        core::BOOL,
    };

    struct RawMonitor {
        name: String,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        is_primary: bool,
    }

    unsafe extern "system" fn enum_proc(
        monitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let out = unsafe { &mut *(lparam.0 as *mut Vec<RawMonitor>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
            let rc = info.monitorInfo.rcMonitor;
            let width = rc.right.abs_diff(rc.left);
            let height = rc.bottom.abs_diff(rc.top);
            if width > 0 && height > 0 {
                let len = info
                    .szDevice
                    .iter()
                    .position(|&unit| unit == 0)
                    .unwrap_or(info.szDevice.len());
                let name = String::from_utf16_lossy(&info.szDevice[..len]);
                let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
                out.push(RawMonitor {
                    name,
                    x: rc.left,
                    y: rc.top,
                    width,
                    height,
                    is_primary,
                });
            }
        }
        BOOL(1)
    }

    let mut raw = Vec::<RawMonitor>::new();
    let ok = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(enum_proc),
            LPARAM((&mut raw as *mut Vec<RawMonitor>) as isize),
        )
    }
    .as_bool();
    if !ok || raw.is_empty() {
        return None;
    }

    let mut used_ids = std::collections::HashSet::<u16>::new();
    let mut next_free_id = known_ids
        .iter()
        .map(|(id, _)| id.saturating_add(1))
        .max()
        .unwrap_or(0);
    let mut displays = Vec::with_capacity(raw.len());
    for mon in raw {
        let id = known_ids
            .iter()
            .find(|(id, name)| name.eq_ignore_ascii_case(&mon.name) && !used_ids.contains(id))
            .map(|(id, _)| *id)
            .unwrap_or_else(|| {
                while used_ids.contains(&next_free_id) {
                    next_free_id = next_free_id.saturating_add(1);
                }
                let assigned = next_free_id;
                next_free_id = next_free_id.saturating_add(1);
                assigned
            });
        used_ids.insert(id);
        displays.push(DisplayInfo {
            id,
            name: mon.name,
            model_name: None,
            width: mon.width,
            height: mon.height,
            refresh_hz: 60,
            x: mon.x,
            y: mon.y,
            is_primary: mon.is_primary,
            is_virtual: false,
            scale_percent: 100,
            dpi_scale_percent: 100,
        });
    }
    Some(displays)
}
