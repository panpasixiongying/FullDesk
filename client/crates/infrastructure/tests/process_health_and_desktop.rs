//! 进程句柄健康采样与 Windows 输入桌面同步零句柄泄漏集成测试。

use nndesk_infrastructure::{sample_process_health, sample_process_health_with_breakdown};

#[test]
fn process_health_sampler_reports_nonzero_handles_and_compact_tag() {
    let snap = sample_process_health_with_breakdown(5);
    let tag = snap.compact_telemetry_tag();
    assert!(tag.contains("hdl="));
    assert!(tag.contains("mem="));
    #[cfg(windows)]
    {
        assert!(
            snap.handle_count > 0,
            "Windows 进程句柄采样应返回大于 0 的真实句柄总数"
        );
        assert!(
            !snap.top_handle_types.is_empty(),
            "Top-5 句柄对象类型分解应返回非空类型分布"
        );
        let before = sample_process_health().handle_count;
        for _ in 0..20 {
            let _ = sample_process_health_with_breakdown(5);
        }
        let after = sample_process_health().handle_count;
        let delta = i64::from(after) - i64::from(before);
        assert!(
            delta <= 4,
            "进程句柄采样与类型分解自身不得泄漏句柄（before={before}, after={after}, delta={delta}）"
        );
    }
}

#[cfg(windows)]
#[test]
fn repeated_sync_active_input_desktop_does_not_leak_hdesk_handles() {
    use nndesk_infrastructure::sync_current_thread_to_active_input_desktop_with_name;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn GetProcessHandleCount(
            h_process: *mut std::ffi::c_void,
            pdw_handle_count: *mut u32,
        ) -> i32;
    }
    let count_handles = || -> u32 {
        let mut n = 0u32;
        unsafe {
            let _ = GetProcessHandleCount(GetCurrentProcess(), &mut n);
        }
        n
    };

    let worker = std::thread::spawn(move || {
        let _ = sync_current_thread_to_active_input_desktop_with_name();
        let before = count_handles();
        for _ in 0..200 {
            let _ = sync_current_thread_to_active_input_desktop_with_name();
        }
        let after = count_handles();
        (before, after)
    });
    let (before, after) = worker.join().expect("desktop sync thread joined");
    let delta = i64::from(after) - i64::from(before);
    assert!(
        delta <= 8,
        "重复调用 200 次 sync_current_thread_to_active_input_desktop 不应泄漏 HDESK 句柄（before={before}, after={after}, delta={delta}）"
    );
}
