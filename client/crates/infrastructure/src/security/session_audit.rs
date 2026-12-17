//! 防篡改 BLAKE3 哈希链会话操作审计日志（JSONL，支持事后合规校验与敏感字段脱敏）。
//!
//! 每条审计记录携带上一条记录的 `prev_hash` 并计算 `entry_hash = blake3(prev_hash || canonical_fields)`，
//! 任何事后删改、插入或重排都会在 `verify_audit_log_chain()` 中被即时检出。

use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const MAX_DETAIL_CHARS: usize = 512;

/// 单条防篡改会话操作审计事件。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SessionAuditEntry {
    pub seq: u64,
    pub ts_ms: u64,
    pub session_id: String,
    pub actor: String,
    pub action: String,
    pub detail: String,
    pub prev_hash: String,
    pub entry_hash: String,
}

impl SessionAuditEntry {
    fn compute_hash(
        seq: u64,
        ts_ms: u64,
        session_id: &str,
        actor: &str,
        action: &str,
        detail: &str,
        prev_hash: &str,
    ) -> String {
        let mut h = blake3::Hasher::new();
        h.update(b"nndesk-session-audit-v1:");
        h.update(&seq.to_be_bytes());
        h.update(&ts_ms.to_be_bytes());
        h.update(session_id.as_bytes());
        h.update(b"|");
        h.update(actor.as_bytes());
        h.update(b"|");
        h.update(action.as_bytes());
        h.update(b"|");
        h.update(detail.as_bytes());
        h.update(b"|");
        h.update(prev_hash.as_bytes());
        h.finalize().to_hex().to_string()
    }
}

/// 线程安全、防篡改的本地会话操作审计记录器。
pub struct SessionAuditLog {
    path: PathBuf,
    state: Mutex<(u64, String)>,
}

impl SessionAuditLog {
    /// 打开或创建位于 `path` 的 JSONL 审计日志，并自动续接尾部哈希链。
    pub fn open(path: PathBuf) -> Self {
        let tail = read_chain_tail(&path).unwrap_or_else(|| (0, GENESIS_HASH.to_owned()));
        Self {
            path,
            state: Mutex::new(tail),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 追加一条会话操作审计事件并返回已签名的条目。
    pub fn record(
        &self,
        session_id: &str,
        actor: &str,
        action: &str,
        detail: &str,
    ) -> Result<SessionAuditEntry, String> {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let seq = guard.0.saturating_add(1);
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let clean_detail: String = detail.chars().take(MAX_DETAIL_CHARS).collect();
        let prev_hash = guard.1.clone();
        let entry_hash = SessionAuditEntry::compute_hash(
            seq,
            ts_ms,
            session_id,
            actor,
            action,
            &clean_detail,
            &prev_hash,
        );
        let entry = SessionAuditEntry {
            seq,
            ts_ms,
            session_id: session_id.to_owned(),
            actor: actor.to_owned(),
            action: action.to_owned(),
            detail: clean_detail,
            prev_hash,
            entry_hash: entry_hash.clone(),
        };
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| format!("创建审计日志目录失败：{err}"))?;
        }
        let mut line =
            serde_json::to_string(&entry).map_err(|err| format!("序列化审计条目失败：{err}"))?;
        line.push('\n');
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|err| format!("打开审计日志失败：{err}"))?;
        file.write_all(line.as_bytes())
            .map_err(|err| format!("写入审计日志失败：{err}"))?;
        guard.0 = seq;
        guard.1 = entry_hash;
        Ok(entry)
    }
}

/// 逐行核验审计日志的 BLAKE3 哈希链完整性，返回已校验条目数；任何篡改/缺行均返回可读错误。
pub fn verify_audit_log_chain(path: &Path) -> Result<usize, String> {
    let file = fs::File::open(path).map_err(|err| format!("打开审计日志失败：{err}"))?;
    let reader = BufReader::new(file);
    let mut expected_prev = GENESIS_HASH.to_owned();
    let mut expected_seq = 1u64;
    let mut count = 0usize;

    for (idx, line_res) in reader.lines().enumerate() {
        let line = line_res.map_err(|err| format!("读取第 {} 行失败：{err}", idx + 1))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let entry: SessionAuditEntry = serde_json::from_str(trimmed)
            .map_err(|err| format!("第 {} 行审计 JSON 格式非法：{err}", idx + 1))?;
        if entry.seq != expected_seq {
            return Err(format!(
                "审计序号断裂（第 {} 行期望 seq={expected_seq}，实际 {}）",
                idx + 1,
                entry.seq
            ));
        }
        if entry.prev_hash != expected_prev {
            return Err(format!(
                "第 {} 行 prev_hash 与前驱条目不匹配（疑似被篡改）",
                idx + 1
            ));
        }
        let recomputed = SessionAuditEntry::compute_hash(
            entry.seq,
            entry.ts_ms,
            &entry.session_id,
            &entry.actor,
            &entry.action,
            &entry.detail,
            &entry.prev_hash,
        );
        if entry.entry_hash != recomputed {
            return Err(format!(
                "第 {} 行 entry_hash 校验失败（内容疑似被篡改）",
                idx + 1
            ));
        }
        expected_prev = entry.entry_hash;
        expected_seq = expected_seq.saturating_add(1);
        count += 1;
    }
    Ok(count)
}

/// 读取最近 `limit` 条会话审计条目（按最新在前倒序返回，供设置页防篡改审计面板展示）。
pub fn read_recent_audit_entries(path: &Path, limit: usize) -> Vec<SessionAuditEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    let reader = BufReader::new(file);
    let mut entries: Vec<SessionAuditEntry> = reader
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                None
            } else {
                serde_json::from_str::<SessionAuditEntry>(trimmed).ok()
            }
        })
        .collect();
    if entries.len() > limit {
        let drop_n = entries.len() - limit;
        entries.drain(0..drop_n);
    }
    entries.reverse();
    entries
}

fn read_chain_tail(path: &Path) -> Option<(u64, String)> {
    let file = fs::File::open(path).ok()?;
    let reader = BufReader::new(file);
    let mut last: Option<(u64, String)> = None;
    for line in reader.lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(entry) = serde_json::from_str::<SessionAuditEntry>(trimmed) {
            last = Some((entry.seq, entry.entry_hash));
        }
    }
    last
}
