//! 虚拟屏「1:1 满窗」MttVDD 自定义窗口净空分辨率注入与最大容纳档位兜底测试。

use nndesk_infrastructure::platform::{
    DisplayModeCandidate, is_same_display_mode, render_mtt_vdd_settings_xml,
    select_largest_fitting_virtual_mode, select_virtual_fallback_mode,
};

#[test]
fn mtt_vdd_xml_places_requested_mode_first_with_60hz_fallback_and_presets() {
    let xml = render_mtt_vdd_settings_xml(1, None, Some((1920, 996, 120)));
    let first_res_start = xml.find("<resolution>").expect("应包含 resolution 节点");
    let first_res_end = xml[first_res_start..]
        .find("</resolution>")
        .map(|len| first_res_start + len)
        .expect("resolution 节点应完整闭合");
    let first_block = &xml[first_res_start..first_res_end];
    assert!(
        first_block.contains("<width>1920</width>")
            && first_block.contains("<height>996</height>")
            && first_block.contains("<refresh_rate>120</refresh_rate>"),
        "上游 5f3e357：请求模式必须位于索引 0 成为首选默认模式，实际首项为：{first_block}"
    );
    // 非 60Hz 时自动追加同分辨率 60Hz 保底项
    assert!(
        xml.contains(
            "<width>1920</width>\n      <height>996</height>\n      <refresh_rate>60</refresh_rate>"
        ),
        "非 60Hz 请求分辨率应自动附带 60Hz 保底模式"
    );
    assert!(xml.contains("<width>1920</width>\n      <height>1000</height>"));
    assert!(xml.contains("<width>2560</width>\n      <height>1360</height>"));
    assert!(xml.contains("<width>1600</width>\n      <height>900</height>"));
}

#[test]
fn largest_fitting_virtual_mode_picks_crisp_non_overflowing_resolution() {
    let modes = vec![
        DisplayModeCandidate {
            width: 2560,
            height: 1440,
            refresh_hz: 60,
            bits_per_pel: 32,
        },
        DisplayModeCandidate {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            bits_per_pel: 32,
        },
        DisplayModeCandidate {
            width: 1600,
            height: 900,
            refresh_hz: 60,
            bits_per_pel: 32,
        },
        DisplayModeCandidate {
            width: 1280,
            height: 720,
            refresh_hz: 60,
            bits_per_pel: 32,
        },
    ];

    // 1920×996 窗口画布下，1920×1080 会溢出裁切任务栏，兜底应自动挑选最大容纳档 1600×900
    let picked_1080p_win = select_largest_fitting_virtual_mode(&modes, 1920, 996, 60)
        .expect("应选出不超过画布的最大 1:1 模式");
    assert_eq!(
        (picked_1080p_win.width, picked_1080p_win.height),
        (1600, 900)
    );

    // 2560×1356 2K 窗口画布下，应选出 1920×1080
    let picked_2k_win =
        select_largest_fitting_virtual_mode(&modes, 2560, 1356, 60).expect("应选出 1920×1080");
    assert_eq!((picked_2k_win.width, picked_2k_win.height), (1920, 1080));
}

#[test]
fn virtual_fallback_mode_handles_small_window_and_same_mode_idempotency() {
    let modes = vec![
        DisplayModeCandidate {
            width: 2560,
            height: 1440,
            refresh_hz: 60,
            bits_per_pel: 32,
        },
        DisplayModeCandidate {
            width: 1600,
            height: 900,
            refresh_hz: 60,
            bits_per_pel: 32,
        },
        DisplayModeCandidate {
            width: 1280,
            height: 720,
            refresh_hz: 60,
            bits_per_pel: 32,
        },
    ];

    // 窗口比驱动最小档位更小（如 1100×680 < 1280×720）时，不报错而是兜底选出最小可用档位 1280×720
    let picked_small = select_virtual_fallback_mode(&modes, 1100, 680, 60)
        .expect("窗口小于最小虚拟屏档位时仍应返回最小可用档位");
    assert_eq!((picked_small.width, picked_small.height), (1280, 720));

    // 虚拟屏已处于最优 1:1 容纳档位 1600×900@60Hz 时，判定为同模式幂等成功，不再报错
    let picked_1080p = select_virtual_fallback_mode(&modes, 1920, 996, 60).expect("应选出 1600×900");
    assert_eq!((picked_1080p.width, picked_1080p.height), (1600, 900));
    assert!(is_same_display_mode(picked_1080p, 1600, 900, 60, 60));
    assert!(is_same_display_mode(picked_1080p, 1600, 900, 60, 120));
    assert!(!is_same_display_mode(picked_1080p, 1920, 1080, 60, 60));
}
