//! `[U6]` UU L3 首包随机长度填充混淆器（对抗 DPI/校园网按首包长度特征限速）。

/// 帧头魔数：用于对端无歧义识别并剥离随机填充尾段。
pub const OBFS_PAD_MAGIC: [u8; 2] = [0x55, 0x50]; // "UP"

/// 首包随机长度填充生成器（零外部 RNG 依赖，使用确定性可测 SplitMix64 混合时钟/种子）。
#[derive(Clone, Debug)]
pub struct FirstPacketObfsPadder {
    enabled: bool,
    min_len: u16,
    max_len: u16,
    state: u64,
}

impl FirstPacketObfsPadder {
    pub fn new(enabled: bool, min_len: u16, max_len: u16, seed: u64) -> Self {
        let clamped_max = max_len.min(512);
        let clamped_min = min_len.min(clamped_max);
        Self {
            enabled,
            min_len: clamped_min,
            max_len: clamped_max,
            state: seed ^ 0x9E37_79B9_7F4A_7C15,
        }
    }

    pub fn reconfigure(&mut self, enabled: bool, min_len: u16, max_len: u16) {
        self.enabled = enabled;
        self.max_len = max_len.min(512);
        self.min_len = min_len.min(self.max_len);
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// 包装首包载荷：关闭开关时零拷贝/原样返回；开启时附加 `[MAGIC(2)][payload_len(u16 BE)][payload][rand_pad]`。
    pub fn wrap_first_packet(&mut self, payload: &[u8]) -> Vec<u8> {
        if !self.enabled || payload.len() > usize::from(u16::MAX) {
            return payload.to_vec();
        }
        let span = u64::from(self.max_len.saturating_sub(self.min_len)) + 1;
        let pad_len = usize::from(self.min_len) + (self.next_u64() % span) as usize;
        let mut out = Vec::with_capacity(4 + payload.len() + pad_len);
        out.extend_from_slice(&OBFS_PAD_MAGIC);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        out.extend_from_slice(payload);
        for _ in 0..pad_len {
            out.push((self.next_u64() & 0xFF) as u8);
        }
        out
    }

    /// 剥离首包填充；若未带合法填充魔数则原样透传，保证对旧端向后兼容。
    pub fn unwrap_first_packet(frame: &[u8]) -> &[u8] {
        if frame.len() < 4 || frame[0..2] != OBFS_PAD_MAGIC {
            return frame;
        }
        let payload_len = usize::from(u16::from_be_bytes([frame[2], frame[3]]));
        if 4 + payload_len <= frame.len() {
            &frame[4..4 + payload_len]
        } else {
            frame
        }
    }
}
