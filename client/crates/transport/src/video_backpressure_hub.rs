//! Plane 2 按 `display_id` 聚合多路并发订阅会话（或多发送槽位）编码背压状态的共享协调器。
//!
//! 聚合不变量：对任意 `display_id`，当且仅当至少存在 1 个活跃订阅槽位且**全部活跃槽位**的待发滞留均严格大于
//! `threshold`（默认 `25ms`）时，`token_for_display(display_id).is_backpressured()` 才置为 `true`，
//! 防止单路慢速 Relay 卡死同机局域网 144fps 会话。
//!
//! @author kongweiguang

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex as StdMutex, RwLock as StdRwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use nndesk_application::ports::transport::{
    DEFAULT_VIDEO_BACKPRESSURE_LAG_THRESHOLD, DEFAULT_VIEWER_BACKPRESSURE_TTL,
    VideoSendBackpressureToken,
};

#[derive(Clone, Copy, Debug, Default)]
struct SlotLagState {
    send_lag: Duration,
    viewer_lag: Duration,
    viewer_lag_updated_at: Option<Instant>,
}

impl SlotLagState {
    /// 返回未超时的接收端解码滞留时长及其剩余有效 TTL（超时则自动归零，防不可靠 `FrameAck` 丢包锁死）。
    fn fresh_viewer_lag(self, now: Instant, ttl: Duration) -> (Duration, Option<Duration>) {
        if self.viewer_lag.is_zero() {
            return (Duration::ZERO, None);
        }
        let Some(updated_at) = self.viewer_lag_updated_at else {
            return (Duration::ZERO, None);
        };
        let elapsed = now.saturating_duration_since(updated_at);
        if elapsed >= ttl {
            (Duration::ZERO, None)
        } else {
            (self.viewer_lag, Some(ttl.saturating_sub(elapsed)))
        }
    }
}

#[derive(Default)]
struct DisplayBackpressureEntry {
    token: VideoSendBackpressureToken,
    active_slots: HashMap<u64, SlotLagState>,
    peer_viewer_lags: HashMap<u64, (Duration, Instant)>,
}

/// 按 `display_id` 聚合多路活跃发送槽位滞留水位的编码背压中心。
pub struct VideoDisplayBackpressureHub {
    threshold: Duration,
    viewer_lag_ttl: Duration,
    next_slot_id: AtomicU64,
    next_peer_key: AtomicU64,
    displays: StdMutex<HashMap<u16, DisplayBackpressureEntry>>,
}

impl Default for VideoDisplayBackpressureHub {
    /// 以默认 `25ms` 滞留阈值与 `250ms` 接收端自愈 TTL 创建空的背压聚合中心。
    fn default() -> Self {
        Self {
            threshold: DEFAULT_VIDEO_BACKPRESSURE_LAG_THRESHOLD,
            viewer_lag_ttl: DEFAULT_VIEWER_BACKPRESSURE_TTL,
            next_slot_id: AtomicU64::new(1),
            next_peer_key: AtomicU64::new(1),
            displays: StdMutex::new(HashMap::new()),
        }
    }
}

impl VideoDisplayBackpressureHub {
    /// 创建默认 `25ms` 阈值的共享多订阅者背压聚合中心。
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// 以自定义滞留阈值创建背压聚合中心（供边界与灵敏度测试注入）。
    pub fn with_threshold(threshold: Duration) -> Arc<Self> {
        Self::with_threshold_and_ttl(threshold, DEFAULT_VIEWER_BACKPRESSURE_TTL)
    }

    /// 以自定义滞留阈值与接收端 `FrameAck` 自愈 TTL 创建背压聚合中心（供超时自愈测试注入）。
    pub fn with_threshold_and_ttl(threshold: Duration, viewer_lag_ttl: Duration) -> Arc<Self> {
        Arc::new(Self {
            threshold,
            viewer_lag_ttl: viewer_lag_ttl.max(Duration::from_millis(1)),
            next_slot_id: AtomicU64::new(1),
            next_peer_key: AtomicU64::new(1),
            displays: StdMutex::new(HashMap::new()),
        })
    }

    /// 获取指定屏幕 `display_id` 的跨层无锁背压采样令牌（可传给采集/编码管线跨线程高频采样）。
    pub fn token_for_display(&self, display_id: u16) -> VideoSendBackpressureToken {
        let mut map = self
            .displays
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.entry(display_id).or_default().token.clone()
    }

    /// 返回指定屏幕当前已注册的活跃发送订阅槽位数量。
    pub fn active_subscriber_count(&self, display_id: u16) -> usize {
        self.displays
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&display_id)
            .map_or(0, |entry| entry.active_slots.len())
    }

    /// 为指定屏幕注册一个活跃订阅发送槽位（初始滞留 `0ms`），返回带 `Drop` 自动注销语义的槽位句柄。
    pub fn register_subscriber(self: &Arc<Self>, display_id: u16) -> DisplaySlotBackpressureHandle {
        let slot_id = self.next_slot_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut map = self
                .displays
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let entry = map.entry(display_id).or_default();
            entry.active_slots.insert(slot_id, SlotLagState::default());
            Self::recompute_entry(entry, self.threshold, self.viewer_lag_ttl, Instant::now());
        }
        DisplaySlotBackpressureHandle {
            hub: StdRwLock::new(Arc::clone(self)),
            display_id,
            slot_id: AtomicU64::new(slot_id),
            last_lag_us: AtomicU64::new(0),
            last_viewer_lag_us: AtomicU64::new(0),
        }
    }

    /// 融合上报指定屏幕某活跃订阅槽位的接收端 `FrameAck` 等效解码滞留时长：
    /// 单槽位取 `max(send_lag, viewer_lag)`，多订阅者仍严格取全部活跃槽位最小值，避免慢速接收端饿死同屏高速订阅者。
    pub fn report_viewer_frame_ack(&self, display_id: u16, slot_id: u64, viewer_lag: Duration) {
        let now = Instant::now();
        let mut map = self
            .displays
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = map.get_mut(&display_id) else {
            return;
        };
        if let Some(slot_state) = entry.active_slots.get_mut(&slot_id) {
            slot_state.viewer_lag = viewer_lag;
            slot_state.viewer_lag_updated_at = (!viewer_lag.is_zero()).then_some(now);
            Self::recompute_entry(entry, self.threshold, self.viewer_lag_ttl, now);
        }
    }

    /// 为单会话 Datagram 接收泵分配全局唯一的接收端背压上报键。
    pub fn allocate_peer_key(&self) -> u64 {
        self.next_peer_key.fetch_add(1, Ordering::Relaxed)
    }

    /// 按会话键上报指定屏幕的接收端 `FrameAck` 等效滞留时长；
    /// 仅当该屏全部活跃订阅会话均上报后才与槽位最小滞留取较大值，杜绝单路慢速订阅者误伤同屏高速会话。
    pub fn report_peer_viewer_lag(&self, display_id: u16, peer_key: u64, viewer_lag: Duration) {
        let now = Instant::now();
        let mut map = self
            .displays
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = map.entry(display_id).or_default();
        if viewer_lag.is_zero() {
            entry.peer_viewer_lags.remove(&peer_key);
        } else {
            entry.peer_viewer_lags.insert(peer_key, (viewer_lag, now));
        }
        Self::recompute_entry(entry, self.threshold, self.viewer_lag_ttl, now);
    }

    /// 会话断开时清理该会话在各屏幕上遗留的接收端滞留记录并立即重算聚合背压令牌。
    pub fn clear_peer_viewer_lags(&self, peer_key: u64) {
        let now = Instant::now();
        let mut map = self
            .displays
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for entry in map.values_mut() {
            if entry.peer_viewer_lags.remove(&peer_key).is_some() {
                Self::recompute_entry(entry, self.threshold, self.viewer_lag_ttl, now);
            }
        }
    }

    /// 更新指定屏幕下某活跃发送槽位的实时待发滞留时长，并立即重算该屏幕的多订阅者聚合背压状态。
    pub(crate) fn update_slot_lag(&self, display_id: u16, slot_id: u64, lag: Duration) {
        let now = Instant::now();
        let mut map = self
            .displays
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = map.get_mut(&display_id) else {
            return;
        };
        if let Some(slot_state) = entry.active_slots.get_mut(&slot_id) {
            slot_state.send_lag = lag;
            Self::recompute_entry(entry, self.threshold, self.viewer_lag_ttl, now);
        }
    }

    /// 在槽位退役、退订或会话关闭时注销该订阅槽位，并按剩余活跃订阅者立即重算背压令牌。
    pub(crate) fn unregister_slot(&self, display_id: u16, slot_id: u64) {
        let now = Instant::now();
        let mut map = self
            .displays
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = map.get_mut(&display_id) else {
            return;
        };
        entry.active_slots.remove(&slot_id);
        Self::recompute_entry(entry, self.threshold, self.viewer_lag_ttl, now);
    }

    /// 按“全部活跃订阅槽位均超阈值才置位”原则重算聚合令牌：
    /// 每槽位融合 `max(send_lag, fresh_viewer_lag)` 后取所有活跃槽位最小值，并在全员均有未过期会话级 `FrameAck` 时融合其最小值；
    /// 若当前背压由不可靠 `FrameAck` 驱动而非本地发送队列驱动，则为令牌附带剩余 TTL 以确保反馈静默时自愈。
    fn recompute_entry(
        entry: &mut DisplayBackpressureEntry,
        threshold: Duration,
        viewer_lag_ttl: Duration,
        now: Instant,
    ) {
        if entry.active_slots.is_empty() {
            entry.token.clear();
            return;
        }
        entry
            .peer_viewer_lags
            .retain(|_, (_, updated_at)| now.saturating_duration_since(*updated_at) < viewer_lag_ttl);

        let mut min_send_lag = Duration::MAX;
        let mut min_slot_lag = Duration::MAX;
        let mut slot_viewer_ttl: Option<Duration> = None;
        for slot in entry.active_slots.values_mut() {
            let (fresh_viewer, rem_ttl) = slot.fresh_viewer_lag(now, viewer_lag_ttl);
            if fresh_viewer.is_zero() && !slot.viewer_lag.is_zero() {
                slot.viewer_lag = Duration::ZERO;
                slot.viewer_lag_updated_at = None;
            }
            min_send_lag = min_send_lag.min(slot.send_lag);
            min_slot_lag = min_slot_lag.min(slot.send_lag.max(fresh_viewer));
            if let Some(rem) = rem_ttl {
                slot_viewer_ttl = Some(slot_viewer_ttl.map_or(rem, |acc| acc.min(rem)));
            }
        }
        if min_send_lag == Duration::MAX {
            min_send_lag = Duration::ZERO;
        }
        if min_slot_lag == Duration::MAX {
            min_slot_lag = Duration::ZERO;
        }

        let (peer_floor_lag, peer_viewer_ttl) =
            if entry.peer_viewer_lags.len() >= entry.active_slots.len() {
                let mut floor = Duration::MAX;
                let mut min_rem = Duration::MAX;
                for &(lag, updated_at) in entry.peer_viewer_lags.values() {
                    floor = floor.min(lag);
                    let rem = viewer_lag_ttl.saturating_sub(now.saturating_duration_since(updated_at));
                    min_rem = min_rem.min(rem);
                }
                if floor == Duration::MAX {
                    (Duration::ZERO, None)
                } else {
                    (floor, Some(min_rem.max(Duration::from_millis(1))))
                }
            } else {
                (Duration::ZERO, None)
            };

        let effective_lag = min_slot_lag.max(peer_floor_lag);
        // 仅当本地发送队列本身未超阈值、而是由接收端 `FrameAck` 抬升触发背压时附带剩余 TTL 自愈期限。
        let viewer_driven_ttl = if effective_lag > threshold && min_send_lag <= threshold {
            if peer_floor_lag >= min_slot_lag && peer_viewer_ttl.is_some() {
                peer_viewer_ttl
            } else {
                slot_viewer_ttl
            }
        } else {
            None
        };

        entry
            .token
            .update_lag_with_ttl(effective_lag, threshold, viewer_driven_ttl);
    }
}

/// 单个活跃屏幕发送槽位的背压上报句柄（`Drop` 时自动从聚合中心注销并立即重算其余订阅者状态）。
pub struct DisplaySlotBackpressureHandle {
    hub: StdRwLock<Arc<VideoDisplayBackpressureHub>>,
    display_id: u16,
    slot_id: AtomicU64,
    last_lag_us: AtomicU64,
    last_viewer_lag_us: AtomicU64,
}

impl DisplaySlotBackpressureHandle {
    /// 返回本槽位在当前聚合中心中分配的唯一槽位编号（供 `report_viewer_frame_ack` 精确寻址）。
    pub fn slot_id(&self) -> u64 {
        self.slot_id.load(Ordering::Acquire)
    }

    /// 上报本发送槽位当前的最新待发滞留时长，驱动所属 `display_id` 的多订阅者聚合令牌即时重算。
    pub fn report_lag(&self, lag: Duration) {
        let lag_us = u64::try_from(lag.as_micros()).unwrap_or(u64::MAX);
        self.last_lag_us.store(lag_us, Ordering::Release);
        let hub = self
            .hub
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let slot_id = self.slot_id.load(Ordering::Acquire);
        hub.update_slot_lag(self.display_id, slot_id, lag);
    }

    /// 上报本槽位对端主控通过 `FrameAck` 反馈的等效解码滞留时长，与发送滞留融合触发背压。
    pub fn report_viewer_lag(&self, viewer_lag: Duration) {
        let lag_us = u64::try_from(viewer_lag.as_micros()).unwrap_or(u64::MAX);
        self.last_viewer_lag_us.store(lag_us, Ordering::Release);
        let hub = self
            .hub
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let slot_id = self.slot_id.load(Ordering::Acquire);
        hub.report_viewer_frame_ack(self.display_id, slot_id, viewer_lag);
    }

    /// 将本槽位动态迁移绑定至新的共享 `VideoDisplayBackpressureHub`（保留当前发送与接收滞留水位并在旧中心自动注销）。
    pub(crate) fn rebind_hub(&self, new_hub: Arc<VideoDisplayBackpressureHub>) {
        let mut guard = self
            .hub
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if Arc::ptr_eq(&*guard, &new_hub) {
            return;
        }
        let old_id = self.slot_id.load(Ordering::Acquire);
        guard.unregister_slot(self.display_id, old_id);
        let new_id = new_hub.next_slot_id.fetch_add(1, Ordering::Relaxed);
        let send_lag = Duration::from_micros(self.last_lag_us.load(Ordering::Acquire));
        let viewer_lag = Duration::from_micros(self.last_viewer_lag_us.load(Ordering::Acquire));
        let now = Instant::now();
        {
            let mut map = new_hub
                .displays
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let entry = map.entry(self.display_id).or_default();
            entry.active_slots.insert(
                new_id,
                SlotLagState {
                    send_lag,
                    viewer_lag,
                    viewer_lag_updated_at: (!viewer_lag.is_zero()).then_some(now),
                },
            );
            VideoDisplayBackpressureHub::recompute_entry(
                entry,
                new_hub.threshold,
                new_hub.viewer_lag_ttl,
                now,
            );
        }
        self.slot_id.store(new_id, Ordering::Release);
        *guard = new_hub;
    }
}

impl Drop for DisplaySlotBackpressureHandle {
    /// 槽位退役或会话断开时自动注销，防止残留死槽位永久锁住聚合背压。
    fn drop(&mut self) {
        let hub = self
            .hub
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let slot_id = self.slot_id.load(Ordering::Acquire);
        hub.unregister_slot(self.display_id, slot_id);
    }
}
