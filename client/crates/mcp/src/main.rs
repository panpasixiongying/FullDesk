//! `nndesk-mcp` stdio JSON-RPC 2.0 MCP Gateway 命令行入口（可直接接入 Antigravity / Claude Code / Cursor）。
//!
//! 自动通过本地回环认证 IPC 桥连接运行中的 `nndesk-desktop` 或 `nndesk-host`；
//! 桌面/宿主端未启动时安全降级为离线只读模式并显式上报 `bridge_connected: false`。

use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
    sync::Arc,
    time::Instant,
};

use nndesk_mcp::{bridge_client::IpcBridgeHost, protocol::McpAdapterEngine};

fn default_nndesk_data_dir() -> PathBuf {
    if let Some(root) = std::env::var_os("NNDESK_CONFIG_ROOT").filter(|v| !v.is_empty()) {
        return PathBuf::from(root);
    }
    // 必须与 `nndesk-infrastructure::DataDirLayout::resolve_default()` 保持一致：
    // 正式版为 `~/.nndesk`，调试版为 `~/.nndesk-dev`。此前使用 %LOCALAPPDATA%\nnDesk
    // 会导致 nndesk-mcp 永远读不到桌面/宿主写入的 mcp-bridge.json。
    let folder = if cfg!(debug_assertions) {
        ".nndesk-dev"
    } else {
        ".nndesk"
    };
    #[cfg(windows)]
    if let Some(home) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(folder);
    }
    #[cfg(not(windows))]
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(folder);
    }
    std::env::temp_dir().join("nndesk-mcp")
}

fn main() {
    let data_dir = default_nndesk_data_dir();
    let engine = McpAdapterEngine::new(Arc::new(IpcBridgeHost::new(data_dir)));

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = engine.handle_raw_request(trimmed, Instant::now());
        if writeln!(stdout, "{resp}").is_err() || stdout.flush().is_err() {
            break;
        }
    }
}
