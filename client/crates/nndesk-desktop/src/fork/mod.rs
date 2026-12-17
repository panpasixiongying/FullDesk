//! 桌面端 Fork 扩展模块（集中承载 `DesktopForkUiBridge` 与跟鼠 MP4/图文录制协同逻辑，收窄上游热点文件改动）。
//!
//! @author kongweiguang

pub mod ui_bridge;

pub use ui_bridge::{
    DesktopForkUiBridge, enumerate_visible_record_windows, start_tutorial_recording_with_video,
    stop_tutorial_and_video_recording,
};
