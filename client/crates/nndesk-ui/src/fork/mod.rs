//! Fork UI 扩展层：通过 `ForkUiBridge`（子桥接）与 `ForkConsoleState`（子状态）
//! 将图文教程工作室等扩展能力与上游 `UiAppBridge` / `MainConsoleView` 解耦，保持极薄 Seam。
//!
//! @author kongweiguang

pub mod brand_icon_picker;
pub mod bridge;
pub mod state;

pub use bridge::ForkUiBridge;
pub use state::{ForkConsoleState, TutorialAnnotateTool};
