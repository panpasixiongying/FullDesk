//! 持久化滚动运行日志、进程内存环形缓冲、Panic 钩子、日志尾部提取与自动脱敏引擎：
//! - 解决 Windows GUI 正式版（`windows_subsystem = "windows"`）丢弃 `stdout/stderr` 导致所有 `warn!`/`error!` 丢失的盲区；
//! - 每次导出诊断包自动合并 `desktop.log`、`host.log` 与 `session_audit.jsonl`，并提取高信噪比告警/报错摘要；
//! - 内置多模式自动脱敏，确保密码、PIN、Token、ShareTicket 与 PSK 绝不泄露。

use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use chrono::Utc;
use serde_json::Value;

/// 单个滚动日志文件默认上限（5 MiB，保留 `.log` 与 `.log.1` 至多 10 MiB）。
pub const DEFAULT_ROLLING_LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;
/// 进程内存环形日志缓冲最大行数。
const MEMORY_RING_CAPACITY: usize = 600;

static PROCESS_LOG_RING: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();

fn process_log_ring() -> &'static Mutex<VecDeque<String>> {
    PROCESS_LOG_RING.get_or_init(|| Mutex::new(VecDeque::with_capacity(MEMORY_RING_CAPACITY)))
}

fn push_memory_log_line(line: &str) {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return;
    }
    let sanitized = sanitize_diagnostic_text(trimmed);
    crate::dev_log_stream::forward_sanitized_log_line(&sanitized);
    let mut ring = process_log_ring()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if ring.len() >= MEMORY_RING_CAPACITY {
        ring.pop_front();
    }
    ring.push_back(sanitized);
}

/// 读取当前进程内存环形缓冲中最近的脱敏日志行。
pub fn recent_memory_log_lines(max_lines: usize) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let ring = process_log_ring()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let skip = ring.len().saturating_sub(max_lines);
    ring.iter().skip(skip).cloned().collect()
}

struct RollingLogState {
    log_dir: PathBuf,
    file_stem: String,
    max_bytes: u64,
    echo_stderr: bool,
    file: Option<File>,
    current_size: u64,
    pending_line: String,
}

impl RollingLogState {
    fn active_path(&self) -> PathBuf {
        self.log_dir.join(format!("{}.log", self.file_stem))
    }

    fn rotated_path(&self) -> PathBuf {
        self.log_dir.join(format!("{}.log.1", self.file_stem))
    }

    fn ensure_open(&mut self) {
        if self.file.is_some() {
            return;
        }
        if fs::create_dir_all(&self.log_dir).is_err() {
            return;
        }
        let path = self.active_path();
        if let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) {
            self.current_size = file.metadata().map(|m| m.len()).unwrap_or(0);
            self.file = Some(file);
        }
    }

    fn rotate_if_needed(&mut self, incoming_len: u64) {
        if self.max_bytes == 0 || self.current_size.saturating_add(incoming_len) <= self.max_bytes {
            return;
        }
        self.file = None;
        let active = self.active_path();
        let rotated = self.rotated_path();
        let _ = fs::remove_file(&rotated);
        let _ = fs::rename(&active, &rotated);
        self.current_size = 0;
        self.ensure_open();
    }

    fn append_bytes(&mut self, buf: &[u8]) {
        if self.echo_stderr {
            let _ = io::stderr().write_all(buf);
        }
        self.ensure_open();
        self.rotate_if_needed(buf.len() as u64);
        if let Some(file) = self.file.as_mut()
            && file.write_all(buf).is_ok()
        {
            self.current_size = self.current_size.saturating_add(buf.len() as u64);
        }

        let text = String::from_utf8_lossy(buf);
        self.pending_line.push_str(&text);
        while let Some(idx) = self.pending_line.find('\n') {
            let line: String = self.pending_line.drain(..=idx).collect();
            push_memory_log_line(&line);
        }
        if self.pending_line.len() > 8192 {
            let line = std::mem::take(&mut self.pending_line);
            push_memory_log_line(&line);
        }
    }
}

/// 线程安全滚动日志文件写入器，可直接接入 `tracing_subscriber::fmt().with_writer(...)`。
#[derive(Clone)]
pub struct RollingLogSink {
    state: Arc<Mutex<RollingLogState>>,
}

impl RollingLogSink {
    /// 创建指定目录与文件前缀（如 `"desktop"` / `"host"`）的滚动日志写入器。
    pub fn new(
        log_dir: PathBuf,
        file_stem: impl Into<String>,
        max_bytes: u64,
        echo_stderr: bool,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(RollingLogState {
                log_dir,
                file_stem: file_stem.into(),
                max_bytes: max_bytes.max(16 * 1024),
                echo_stderr,
                file: None,
                current_size: 0,
                pending_line: String::new(),
            })),
        }
    }

    /// 返回当前主日志文件路径（`<log_dir>/<stem>.log`）。
    pub fn active_log_path(&self) -> PathBuf {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .active_path()
    }

    /// 直接写入一条带 UTC 时间戳的原始诊断行（用于 panic 钩子等非 `tracing` 路径）。
    pub fn write_raw_line(&self, line: &str) {
        let formatted = format!(
            "{} {}\n",
            Utc::now().to_rfc3339(),
            sanitize_diagnostic_text(line)
        );
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.append_bytes(formatted.as_bytes());
        if let Some(file) = guard.file.as_mut() {
            let _ = file.flush();
        }
    }
}

impl Write for RollingLogSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.append_bytes(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(file) = guard.file.as_mut() {
            let _ = file.flush();
        }
        Ok(())
    }
}

/// 挂载串联式 Panic 钩子，将崩溃线程、源码位置与载荷信息落盘写入滚动日志后继续移交原钩子。
pub fn install_diagnostic_panic_hook(sink: RollingLogSink) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_owned());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".to_owned()
        };
        sink.write_raw_line(&format!(
            "ERROR [PANIC] thread={thread_name} location={location} message={payload}"
        ));
        previous(info);
    }));
}

/// 读取日志文件尾部最多 `max_lines` 行（并限制最多读取尾部 `max_bytes` 字节），逐行脱敏后返回。
pub fn read_tail_log_lines(path: &Path, max_lines: usize, max_bytes: usize) -> Vec<String> {
    if max_lines == 0 || max_bytes == 0 {
        return Vec::new();
    }
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len == 0 {
        return Vec::new();
    }
    let read_start = len.saturating_sub(max_bytes as u64);
    if read_start > 0 && file.seek(SeekFrom::Start(read_start)).is_err() {
        return Vec::new();
    }
    let mut raw = Vec::new();
    if file.read_to_end(&mut raw).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&raw);
    let mut lines: Vec<&str> = text.lines().collect();
    if read_start > 0 && !lines.is_empty() {
        // 截断读入时丢弃首条可能被拦腰截断的不完整行。
        lines.remove(0);
    }
    let skip = lines.len().saturating_sub(max_lines);
    lines
        .into_iter()
        .skip(skip)
        .map(sanitize_diagnostic_text)
        .collect()
}

/// 从多组日志中提取高信噪比异常/警告/打洞与连接关键行，便于排障时一眼定位根因。
pub fn extract_high_signal_log_lines(sources: &[(&str, &[String])], max_lines: usize) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let mut matched = Vec::new();
    for (tag, lines) in sources {
        for line in *lines {
            if is_high_signal_log_line(line) {
                matched.push(format!("[{tag}] {line}"));
            }
        }
    }
    let skip = matched.len().saturating_sub(max_lines);
    matched.into_iter().skip(skip).collect()
}

fn is_high_signal_log_line(line: &str) -> bool {
    let upper = line.to_ascii_uppercase();
    upper.contains("ERROR")
        || upper.contains("WARN")
        || upper.contains("PANIC")
        || upper.contains("FAILED")
        || upper.contains("TIMEOUT")
        || upper.contains("REJECT")
        || upper.contains("FALLBACK")
        || upper.contains("DISCONNECT")
        || line.contains("失败")
        || line.contains("超时")
        || line.contains("拒绝")
        || line.contains("异常")
        || line.contains("回退")
        || line.contains("拦截")
        || line.contains("断开")
        || line.contains("降级")
        || line.contains("不一致")
}

/// 对任意单行日志或错误文本执行敏感凭证脱敏（ShareTicket、Bearer Token、password/pin/psk/api_key）。
pub fn sanitize_diagnostic_text(raw: &str) -> String {
    let mut out = redact_prefix_token(raw, "nnd1:", "nnd1:<redacted>");
    out = redact_prefix_token(&out, "Bearer ", "Bearer <redacted>");
    for key in [
        "password=",
        "pin=",
        "psk=",
        "token=",
        "secret=",
        "api_key=",
        "access_token=",
        "refresh_token=",
    ] {
        out = redact_key_value_ci(&out, key);
    }
    out
}

fn redact_prefix_token(input: &str, prefix: &str, replacement: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(prefix) {
        result.push_str(&rest[..pos]);
        result.push_str(replacement);
        let after = &rest[pos + prefix.len()..];
        let end = after
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | ']' | '}')
            })
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    result.push_str(rest);
    result
}

fn redact_key_value_ci(input: &str, key_eq: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find(key_eq) {
        let pos = cursor + rel;
        let val_start = pos + key_eq.len();
        result.push_str(&input[cursor..val_start]);
        result.push_str("<redacted>");
        let after = &input[val_start..];
        let end = after
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '&' | '"' | '\'' | ',' | ';' | ')' | ']' | '}')
            })
            .unwrap_or(after.len());
        cursor = val_start + end;
    }
    result.push_str(&input[cursor..]);
    result
}

/// 递归脱敏诊断 JSON 中的所有敏感键值与字符串值。
pub fn sanitize_diagnostic_json(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if is_sensitive_json_key(k) && !v.is_boolean() {
                    *v = Value::String("<redacted>".to_owned());
                } else {
                    sanitize_diagnostic_json(v);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                sanitize_diagnostic_json(item);
            }
        }
        Value::String(text) => {
            *text = sanitize_diagnostic_text(text);
        }
        _ => {}
    }
}

fn is_sensitive_json_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("password")
        || lower.contains("secret")
        || lower.contains("token")
        || lower.contains("api_key")
        || lower.contains("psk")
        || lower == "pin"
        || lower.ends_with("_pin")
        || lower.contains("share_ticket")
        || lower.contains("credential")
}
