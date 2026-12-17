//! `IdemStore` 幂等防重放缓存（128 条上限 / 5 分钟 TTL + 4 态结果 + `dirty` 标记）。

// @author kongweiguang
use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

use serde_json::Value;

pub const IDEM_MAX_ENTRIES: usize = 128;
pub const IDEM_TTL_SECS: u64 = 300;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdemOutcomeState {
    InFlight,
    Succeeded,
    FailedClean,
    FailedDirty,
}

#[derive(Clone, Debug)]
pub struct IdemEntry {
    pub fingerprint: u64,
    pub state: IdemOutcomeState,
    pub response: Option<Value>,
    pub created_at: Instant,
}

/// 防止 AI 因网络抖动重复点击/重复执行危险命令的有界幂等存储。
#[derive(Clone, Debug, Default)]
pub struct IdemStore {
    entries: HashMap<String, IdemEntry>,
    order: VecDeque<String>,
}

impl IdemStore {
    pub fn check(&mut self, key: &str, now: Instant) -> Option<&IdemEntry> {
        self.evict_expired(now);
        self.entries.get(key)
    }

    /// 兼容原有调用方，重复登记不能覆盖未完成请求。
    pub fn mark_in_flight(&mut self, key: String, now: Instant) {
        self.reserve(key, 0, now);
    }

    /// 只淘汰已完成的请求，所有名额在用时拒绝新请求。
    pub fn reserve(&mut self, key: String, fingerprint: u64, now: Instant) -> bool {
        self.evict_expired(now);
        if self.entries.contains_key(&key) {
            return false;
        }
        if self.entries.len() >= IDEM_MAX_ENTRIES {
            let Some(oldest) = self.order.pop_front() else {
                return false;
            };
            self.entries.remove(&oldest);
        }
        self.entries.insert(
            key,
            IdemEntry {
                fingerprint,
                state: IdemOutcomeState::InFlight,
                response: None,
                created_at: now,
            },
        );
        true
    }

    /// 已完成的请求进入淘汰队列，直接写入也受容量约束。
    pub fn complete(&mut self, key: &str, state: IdemOutcomeState, response: Value, now: Instant) {
        if !self.entries.contains_key(key) {
            self.mark_in_flight(key.to_owned(), now);
        }
        if let Some(entry) = self.entries.get_mut(key) {
            if entry.state == IdemOutcomeState::InFlight {
                self.order.push_back(key.to_owned());
            }
            entry.state = state;
            entry.response = Some(response);
            entry.created_at = now;
        }
    }

    /// 运行中的操作不因超时被重复执行。
    fn evict_expired(&mut self, now: Instant) {
        let ttl = Duration::from_secs(IDEM_TTL_SECS);
        self.entries.retain(|_, v| {
            v.state == IdemOutcomeState::InFlight
                || now.saturating_duration_since(v.created_at) <= ttl
        });
        self.order.retain(|k| self.entries.contains_key(k));
    }
}
