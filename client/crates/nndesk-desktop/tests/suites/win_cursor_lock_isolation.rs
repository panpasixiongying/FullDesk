//! 会话窗口按 `HWND` 隔离隐藏光标槽位、Windows 原生硬件 `HCURSOR` 生命周期与幂等释放回归测试（外置挂载至 `win_cursor_lock.rs`）。

use super::*;

#[cfg(windows)]
fn set_and_query_slot_hide_cursor(hwnd_a: isize, hwnd_b: isize) -> (bool, bool, bool) {
    let cb: RawMouseDeltaCallback = Arc::new(|_, _| {});
    {
        let mut guard = win32_raw::slots().lock().unwrap_or_else(|p| p.into_inner());
        guard.insert(hwnd_a, Arc::new(win32_raw::Win32RawSlot::new(Arc::clone(&cb))));
        guard.insert(hwnd_b, Arc::new(win32_raw::Win32RawSlot::new(cb)));
    }
    win32_raw::set_cursor_hidden_for_hwnd(hwnd_a, true);
    let (a_hidden, b_hidden) = {
        let guard = win32_raw::slots().lock().unwrap_or_else(|p| p.into_inner());
        (
            guard
                .get(&hwnd_a)
                .is_some_and(|s| s.hide_cursor.load(Ordering::Acquire)),
            guard
                .get(&hwnd_b)
                .is_some_and(|s| s.hide_cursor.load(Ordering::Acquire)),
        )
    };
    win32_raw::set_cursor_hidden_for_hwnd(hwnd_a, false);
    let a_after_clear = win32_raw::slots()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&hwnd_a)
        .is_some_and(|s| s.hide_cursor.load(Ordering::Acquire));
    win32_raw::unregister_slot(hwnd_a);
    win32_raw::unregister_slot(hwnd_b);
    (a_hidden, b_hidden, a_after_clear)
}

#[test]
fn pointer_lock_handle_per_window_cursor_hide_is_isolated_and_idempotent() {
    let handle = new_pointer_lock_handle();
    handle.set_window_cursor_hidden(true);
    handle.set_window_cursor_hidden(false);
    release_stray_cursor_lock_and_restore_cursor();

    #[cfg(windows)]
    {
        let (a_hidden, b_hidden, a_after_clear) =
            set_and_query_slot_hide_cursor(0x7001_0001, 0x7001_0002);
        assert!(a_hidden, "会话窗口 A 启用隐藏后仅应标记自身槽位");
        assert!(!b_hidden, "会话窗口 A 隐藏光标绝不能污染窗口 B 或主控主界面");
        assert!(!a_after_clear, "恢复隐藏后会话窗口 A 槽位必须立刻清零");
    }
}

#[cfg(windows)]
#[test]
fn native_win32_hcursor_creation_dedup_and_cleanup_work() {
    let hwnd = 0x7002_0001isize;
    let cb: RawMouseDeltaCallback = Arc::new(|_, _| {});
    win32_raw::slots()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(hwnd, Arc::new(win32_raw::Win32RawSlot::new(cb)));

    let shape = nndesk_application::CursorShapeUpdate {
        shape_id: 42,
        visible: true,
        width: 16,
        height: 16,
        hotspot_x: 2,
        hotspot_y: 3,
        rgba_pixels: vec![255u8; 16 * 16 * 4],
    };
    win32_raw::set_native_cursor_shape_for_hwnd(hwnd, Some(&shape));
    let first_hcur = win32_raw::slots()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&hwnd)
        .map(|s| s.native_hcursor.load(Ordering::Acquire))
        .unwrap_or(0);
    assert_ne!(first_hcur, 0, "有效 RGBA32 光标必须成功创建原生 Win32 HCURSOR");

    // 相同 shape_id + hotspot 必须命中去重缓存，不得重复创建新句柄
    win32_raw::set_native_cursor_shape_for_hwnd(hwnd, Some(&shape));
    let same_hcur = win32_raw::slots()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&hwnd)
        .map(|s| s.native_hcursor.load(Ordering::Acquire))
        .unwrap_or(0);
    assert_eq!(same_hcur, first_hcur);

    // 清空后必须销毁句柄归零
    win32_raw::set_native_cursor_shape_for_hwnd(hwnd, None);
    let cleared = win32_raw::slots()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&hwnd)
        .map(|s| s.native_hcursor.load(Ordering::Acquire))
        .unwrap_or(-1);
    assert_eq!(cleared, 0);
    win32_raw::unregister_slot(hwnd);
}
