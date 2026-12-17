//! Fork 应用层扩展聚合模块；集中放置与上游无关的配置与端口扩展。
//!
//! @author kongweiguang

pub mod settings;

pub use settings::{
    DEFAULT_DEV_LOG_HTTP_PORT, DevLogTargetMode, ForkSettings, derive_cloud_dev_log_sink_from_url,
    resolve_effective_dev_log_sink,
};
