//! 宣传片级跟鼠平滑放大 MP4 录屏引擎与零依赖 ISO-BMFF H.264 封装子模块。
//!
//! @author kongweiguang

#[cfg(feature = "desktop")]
pub mod aac_audio;
#[cfg(feature = "desktop")]
pub mod live_hud;
pub mod mp4_muxer;
#[cfg(feature = "desktop")]
pub mod screen_recorder;
#[cfg(feature = "desktop")]
pub mod timeline_rerender;
pub mod viewport_render;

pub use mp4_muxer::{AAC_LC_48K_STEREO_ASC, MP4_TIMESCALE, Mp4FinalizeStats, Mp4H264Writer};
pub use viewport_render::{
    PromoFrameRect, overlay_click_ripples_bgra, overlay_click_ripples_in_rect_bgra,
    overlay_vector_cursor_bgra, render_clamped_viewport_bgra, render_promo_framed_viewport_bgra,
};

#[cfg(feature = "desktop")]
pub use screen_recorder::{AutoZoomScreenRecorder, VideoRecorderLiveStats};
#[cfg(feature = "desktop")]
pub use timeline_rerender::rerender_mp4_with_timeline;
