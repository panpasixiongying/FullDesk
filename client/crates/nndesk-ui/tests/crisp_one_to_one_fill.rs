//! 「1:1 满窗（默认护眼锐利）」几何对齐、向下取偶净空分辨率与 1:1 边缘随动（Edge-Pan）集成测试。

use nndesk_ui::{
    BannerTone, ScaleMode, ViewportGeometry, advance_edge_pan_scroll,
    compute_crisp_window_resolution_target, compute_edge_pan_scroll,
    compute_edge_pan_scroll_with_lock,
    session::{
        display_resolution_already_matches, resolve_crisp_fill_display_mode_ack_banner,
    },
};

#[test]
fn crisp_one_to_one_fill_is_default_and_locks_exact_pixels_without_clipping_taskbar() {
    assert_eq!(ScaleMode::default(), ScaleMode::CrispOneToOneFill);

    // 1. 窗口画布 1920×996（已扣除本地任务栏+顶栏），虚拟屏同步至 1920×996 -> 严格 1:1 物理像素逐点对齐
    let exact = ViewportGeometry::new_with_scale_factor(
        1920.0,
        996.0,
        1920,
        996,
        ScaleMode::CrispOneToOneFill,
        1.0,
    );
    assert!(exact.is_pixel_exact_one_to_one());
    assert_eq!(exact.image_bounds(), (0.0, 0.0, 1920.0, 996.0));

    // 2. 125% DPI 高分屏：逻辑画布 1536×797 -> 物理像素 1920×996.25 -> 向下取偶目标 1920×996（绝不超出画布）
    let target = compute_crisp_window_resolution_target(1536.0, 797.0, 1.25, None)
        .expect("应计算出偶数净空分辨率");
    assert_eq!(target, (1920, 996));
    let hidpi_exact = ViewportGeometry::new_with_scale_factor(
        1536.0,
        797.0,
        target.0,
        target.1,
        ScaleMode::CrispOneToOneFill,
        1.25,
    );
    assert!(hidpi_exact.is_pixel_exact_one_to_one());
    let (ox, oy, w, h) = hidpi_exact.image_bounds();
    assert!((w * 1.25 - 1920.0).abs() <= 0.1);
    assert!((h * 1.25 - 996.0).abs() <= 0.1);
    assert!(ox >= 0.0 && oy >= 0.0);

    // 3. 兜底档位（如 1600×900 放入 1920×996 画布）：依然严格 1:1 居中逐像素渲染，绝不拉伸模糊
    let smaller = ViewportGeometry::new_with_scale_factor(
        1920.0,
        996.0,
        1600,
        900,
        ScaleMode::CrispOneToOneFill,
        1.0,
    );
    assert!(smaller.is_pixel_exact_one_to_one());
    assert_eq!(smaller.image_bounds(), (160.0, 48.0, 1600.0, 900.0));

    // 4. 若远端是锁定 1920×1080 的物理屏放入 1920×996 画布：自动等比完整显示，绝不裁切状态栏
    let fallback_fit = ViewportGeometry::new_with_scale_factor(
        1920.0,
        996.0,
        1920,
        1080,
        ScaleMode::CrispOneToOneFill,
        1.0,
    );
    let (_, _, fw, fh) = fallback_fit.image_bounds();
    assert!(fw <= 1920.01 && fh <= 996.01, "不能裁切底部状态栏");
}

#[test]
fn native_one_to_one_edge_pan_reveals_taskbar_and_holds_steady() {
    // 远端 1920×1080 在 1920×996 画布中底部溢出 84px（正好是远端任务栏高度）
    let mut scroll = (0.0, 0.0);

    // 鼠标在中间工作区不动 -> 保持顶部对齐 0
    scroll = compute_edge_pan_scroll(1920.0, 996.0, 1920, 1080, 1.0, (960.0, 500.0), scroll);
    assert_eq!(scroll, (0.0, 0.0));

    // 鼠标滑到画布最底边 -> 平滑露出全部 84px 远端任务栏
    scroll = compute_edge_pan_scroll(1920.0, 996.0, 1920, 1080, 1.0, (960.0, 996.0), scroll);
    assert!((scroll.1 - 84.0).abs() < 0.5);

    // 鼠标在任务栏高度内微调点击（如 940px） -> 稳态锁定 84px 不跳动
    scroll = compute_edge_pan_scroll(1920.0, 996.0, 1920, 1080, 1.0, (960.0, 940.0), scroll);
    assert!((scroll.1 - 84.0).abs() < 0.5);

    // 鼠标回到上半屏编辑区 -> 自然复位露出顶部标题栏
    scroll = compute_edge_pan_scroll(1920.0, 996.0, 1920, 1080, 1.0, (960.0, 300.0), scroll);
    assert_eq!(scroll.1, 0.0);
}

#[test]
fn edge_pan_animation_eases_monotonically_without_overshoot() {
    let target = (0.0, 84.0);
    let mut scroll = (0.0, 0.0);
    let mut previous = 0.0;
    for _ in 0..30 {
        scroll = advance_edge_pan_scroll(scroll, target, 0.32);
        assert!(scroll.1 >= previous, "边缘随动不应回退");
        assert!(scroll.1 <= target.1, "边缘随动不应越过目标");
        previous = scroll.1;
    }
    assert!((scroll.1 - target.1).abs() < 0.5, "30 帧后应收敛到目标");
    assert!(previous > 60.0, "动画应逐帧推进而不是一帧跳满");
}

#[test]
fn locked_native_viewport_ignores_edge_pan_at_all_edges() {
    let locked_pos = (120.0, 42.0);
    for pointer in [
        (0.0, 0.0),
        (1920.0, 996.0),
        (1918.0, 500.0),
        (960.0, 995.0),
        (10.0, 10.0),
    ] {
        let next = compute_edge_pan_scroll_with_lock(
            1920.0, 996.0, 2560, 1440, 1.0, pointer, locked_pos, true,
        );
        assert_eq!(next, locked_pos, "固定视口开启后鼠标移动至任意边缘都不得改变偏移");
    }
    let unlocked = compute_edge_pan_scroll_with_lock(
        1920.0, 996.0, 1920, 1080, 1.0, (960.0, 996.0), (0.0, 0.0), false,
    );
    assert!((unlocked.1 - 84.0).abs() < 0.5, "关闭固定视口时应恢复边缘随动");
}

#[test]
fn crisp_fill_skips_matching_resolution_and_degrades_best_effort_reject_to_info() {
    assert!(display_resolution_already_matches(
        Some((1920, 996)),
        (1920, 996)
    ));
    assert!(display_resolution_already_matches(
        Some((1920, 998)),
        (1920, 996)
    ));
    assert!(!display_resolution_already_matches(
        Some((1920, 1080)),
        (1920, 996)
    ));
    assert!(!display_resolution_already_matches(None, (1920, 996)));

    // 1:1 满窗尽力而为同步被远端拒绝时：降级为温和 Info 提示，绝不弹红条错误
    let (tone, msg) = resolve_crisp_fill_display_mode_ack_banner(
        false,
        true,
        true,
        BannerTone::Error,
        "切换远端分辨率失败：当前虚拟显示器不支持".to_owned(),
    );
    assert_eq!(tone, BannerTone::Info);
    assert!(msg.contains("1:1 满窗") && !msg.contains("失败"));

    // 显式选择分辨率失败时（was_best_effort = false）：保留真实红色错误提示
    let (explicit_tone, explicit_msg) = resolve_crisp_fill_display_mode_ack_banner(
        false,
        false,
        true,
        BannerTone::Error,
        "切换远端分辨率失败：物理屏不支持".to_owned(),
    );
    assert_eq!(explicit_tone, BannerTone::Error);
    assert!(explicit_msg.contains("切换远端分辨率失败"));
}
