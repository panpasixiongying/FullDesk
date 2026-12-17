//! Fork 保留区与协议接缝静态审计：快速失败地锁死特性位范围、流标签与迁移落点。
//!
//! @author kongweiguang

use std::{collections::BTreeSet, error::Error, fs, path::Path};

use regex::Regex;

/// 检查 Fork 协议保留区与关键迁移文件，防止上游同步时无声回退。
pub fn check(root: &Path) -> Result<(), Box<dyn Error>> {
    let required = [
        "crates/protocol/src/fork/features.rs",
        "crates/protocol/src/fork/stream.rs",
        "crates/protocol/src/fork/message.rs",
        "crates/protocol/tests/fork_stream_contract.rs",
        "crates/transport/tests/fork_stream_channel.rs",
    ];
    for file in required {
        if !root.join(file).is_file() {
            return Err(format!("fork-audit 缺少必需文件：{file}").into());
        }
    }

    let features = fs::read_to_string(root.join(required[0]))?;
    let bit_re = Regex::new(r"pub const (FEAT_FORK_[A-Z0-9_]+): u64 = 1 << (\d+);")?;
    let mut bits = BTreeSet::new();
    let mut stream_bit = None;
    for captures in bit_re.captures_iter(&features) {
        let name = &captures[1];
        let bit: u32 = captures[2].parse()?;
        if !(48..=63).contains(&bit) {
            return Err(format!("{name} 使用了保留区 48..=63 之外的位置 {bit}").into());
        }
        if !bits.insert(bit) {
            return Err(format!("Fork 特性位重复：{bit}").into());
        }
        if name == "FEAT_FORK_STREAM" {
            stream_bit = Some(bit);
        }
    }
    if bits.len() < 6 {
        return Err("fork-audit 未在 features.rs 发现完整特性位定义".into());
    }
    if stream_bit != Some(53) {
        return Err("FEAT_FORK_STREAM 必须固定为 bit 53".into());
    }

    let stream = fs::read_to_string(root.join(required[1]))?;
    if !stream.contains("pub const FORK_STREAM_TAG: u8 = 0x80;") {
        return Err("FORK_STREAM_TAG 必须固定为 0x80".into());
    }
    let msg_start = stream
        .find("pub mod message_type {")
        .ok_or("未找到 message_type 模块")?;
    let msg_tail = &stream[msg_start..];
    let msg_end = msg_tail.find("\n}").ok_or("message_type 模块未闭合")?;
    let msg_block = &msg_tail[..msg_end];
    let msg_re = Regex::new(r"pub const ([A-Z0-9_]+): u16 = 0x([0-9A-Fa-f]+);")?;
    let mut message_types = BTreeSet::new();
    for captures in msg_re.captures_iter(msg_block) {
        let value = u16::from_str_radix(&captures[2], 16)?;
        if value == 0 || !message_types.insert(value) {
            return Err(format!("Fork message_type 非法或重复：{value:#06x}").into());
        }
    }
    if message_types.len() < 7 {
        return Err("Fork Stream 消息类型登记少于已迁移的 7 类".into());
    }

    let control_ext = fs::read_to_string(root.join("crates/protocol/src/control_ext.rs"))?;
    if !control_ext.contains("crate::fork::features::FEAT_FORK_STREAM") {
        return Err("KNOWN_FEATURE_BITS 未接入 FEAT_FORK_STREAM".into());
    }

    let datagram = fs::read_to_string(root.join("crates/protocol/src/datagram.rs"))?;
    if !datagram.contains("const TAG_GAMEPAD_STATE: u8 = 0x80;")
        || !datagram.contains("const TAG_GAMEPAD_STATE_LEGACY: u8 = 0x07;")
        || !datagram.contains("TAG_GAMEPAD_STATE | TAG_GAMEPAD_STATE_LEGACY")
    {
        return Err("手柄 Datagram 必须使用 0x80 发送并保留 0x07 解码兼容".into());
    }

    Ok(())
}
