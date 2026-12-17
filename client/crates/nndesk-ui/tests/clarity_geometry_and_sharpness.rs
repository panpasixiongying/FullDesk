//! 1:1 绝对物理像素坐标吸附、`1:1 满窗` 非逐像素回退判定与 CAS 锐化档位模型回归测试。

use nndesk_domain::SharpnessMode;
use nndesk_ui::session::video_canvas::{ScaleMode, ViewportGeometry};

#[test]
fn absolute_window_bounds_snap_to_integer_physical_pixels_under_fractional_dpi() {
    for &sf in &[1.25f32, 1.5, 1.75] {
        // 模拟 36px 逻辑顶栏（1.25x = 45px, 1.5x = 54px, 1.75x = 63px）叠加非整数分屏偏移 0.3px
        let canvas_ox = 0.3f32;
        let canvas_oy = 36.3f32;
        let geo = ViewportGeometry::new_with_scale_factor(
            1600.0,
            1000.0,
            1920,
            1080,
            ScaleMode::NativeOneToOne,
            sf,
        )
        .with_native_scroll((17.4, 23.7));

        let (abs_x, abs_y, abs_w, abs_h) = geo.window_aligned_image_bounds(canvas_ox, canvas_oy);
        let phys_x = abs_x * sf;
        let phys_y = abs_y * sf;
        let phys_w = abs_w * sf;
        let phys_h = abs_h * sf;

        assert!(
            (phys_x - phys_x.round()).abs() < 1e-3,
            "sf={sf}: phys_x={phys_x} 未对齐整数物理像素"
        );
        assert!(
            (phys_y - phys_y.round()).abs() < 1e-3,
            "sf={sf}: phys_y={phys_y} 未对齐整数物理像素"
        );
        assert!((phys_w - 1920.0).abs() < 1e-2);
        assert!((phys_h - 1080.0).abs() < 1e-2);
    }
}

#[test]
fn crisp_fill_detects_non_pixel_exact_fallback_honestly() {
    // 1920×1080 @ 1.0x 在 1920×1080 画布内：严格 1:1，无回退
    let exact = ViewportGeometry::new_with_scale_factor(
        1920.0,
        1080.0,
        1920,
        1080,
        ScaleMode::CrispOneToOneFill,
        1.0,
    );
    assert!(exact.is_pixel_exact_one_to_one());
    assert!(!exact.is_crisp_fill_fallback_to_fit(ScaleMode::CrispOneToOneFill));

    // 3840×2160 @ 1.0x 挤入 1920×1080 画布：退回 Fit，必须如实识别为非逐像素回退
    let fallback = ViewportGeometry::new_with_scale_factor(
        1920.0,
        1080.0,
        3840,
        2160,
        ScaleMode::CrispOneToOneFill,
        1.0,
    );
    assert!(!fallback.is_pixel_exact_one_to_one());
    assert!(fallback.is_crisp_fill_fallback_to_fit(ScaleMode::CrispOneToOneFill));
}

#[test]
fn sharpness_mode_roundtrip_and_strengths() {
    for mode in [SharpnessMode::Off, SharpnessMode::Subtle, SharpnessMode::Crisp] {
        assert_eq!(SharpnessMode::from_u8(mode.as_u8()), mode);
        assert!(!mode.label().is_empty());
    }
    assert_eq!(SharpnessMode::from_u8(99), SharpnessMode::Off);
    assert_eq!(SharpnessMode::Off.cas_strength(), 0.0);
    assert!(SharpnessMode::Subtle.cas_strength() < SharpnessMode::Crisp.cas_strength());
}
