//! `[U10]` UU 输入、光标与音频交互企业级细节增强。
//!
//! 对齐 `PORTING.md` 阶段 D/E 与坑 #5：
//! 1. **有状态鼠标拖拽手势序列**：为每次按下→拖动→松开签发单调 `gesture_id` 与递增 `seq`，防止丢包把拖拽拆成误点击；
//! 2. **UTF-16 代理对成对展开**：面向 Windows `KEYEVENTF_UNICODE`，把 Emoji/扩展汉字正确展开成成对代理码元，绝不变方块；
//! 3. **DPI 感知光标缓存键**：把 `dpi_scale_pct` 纳入光标形状缓存键，125%/150%/200% 缩放光标不糊；
//! 4. **条件式还原麦克风**：仅当会话曾由本软件启用虚拟麦（`policy_was_enabled == true`）时断开才还原默认设备。

/// 鼠标拖拽手势事件阶段。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DragGesturePhase {
    Begin,
    Move,
    End,
    Cancel,
}

/// 有状态拖拽手势事件载体。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DragGestureEvent {
    pub gesture_id: u64,
    pub seq: u32,
    pub phase: DragGesturePhase,
    pub x: i32,
    pub y: i32,
}

/// 鼠标拖拽手势序列管理器。
#[derive(Clone, Debug, Default)]
pub struct DragGestureTracker {
    next_gesture_id: u64,
    active_gesture_id: Option<u64>,
    active_seq: u32,
}

impl DragGestureTracker {
    pub fn begin(&mut self, x: i32, y: i32) -> DragGestureEvent {
        self.next_gesture_id = self.next_gesture_id.wrapping_add(1).max(1);
        let id = self.next_gesture_id;
        self.active_gesture_id = Some(id);
        self.active_seq = 0;
        DragGestureEvent {
            gesture_id: id,
            seq: 0,
            phase: DragGesturePhase::Begin,
            x,
            y,
        }
    }

    pub fn move_to(&mut self, x: i32, y: i32) -> Option<DragGestureEvent> {
        let id = self.active_gesture_id?;
        self.active_seq = self.active_seq.saturating_add(1);
        Some(DragGestureEvent {
            gesture_id: id,
            seq: self.active_seq,
            phase: DragGesturePhase::Move,
            x,
            y,
        })
    }

    pub fn end(&mut self, x: i32, y: i32, cancelled: bool) -> Option<DragGestureEvent> {
        let id = self.active_gesture_id.take()?;
        self.active_seq = self.active_seq.saturating_add(1);
        Some(DragGestureEvent {
            gesture_id: id,
            seq: self.active_seq,
            phase: if cancelled {
                DragGesturePhase::Cancel
            } else {
                DragGesturePhase::End
            },
            x,
            y,
        })
    }
}

/// 展开字符串为 Windows `KEYEVENTF_UNICODE` 所需的 UTF-16 码元对序列。
///
/// - BMP 字符（含常用中英文）：产出单元素 `[unit]`；
/// - 非 BMP 字符（如 Emoji 🚀 / 扩展汉字）：按高/低代理对产出连续两个码元，保证必须成对下发。
pub fn expand_unicode_to_utf16_pairs(text: &str) -> Vec<Vec<u16>> {
    let mut out = Vec::with_capacity(text.chars().count());
    let mut buf = [0u16; 2];
    for ch in text.chars() {
        let slice = ch.encode_utf16(&mut buf);
        out.push(slice.to_vec());
    }
    out
}

/// DPI 缩放感知光标缓存键（纳入 `dpi_scale_pct` 解决高分屏缩放模糊）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct DpiCursorCacheKey {
    pub shape_hash: u64,
    pub width: u16,
    pub height: u16,
    pub hotspot_x: u16,
    pub hotspot_y: u16,
    pub dpi_scale_pct: u16,
    pub monochrome: bool,
}

/// 断开会话时是否应当执行 `restore_mic`（严格遵守 UU 坑 #5：`policy_was_enabled == true` 才还原）。
pub const fn should_restore_default_microphone(
    polish_enabled: bool,
    policy_was_enabled: bool,
) -> bool {
    if !polish_enabled {
        // 原生保守路径：同样不盲目破坏，仅策略开启时还原。
        return policy_was_enabled;
    }
    policy_was_enabled
}
