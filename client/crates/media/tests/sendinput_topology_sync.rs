//! 上游 v0.1.24 (24b5e72) SendInput 虚拟桌面边界对齐与防鼠标比例漂移回归测试。

use std::collections::HashMap;

use nndesk_media::input::{
    DesktopRect, VirtualDesktopBounds, cached_topology_matches_virtual_desktop,
    resolve_display_rect_aligned,
};

#[test]
fn topology_matches_virtual_desktop_for_single_and_dual_monitors() {
    let mut displays = HashMap::new();
    displays.insert(
        0,
        DesktopRect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        },
    );
    let matching_vdesk = VirtualDesktopBounds {
        left: 0,
        top: 0,
        width: 1920,
        height: 1080,
    };
    assert!(cached_topology_matches_virtual_desktop(
        &displays,
        matching_vdesk
    ));

    // 虚拟屏切换为 2560x1440 后旧缓存不再匹配
    let resized_vdesk = VirtualDesktopBounds {
        left: 0,
        top: 0,
        width: 2560,
        height: 1440,
    };
    assert!(!cached_topology_matches_virtual_desktop(
        &displays,
        resized_vdesk
    ));

    // 左侧负坐标双屏联合外接矩形校验
    displays.insert(
        1,
        DesktopRect {
            left: -1920,
            top: 0,
            width: 1920,
            height: 1080,
        },
    );
    let dual_vdesk = VirtualDesktopBounds {
        left: -1920,
        top: 0,
        width: 3840,
        height: 1080,
    };
    assert!(cached_topology_matches_virtual_desktop(
        &displays, dual_vdesk
    ));
}

#[test]
fn resolve_display_rect_aligned_does_not_stretch_known_single_monitor() {
    let mut displays = HashMap::new();
    displays.insert(
        0,
        DesktopRect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        },
    );
    let live_vdesk = VirtualDesktopBounds {
        left: 0,
        top: 0,
        width: 2560,
        height: 1360,
    };

    // 实时桌面已扩屏时，仅缓存了旧屏幕不能让该屏矩形被拉伸到整个虚拟桌面；
    // 新屏需等待完整拓扑同步后再参与定位，这里保持已知屏的原始矩形。
    let aligned = resolve_display_rect_aligned(&displays, Some(0), 0, live_vdesk);
    assert_eq!(
        aligned,
        DesktopRect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        }
    );
}

#[test]
fn resolve_display_rect_aligned_clamps_overflowing_multi_monitor_rect() {
    let mut displays = HashMap::new();
    displays.insert(
        0,
        DesktopRect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        },
    );
    displays.insert(
        1,
        DesktopRect {
            left: 1920,
            top: 0,
            width: 2560,
            height: 1440,
        },
    );
    let shrunk_vdesk = VirtualDesktopBounds {
        left: 0,
        top: 0,
        width: 3840,
        height: 1080,
    };

    let clamped = resolve_display_rect_aligned(&displays, Some(0), 1, shrunk_vdesk);
    assert_eq!(
        clamped,
        DesktopRect {
            left: 1920,
            top: 0,
            width: 1920,
            height: 1080,
        }
    );
}
