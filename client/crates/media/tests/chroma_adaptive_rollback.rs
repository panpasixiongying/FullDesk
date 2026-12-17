//! `[U11]` 自适应 4:4:4 色度切换失败回滚与本地能力门控回归测试：
//! 验证编码器不支持 4:4:4 或热重配失败时，配置与仲裁器状态必须完整回滚，且冷却期抑制高频重试。

use nndesk_application::{
    AppError,
    ports::media::{CapturedFrame, EncodedPacketMeta, EncoderConfig, VideoEncoder},
};
use nndesk_domain::{ChromaSubsampling, ColorDepth, VideoCodecKind};
use nndesk_uu_engine::chroma_adaptive::{AdaptiveChromaArbiter, FrameMotionSample};

struct Reject444Encoder {
    reconfigure_calls: usize,
}

impl VideoEncoder for Reject444Encoder {
    fn kind(&self) -> VideoCodecKind {
        VideoCodecKind::H264
    }

    fn is_hardware(&self) -> bool {
        true
    }

    fn supports_yuv444(&self) -> bool {
        true
    }

    fn reconfigure(&mut self, cfg: &EncoderConfig) -> Result<(), AppError> {
        self.reconfigure_calls += 1;
        if cfg.chroma == ChromaSubsampling::Yuv444 {
            return Err(AppError::Media(
                "mock encoder rejected YUV444 reconfigure".to_owned(),
            ));
        }
        Ok(())
    }

    fn request_keyframe(&mut self) {}

    fn encode(
        &mut self,
        _frame: &CapturedFrame,
        _out: &mut Vec<u8>,
    ) -> Result<EncodedPacketMeta, AppError> {
        unreachable!("not called in reconfigure rollback test")
    }
}

struct DefaultSoftwareEncoder;

impl VideoEncoder for DefaultSoftwareEncoder {
    fn kind(&self) -> VideoCodecKind {
        VideoCodecKind::H264
    }

    fn is_hardware(&self) -> bool {
        false
    }

    fn reconfigure(&mut self, _cfg: &EncoderConfig) -> Result<(), AppError> {
        Ok(())
    }

    fn request_keyframe(&mut self) {}

    fn encode(
        &mut self,
        _frame: &CapturedFrame,
        _out: &mut Vec<u8>,
    ) -> Result<EncodedPacketMeta, AppError> {
        unreachable!()
    }
}

#[test]
fn video_encoder_default_supports_yuv444_is_false_for_local_gate() {
    let enc = DefaultSoftwareEncoder;
    assert!(
        !enc.supports_yuv444(),
        "未显式声明支持 4:4:4 的编码器默认不得进入自适应 4:4:4 升级路径"
    );
}

#[test]
fn chroma_arbiter_rollback_restores_previous_chroma_and_respects_cooldown() {
    let mut arbiter = AdaptiveChromaArbiter::new(true, ChromaSubsampling::Yuv420, 6);
    let mut encoder = Reject444Encoder {
        reconfigure_calls: 0,
    };
    let mut active_cfg = EncoderConfig {
        width: 1920,
        height: 1080,
        target_fps: 60,
        bitrate_kbps: 12_000,
        chroma: ChromaSubsampling::Yuv420,
        color_depth: ColorDepth::Bit8,
        intra_refresh: false,
    };

    let calm = FrameMotionSample {
        dirty_area_ratio: 0.02,
        current_fps: 60.0,
        encode_ms: 3.0,
        congested: false,
        peer_supports_444: true,
    };

    // 连续 4 秒静态画面触发升级建议 4:2:0 -> 4:4:4
    let mut switched = None;
    for sec in 1..=4 {
        switched = arbiter.observe(sec, calm);
    }
    assert_eq!(switched, Some(ChromaSubsampling::Yuv444));

    // 事务式尝试重配：失败后不提交 active_cfg 并回滚 arbiter 至 Yuv420
    let prev_chroma = active_cfg.chroma;
    let mut candidate = active_cfg.clone();
    candidate.chroma = switched.unwrap();
    if encoder.reconfigure(&candidate).is_ok() {
        active_cfg = candidate;
    } else {
        arbiter.rollback_to(prev_chroma);
    }

    assert_eq!(encoder.reconfigure_calls, 1);
    assert_eq!(active_cfg.chroma, ChromaSubsampling::Yuv420);
    assert_eq!(arbiter.current(), ChromaSubsampling::Yuv420);

    // 冷却期（6 秒）内不得立即再次触发升级抖动
    assert_eq!(arbiter.observe(5, calm), None);
    assert_eq!(arbiter.observe(6, calm), None);
    assert_eq!(arbiter.observe(7, calm), None);
}
