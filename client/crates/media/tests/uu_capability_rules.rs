//! `nndesk-media` × `[U9]` UU 硬件编解码规则黑名单集成测试。

use nndesk_domain::VideoCodecKind;
use nndesk_media::codec::probe::{CodecBackendKind, CodecDescriptor, CodecProbeReport};
use nndesk_protocol::CodecCapabilities;
use nndesk_uu_engine::media_guard::CapabilityRuleSet;

#[test]
fn probe_report_applies_uu_gpu_blacklist_and_amd_rate_guard() {
    let mut report = CodecProbeReport {
        encoders: vec![
            CodecDescriptor {
                codec: VideoCodecKind::Hevc,
                backend: CodecBackendKind::NvencNative,
                friendly_name: "NVENC HEVC".to_owned(),
                is_hardware: true,
                score: 1100,
            },
            CodecDescriptor {
                codec: VideoCodecKind::H264,
                backend: CodecBackendKind::OpenH264Software,
                friendly_name: "OpenH264".to_owned(),
                is_hardware: false,
                score: 200,
            },
        ],
        decoders: vec![CodecDescriptor {
            codec: VideoCodecKind::Hevc,
            backend: CodecBackendKind::D3d11vaNative,
            friendly_name: "D3D11VA HEVC".to_owned(),
            is_hardware: true,
            score: 950,
        }],
        capabilities: CodecCapabilities {
            supported_codecs: vec![
                VideoCodecKind::Hevc,
                VideoCodecKind::Av1,
                VideoCodecKind::H264,
            ],
            ..CodecCapabilities::default()
        },
        preprobed_format_support: None,
    };

    let rules = CapabilityRuleSet::default();
    let enforce_amd = report.apply_uu_capability_rules("AMD Radeon 780M Graphics", &rules);
    assert!(enforce_amd);
    assert!(
        report
            .capabilities
            .supported_codecs
            .contains(&VideoCodecKind::Hevc)
    );

    let enforce_gtx = report.apply_uu_capability_rules("NVIDIA GeForce GTX 960", &rules);
    assert!(!enforce_gtx);
    assert!(
        !report
            .capabilities
            .supported_codecs
            .contains(&VideoCodecKind::Hevc)
    );
    assert!(
        !report
            .capabilities
            .supported_codecs
            .contains(&VideoCodecKind::Av1)
    );
    assert!(report.best_encoder(VideoCodecKind::Hevc).is_none());
    assert!(report.best_encoder(VideoCodecKind::H264).is_some());
}
