//! `nndesk-desktop` / `nndesk-host` 侧本地回环认证 MCP IPC 服务端。
//!
//! - 严格绑定 `127.0.0.1:0`，每次启动生成 256-bit 随机令牌并原子写出 `mcp-bridge.json`；
//! - 常量时间令牌比对，拒绝一切未认证或超长请求；
//! - 提供 `compute_dhash64_rgba` 与 `HumanPauseTracker`，支撑真实画面 `dhash64` 漂移检测与物理动鼠即时熔断。

use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use nndesk_domain::{
    MAX_MCP_IPC_LINE_BYTES, MCP_BRIDGE_FILE_NAME, McpBridgeDescriptor, McpBridgeOp,
    McpBridgeRequest, McpBridgeResponse, McpBridgeRole, McpControlLevel,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::oneshot,
    task::JoinHandle,
};
use tracing::{debug, info, warn};

/// 本地人工物理输入熔断与三态授权跟踪器：
/// - 任何本地键鼠操作立即将 `paused_by_human` 置位；
/// - `authorized_mode` 仅允许本地人工在桌面 UI 显式切换（`View` / `Background` / `Operate`）。
#[derive(Debug, Default)]
pub struct HumanPauseTracker {
    paused: AtomicBool,
    last_human_input_ms: AtomicU64,
    authorized_mode: AtomicU8,
}

impl HumanPauseTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 检测到本地物理鼠标/键盘输入时调用，立刻暂停 AI 操作。
    pub fn mark_human_input(&self) {
        self.paused.store(true, Ordering::SeqCst);
        self.last_human_input_ms
            .store(unix_epoch_ms(), Ordering::SeqCst);
    }

    /// 检测到会话内人类键鼠交互时调用：记录人工时间戳；若当前已授出 `Background` / `Operate` AI 权限，
    /// 立即触发「动鼠即停」熔断，防止人机抢鼠标。
    pub fn record_human_activity(&self) {
        self.last_human_input_ms
            .store(unix_epoch_ms(), Ordering::SeqCst);
        if self.authorized_mode() != McpControlLevel::View {
            self.paused.store(true, Ordering::SeqCst);
        }
    }

    /// 仅由本地人工在 UI 中显式解除暂停。
    pub fn human_resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
    }

    /// 仅由本地人工在 UI 中显式设置 MCP 最高授权等级。
    pub fn set_authorized_mode(&self, mode: McpControlLevel) {
        let code = match mode {
            McpControlLevel::View => 0,
            McpControlLevel::Background => 1,
            McpControlLevel::Operate => 2,
        };
        self.authorized_mode.store(code, Ordering::SeqCst);
    }

    pub fn authorized_mode(&self) -> McpControlLevel {
        match self.authorized_mode.load(Ordering::SeqCst) {
            1 => McpControlLevel::Background,
            2 => McpControlLevel::Operate,
            _ => McpControlLevel::View,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn last_human_input_ms(&self) -> u64 {
        self.last_human_input_ms.load(Ordering::SeqCst)
    }
}

/// 由 `nndesk-desktop` 或 `nndesk-host` 实现的真实业务回调接口。
pub trait McpBridgeHandler: Send + Sync + 'static {
    fn role(&self) -> McpBridgeRole;
    fn handle(&self, op: McpBridgeOp) -> McpBridgeResponse;
}

/// 运行中的本地回环认证 MCP IPC 服务端句柄，Drop 时自动清理描述符文件并停止监听。
pub struct McpBridgeServer {
    addr: SocketAddr,
    descriptor_path: PathBuf,
    token: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl McpBridgeServer {
    /// 启动回环 IPC 服务端，并将认证描述符原子写入 `data_dir/mcp-bridge.json`。
    pub async fn start(
        data_dir: &Path,
        handler: Arc<dyn McpBridgeHandler>,
    ) -> Result<Self, String> {
        Self::start_with_descriptor_path(data_dir.join(MCP_BRIDGE_FILE_NAME), handler).await
    }

    /// 启动回环 IPC 服务端并写入指定描述符文件路径（便于隔离测试）。
    pub async fn start_with_descriptor_path(
        descriptor_path: PathBuf,
        handler: Arc<dyn McpBridgeHandler>,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|err| format!("绑定 MCP 本地回环 IPC 端口失败：{err}"))?;
        let addr = listener
            .local_addr()
            .map_err(|err| format!("读取 MCP IPC 监听地址失败：{err}"))?;
        let token = generate_hex_token_256()?;

        if let Some(parent) = descriptor_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|err| format!("创建 MCP IPC 描述符目录失败：{err}"))?;
        }
        let descriptor = McpBridgeDescriptor {
            addr: addr.to_string(),
            token: token.clone(),
            pid: std::process::id(),
            role: handler.role(),
            updated_at_ms: unix_epoch_ms(),
        };
        write_descriptor_atomic(&descriptor_path, &descriptor)?;

        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let expected_token = token.clone();
        let role = handler.role();
        let task = tokio::spawn(async move {
            info!(%addr, ?role, "MCP 本地回环认证 IPC 桥已启动");
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, peer)) => {
                                if !peer.ip().is_loopback() {
                                    warn!(%peer, "拒绝非回环 MCP IPC 连接");
                                    continue;
                                }
                                let token_ref = expected_token.clone();
                                let handler_ref = Arc::clone(&handler);
                                tokio::spawn(async move {
                                    handle_ipc_connection(stream, &token_ref, handler_ref).await;
                                });
                            }
                            Err(err) => {
                                debug!(error = %err, "MCP IPC accept 异常");
                                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            addr,
            descriptor_path,
            token,
            shutdown_tx: Some(shutdown_tx),
            task: Some(task),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn descriptor_path(&self) -> &Path {
        &self.descriptor_path
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
        let _ = fs::remove_file(&self.descriptor_path);
    }
}

impl Drop for McpBridgeServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = fs::remove_file(&self.descriptor_path);
    }
}

async fn handle_ipc_connection(
    stream: tokio::net::TcpStream,
    expected_token: &str,
    handler: Arc<dyn McpBridgeHandler>,
) {
    let (reader_half, mut writer_half) = stream.into_split();
    let mut reader = BufReader::new(reader_half);
    // 有界逐块读取：超长行在越过上限的瞬间立即拒绝，绝不把任意长度的
    // 本机输入整行读入内存后才做长度检查（避免内存放大 DoS）。
    let mut line_bytes: Vec<u8> = Vec::with_capacity(256);
    loop {
        let available = match reader.fill_buf().await {
            Ok(buf) => buf,
            Err(err) => {
                debug!(error = %err, "读取 MCP IPC 行失败");
                return;
            }
        };
        if available.is_empty() {
            break;
        }
        let (chunk_len, line_complete) = match available.iter().position(|&b| b == b'\n') {
            Some(pos) => (pos + 1, true),
            None => (available.len(), false),
        };
        if line_bytes.len().saturating_add(chunk_len) > MAX_MCP_IPC_LINE_BYTES {
            let resp = McpBridgeResponse::Error {
                code: "PAYLOAD_TOO_LARGE".to_owned(),
                message: "IPC 请求超出大小限制".to_owned(),
            };
            let _ = send_ipc_response(&mut writer_half, &resp).await;
            return;
        }
        line_bytes.extend_from_slice(&available[..chunk_len]);
        reader.consume(chunk_len);
        if line_complete {
            break;
        }
    }
    if line_bytes.is_empty() {
        return;
    }
    let line = match String::from_utf8(line_bytes) {
        Ok(text) => text,
        Err(_) => {
            let resp = McpBridgeResponse::Error {
                code: "INVALID_REQUEST".to_owned(),
                message: "MCP IPC 请求不是合法 UTF-8".to_owned(),
            };
            let _ = send_ipc_response(&mut writer_half, &resp).await;
            return;
        }
    };

    let response = match serde_json::from_str::<McpBridgeRequest>(line.trim()) {
        Ok(req) => {
            if !constant_time_eq(req.token.as_bytes(), expected_token.as_bytes()) {
                McpBridgeResponse::Error {
                    code: "UNAUTHORIZED".to_owned(),
                    message: "MCP IPC 认证令牌无效".to_owned(),
                }
            } else if matches!(req.op, McpBridgeOp::Ping) {
                McpBridgeResponse::Pong {
                    role: handler.role(),
                    pid: std::process::id(),
                }
            } else {
                let h = Arc::clone(&handler);
                let op = req.op;
                tokio::task::spawn_blocking(move || h.handle(op))
                    .await
                    .unwrap_or_else(|err| McpBridgeResponse::Error {
                        code: "INTERNAL".to_owned(),
                        message: format!("执行 MCP IPC 处理任务失败：{err}"),
                    })
            }
        }
        Err(err) => McpBridgeResponse::Error {
            code: "INVALID_REQUEST".to_owned(),
            message: format!("解析 MCP IPC 请求失败：{err}"),
        },
    };
    let _ = send_ipc_response(&mut writer_half, &response).await;
}

async fn send_ipc_response(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    resp: &McpBridgeResponse,
) -> Result<(), std::io::Error> {
    let mut encoded = serde_json::to_string(resp).unwrap_or_else(|_| {
        r#"{"type":"error","code":"ENCODE_FAILED","message":"failed to encode response"}"#
            .to_owned()
    });
    encoded.push('\n');
    writer.write_all(encoded.as_bytes()).await?;
    writer.flush().await
}

fn generate_hex_token_256() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| format!("生成 256-bit MCP 令牌失败：{err}"))?;
    let mut hex = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn write_descriptor_atomic(path: &Path, desc: &McpBridgeDescriptor) -> Result<(), String> {
    let json = serde_json::to_string_pretty(desc)
        .map_err(|err| format!("序列化 MCP 描述符失败：{err}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json.as_bytes()).map_err(|err| format!("写入临时 MCP 描述符失败：{err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, path).map_err(|err| format!("原子落盘 MCP 描述符失败：{err}"))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn unix_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 对任意 `RGBA8` / `BGRA8` 画面缓冲区计算 64-bit 差异感知哈希（9×8 灰度采样），
/// 用于 `SnapshotToken` 防 `FRAME_STALE` 画面漂移校验。
pub fn compute_dhash64_pixels(pixels: &[u8], width: u32, height: u32, is_bgra: bool) -> u64 {
    if width == 0
        || height == 0
        || pixels.len()
            < (width as usize)
                .saturating_mul(height as usize)
                .saturating_mul(4)
    {
        return 0;
    }
    let mut luma = [[0u16; 9]; 8];
    for (gy, row) in luma.iter_mut().enumerate() {
        let py = ((gy as u64) * (height as u64) / 8).min((height - 1) as u64) as usize;
        for (gx, slot) in row.iter_mut().enumerate() {
            let px = ((gx as u64) * (width as u64) / 9).min((width - 1) as u64) as usize;
            let idx = (py * width as usize + px) * 4;
            let (r, g, b) = if is_bgra {
                (
                    pixels[idx + 2] as u16,
                    pixels[idx + 1] as u16,
                    pixels[idx] as u16,
                )
            } else {
                (
                    pixels[idx] as u16,
                    pixels[idx + 1] as u16,
                    pixels[idx + 2] as u16,
                )
            };
            *slot = (77 * r + 150 * g + 29 * b) >> 8;
        }
    }
    let mut hash = 0u64;
    let mut bit = 0u32;
    for row in &luma {
        for gx in 0..8 {
            if row[gx] > row[gx + 1] {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    hash
}
