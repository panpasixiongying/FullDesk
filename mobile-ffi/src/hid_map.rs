//! Android `KeyEvent.KEYCODE_*` 到标准 USB HID Usage Page 0x07 键值映射表。
//!
//! 确保 Android 虚拟手柄按键、屏幕快捷键与外接蓝牙键盘均可精确映射到
//! Windows / macOS / Linux 被控端的原生扫描码。

/// 将 Android `KeyEvent` 键码转换为标准 USB HID Keyboard Usage ID（0x04..=0xE7）。
pub const fn android_keycode_to_hid_usage(android_keycode: i32) -> Option<u16> {
    match android_keycode {
        // A..=Z (Android KEYCODE_A = 29 .. KEYCODE_Z = 54) -> HID 0x04..=0x1D
        29..=54 => Some((android_keycode - 29 + 0x04) as u16),
        // 1..=9 (Android KEYCODE_1 = 8 .. KEYCODE_9 = 16) -> HID 0x1E..=0x26
        8..=16 => Some((android_keycode - 8 + 0x1E) as u16),
        // 0 (Android KEYCODE_0 = 7) -> HID 0x27
        7 => Some(0x27),
        // F1..=F12 (Android KEYCODE_F1 = 131 .. KEYCODE_F12 = 142) -> HID 0x3A..=0x45
        131..=142 => Some((android_keycode - 131 + 0x3A) as u16),
        // 常用控制与编辑键
        66 => Some(0x28),  // ENTER
        111 => Some(0x29), // ESCAPE
        67 => Some(0x2A),  // DEL (Backspace)
        61 => Some(0x2B),  // TAB
        62 => Some(0x2C),  // SPACE
        69 => Some(0x2D),  // MINUS
        70 => Some(0x2E),  // EQUALS
        71 => Some(0x2F),  // LEFT_BRACKET
        72 => Some(0x30),  // RIGHT_BRACKET
        73 => Some(0x31),  // BACKSLASH
        74 => Some(0x33),  // SEMICOLON
        75 => Some(0x34),  // APOSTROPHE
        68 => Some(0x35),  // GRAVE
        55 => Some(0x36),  // COMMA
        56 => Some(0x37),  // PERIOD
        76 => Some(0x38),  // SLASH
        115 => Some(0x39), // CAPS_LOCK
        120 => Some(0x46), // SYSRQ / PRINT_SCREEN
        124 => Some(0x49), // INSERT
        122 => Some(0x4A), // MOVE_HOME
        92 => Some(0x4B),  // PAGE_UP
        112 => Some(0x4C), // FORWARD_DEL
        123 => Some(0x4D), // MOVE_END
        93 => Some(0x4E),  // PAGE_DOWN
        22 => Some(0x4F),  // DPAD_RIGHT
        21 => Some(0x50),  // DPAD_LEFT
        20 => Some(0x51),  // DPAD_DOWN
        19 => Some(0x52),  // DPAD_UP
        // 修饰键
        113 => Some(0xE0), // CTRL_LEFT
        59 => Some(0xE1),  // SHIFT_LEFT
        57 => Some(0xE2),  // ALT_LEFT
        117 => Some(0xE3), // META_LEFT
        114 => Some(0xE4), // CTRL_RIGHT
        60 => Some(0xE5),  // SHIFT_RIGHT
        58 => Some(0xE6),  // ALT_RIGHT
        118 => Some(0xE7), // META_RIGHT
        _ => None,
    }
}

/// 将常用虚拟按键名称（如 `"W"`, `"SHIFT"`, `"ESC"`, `"CTRL"`, `"F5"`）解析为标准 HID Usage ID，
/// 供 Android 可拖拽自定义游戏悬浮按钮面板直接发送按键。
pub fn named_key_to_hid_usage(name: &str) -> Option<u16> {
    let upper = name.trim().to_ascii_uppercase();
    if upper.len() == 1 {
        let b = upper.as_bytes()[0];
        if b.is_ascii_uppercase() {
            return Some(u16::from(b - b'A') + 0x04);
        }
        if (b'1'..=b'9').contains(&b) {
            return Some(u16::from(b - b'1') + 0x1E);
        }
        if b == b'0' {
            return Some(0x27);
        }
    }
    match upper.as_str() {
        "ENTER" | "RETURN" => Some(0x28),
        "ESC" | "ESCAPE" => Some(0x29),
        "BACKSPACE" | "BS" => Some(0x2A),
        "TAB" => Some(0x2B),
        "SPACE" => Some(0x2C),
        "UP" => Some(0x52),
        "DOWN" => Some(0x51),
        "LEFT" => Some(0x50),
        "RIGHT" => Some(0x4F),
        "CTRL" | "LCTRL" => Some(0xE0),
        "SHIFT" | "LSHIFT" => Some(0xE1),
        "ALT" | "LALT" => Some(0xE2),
        "WIN" | "META" | "CMD" => Some(0xE3),
        "F1" => Some(0x3A),
        "F2" => Some(0x3B),
        "F3" => Some(0x3C),
        "F4" => Some(0x3D),
        "F5" => Some(0x3E),
        "F6" => Some(0x3F),
        "F7" => Some(0x40),
        "F8" => Some(0x41),
        "F9" => Some(0x42),
        "F10" => Some(0x43),
        "F11" => Some(0x44),
        "F12" => Some(0x45),
        _ => None,
    }
}
