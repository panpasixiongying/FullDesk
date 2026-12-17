//! `[U11]` 4:4:4/4:2:0 动态色彩仲裁器与 EasyTier-lite 内网子网代理最长前缀匹配测试。

use std::net::Ipv4Addr;

use nndesk_domain::{ChromaSubsampling, DeviceId, Ipv4Cidr, SubnetProxyRoute, SubnetProxyRouter};
use nndesk_uu_engine::chroma_adaptive::{AdaptiveChromaArbiter, FrameMotionSample};

#[test]
fn u11_adaptive_chroma_promotes_text_to_444_and_drops_motion_to_420() {
    let mut arbiter = AdaptiveChromaArbiter::new(true, ChromaSubsampling::Yuv420, 6);
    let calm = FrameMotionSample {
        dirty_area_ratio: 0.04,
        current_fps: 60.0,
        encode_ms: 3.5,
        congested: false,
        peer_supports_444: true,
    };
    assert_eq!(arbiter.observe(1, calm), None);
    assert_eq!(arbiter.observe(2, calm), None);
    assert_eq!(arbiter.observe(3, calm), None);
    assert_eq!(arbiter.observe(4, calm), Some(ChromaSubsampling::Yuv444));
    assert_eq!(arbiter.current(), ChromaSubsampling::Yuv444);

    // 冷却期内即使突发高动态也不抖动切回
    let motion = FrameMotionSample {
        dirty_area_ratio: 0.80,
        current_fps: 120.0,
        encode_ms: 16.0,
        congested: false,
        peer_supports_444: true,
    };
    assert_eq!(arbiter.observe(6, motion), None);
    assert_eq!(arbiter.observe(7, motion), None);

    // 冷却期结束后立刻切回 4:2:0 保高帧率
    assert_eq!(arbiter.observe(11, motion), Some(ChromaSubsampling::Yuv420));
    assert_eq!(arbiter.current(), ChromaSubsampling::Yuv420);
}

#[test]
fn subnet_proxy_router_performs_longest_prefix_match() {
    let dev_broad = DeviceId::new();
    let dev_specific = DeviceId::new();
    let mut router = SubnetProxyRouter::default();
    router.upsert(SubnetProxyRoute::new(
        Ipv4Cidr::parse("10.10.5.99/16").expect("parse /16"),
        dev_broad,
        "HQ-VPC",
    ));
    router.upsert(SubnetProxyRoute::new(
        Ipv4Cidr::parse("10.10.2.1/24").expect("parse /24"),
        dev_specific,
        "DB-Subnet",
    ));

    assert_eq!(
        router
            .resolve(Ipv4Addr::new(10, 10, 2, 45))
            .map(|r| r.target_device_id),
        Some(dev_specific)
    );
    assert_eq!(
        router
            .resolve(Ipv4Addr::new(10, 10, 99, 1))
            .map(|r| r.target_device_id),
        Some(dev_broad)
    );
    assert!(router.resolve(Ipv4Addr::new(192, 168, 1, 10)).is_none());
}
