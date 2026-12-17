//! 静帧无损补丁（Still Lossless Patch）零 serde 紧凑二进制容器编解码。
//!
//! 承载主控端画面由动转静后的局部脏区无损快照（当前编码支持 `QOI`），
//! 通过视频平面 `FrameFlags::STILL_LOSSLESS_PATCH` 严格按 `frame_seq` 有序传输，
//! 彻底解决无硬件 4:4:4 显卡在 4:2:0 下静态红蓝细字发虚的问题。
//!
//! @author kongweiguang

use crate::error::ProtocolError;

/// 静帧无损补丁容器固定魔数（`"NNLP"`）。
pub const STILL_PATCH_MAGIC: [u8; 4] = *b"NNLP";
/// 静帧无损补丁容器协议版本号。
pub const STILL_PATCH_VERSION: u8 = 1;
/// 静帧无损补丁默认单次体积软预算（400 KiB），超预算时由发送端自动放弃以防阻塞发送队列。
pub const DEFAULT_STILL_PATCH_BUDGET_BYTES: usize = 400 * 1024;
/// 静帧无损补丁线缆硬上限（2 MiB），严防恶意大包触发无界内存分配。
pub const MAX_STILL_PATCH_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;
/// 单帧静帧无损补丁允许的最大分块矩形数量。
pub const MAX_STILL_PATCH_TILES: usize = 64;
/// 静帧无损补丁固定帧头长度：`magic(4) + version(1) + encoding(1) + full_w(4) + full_h(4) + tile_count(2) = 16`。
pub const STILL_PATCH_HEADER_BYTES: usize = 16;
/// 每个分块矩形固定元数据头长度：`x(4) + y(4) + w(4) + h(4) + payload_len(4) = 20`。
pub const STILL_PATCH_TILE_HEADER_BYTES: usize = 20;

/// 静帧无损补丁分块载荷编码格式。
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum StillPatchEncoding {
    /// QOI（Quite OK Image）极速无损编码，天然契合桌面纯色背景与锐利文字。
    Qoi = 1,
}

impl StillPatchEncoding {
    /// 从线缆单字节解析编码格式，拒绝未知值。
    pub fn from_byte(raw: u8) -> Result<Self, ProtocolError> {
        match raw {
            1 => Ok(Self::Qoi),
            other => Err(ProtocolError::InvalidTag {
                kind: "still_patch_encoding",
                tag: other,
            }),
        }
    }
}

/// 静帧无损补丁中的单个脏区矩形分块。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StillLosslessTile {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub payload: Vec<u8>,
}

/// 完整的一帧静帧无损补丁线缆容器。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StillLosslessPatch {
    pub encoding: StillPatchEncoding,
    pub full_width: u32,
    pub full_height: u32,
    pub tiles: Vec<StillLosslessTile>,
}

impl StillLosslessPatch {
    /// 校验补丁尺寸、分块坐标不越界且总编码体积在协议上限内。
    pub fn validate(&self) -> Result<usize, ProtocolError> {
        if self.full_width == 0 || self.full_height == 0 {
            return Err(ProtocolError::InvalidPayload {
                reason: "静帧无损补丁画布宽高不能为 0".to_owned(),
            });
        }
        if self.tiles.is_empty() || self.tiles.len() > MAX_STILL_PATCH_TILES {
            return Err(ProtocolError::InvalidPayload {
                reason: format!(
                    "静帧无损补丁分块数必须位于 1..={MAX_STILL_PATCH_TILES}，实际 {}",
                    self.tiles.len()
                ),
            });
        }
        let mut total_bytes = STILL_PATCH_HEADER_BYTES;
        for tile in &self.tiles {
            if tile.width == 0 || tile.height == 0 || tile.payload.is_empty() {
                return Err(ProtocolError::InvalidPayload {
                    reason: "静帧无损补丁分块宽高与载荷均不能为空".to_owned(),
                });
            }
            let right = tile
                .x
                .checked_add(tile.width)
                .ok_or_else(|| ProtocolError::InvalidPayload {
                    reason: "静帧无损补丁分块 X 坐标溢出".to_owned(),
                })?;
            let bottom = tile
                .y
                .checked_add(tile.height)
                .ok_or_else(|| ProtocolError::InvalidPayload {
                    reason: "静帧无损补丁分块 Y 坐标溢出".to_owned(),
                })?;
            if right > self.full_width || bottom > self.full_height {
                return Err(ProtocolError::InvalidPayload {
                    reason: format!(
                        "静帧无损补丁分块 ({},{},{}x{}) 超出画布 {}x{}",
                        tile.x, tile.y, tile.width, tile.height, self.full_width, self.full_height
                    ),
                });
            }
            total_bytes = total_bytes
                .checked_add(STILL_PATCH_TILE_HEADER_BYTES)
                .and_then(|v| v.checked_add(tile.payload.len()))
                .ok_or(ProtocolError::PayloadTooLarge {
                    max: MAX_STILL_PATCH_PAYLOAD_BYTES,
                    actual: usize::MAX,
                })?;
            if total_bytes > MAX_STILL_PATCH_PAYLOAD_BYTES {
                return Err(ProtocolError::PayloadTooLarge {
                    max: MAX_STILL_PATCH_PAYLOAD_BYTES,
                    actual: total_bytes,
                });
            }
        }
        Ok(total_bytes)
    }

    /// 零 serde 编码写入调用方复用缓冲区（大端二进制布局）。
    pub fn encode_into(&self, out: &mut Vec<u8>) -> Result<(), ProtocolError> {
        let total = self.validate()?;
        out.clear();
        out.reserve(total);
        out.extend_from_slice(&STILL_PATCH_MAGIC);
        out.push(STILL_PATCH_VERSION);
        out.push(self.encoding as u8);
        out.extend_from_slice(&self.full_width.to_be_bytes());
        out.extend_from_slice(&self.full_height.to_be_bytes());
        out.extend_from_slice(&(self.tiles.len() as u16).to_be_bytes());
        for tile in &self.tiles {
            out.extend_from_slice(&tile.x.to_be_bytes());
            out.extend_from_slice(&tile.y.to_be_bytes());
            out.extend_from_slice(&tile.width.to_be_bytes());
            out.extend_from_slice(&tile.height.to_be_bytes());
            out.extend_from_slice(&(tile.payload.len() as u32).to_be_bytes());
            out.extend_from_slice(&tile.payload);
        }
        Ok(())
    }

    /// 便捷编码为新字节向量。
    pub fn to_bytes(&self) -> Result<Vec<u8>, ProtocolError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 从线缆字节切片解码静帧无损补丁，严格校验魔数、版本、边界与无尾随垃圾字节。
    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < STILL_PATCH_HEADER_BYTES {
            return Err(ProtocolError::BufferTooShort {
                expected: STILL_PATCH_HEADER_BYTES,
                actual: bytes.len(),
            });
        }
        if bytes.len() > MAX_STILL_PATCH_PAYLOAD_BYTES {
            return Err(ProtocolError::PayloadTooLarge {
                max: MAX_STILL_PATCH_PAYLOAD_BYTES,
                actual: bytes.len(),
            });
        }
        if bytes[0..4] != STILL_PATCH_MAGIC {
            return Err(ProtocolError::InvalidPayload {
                reason: "静帧无损补丁魔数不匹配".to_owned(),
            });
        }
        let version = bytes[4];
        if version != STILL_PATCH_VERSION {
            return Err(ProtocolError::UnsupportedVersion {
                expected: u16::from(STILL_PATCH_VERSION),
                actual: u16::from(version),
            });
        }
        let encoding = StillPatchEncoding::from_byte(bytes[5])?;
        let full_width = u32::from_be_bytes(bytes[6..10].try_into().expect("4 bytes"));
        let full_height = u32::from_be_bytes(bytes[10..14].try_into().expect("4 bytes"));
        let tile_count = u16::from_be_bytes(bytes[14..16].try_into().expect("2 bytes")) as usize;
        if tile_count == 0 || tile_count > MAX_STILL_PATCH_TILES {
            return Err(ProtocolError::InvalidPayload {
                reason: format!("非法静帧无损补丁分块数量: {tile_count}"),
            });
        }

        let mut offset = STILL_PATCH_HEADER_BYTES;
        let mut tiles = Vec::with_capacity(tile_count);
        for _ in 0..tile_count {
            let tile_hdr_end = offset.checked_add(STILL_PATCH_TILE_HEADER_BYTES).ok_or(
                ProtocolError::BufferTooShort {
                    expected: usize::MAX,
                    actual: bytes.len(),
                },
            )?;
            if tile_hdr_end > bytes.len() {
                return Err(ProtocolError::BufferTooShort {
                    expected: tile_hdr_end,
                    actual: bytes.len(),
                });
            }
            let x = u32::from_be_bytes(bytes[offset..offset + 4].try_into().expect("4 bytes"));
            let y =
                u32::from_be_bytes(bytes[offset + 4..offset + 8].try_into().expect("4 bytes"));
            let width =
                u32::from_be_bytes(bytes[offset + 8..offset + 12].try_into().expect("4 bytes"));
            let height =
                u32::from_be_bytes(bytes[offset + 12..offset + 16].try_into().expect("4 bytes"));
            let payload_len =
                u32::from_be_bytes(bytes[offset + 16..offset + 20].try_into().expect("4 bytes"))
                    as usize;
            let payload_end =
                tile_hdr_end
                    .checked_add(payload_len)
                    .ok_or(ProtocolError::BufferTooShort {
                        expected: usize::MAX,
                        actual: bytes.len(),
                    })?;
            if payload_end > bytes.len() {
                return Err(ProtocolError::BufferTooShort {
                    expected: payload_end,
                    actual: bytes.len(),
                });
            }
            tiles.push(StillLosslessTile {
                x,
                y,
                width,
                height,
                payload: bytes[tile_hdr_end..payload_end].to_vec(),
            });
            offset = payload_end;
        }
        if offset != bytes.len() {
            return Err(ProtocolError::InvalidPayload {
                reason: format!(
                    "静帧无损补丁包含尾随垃圾字节：已消费 {offset}，总长 {}",
                    bytes.len()
                ),
            });
        }
        let patch = Self {
            encoding,
            full_width,
            full_height,
            tiles,
        };
        patch.validate()?;
        Ok(patch)
    }
}
