//! 纯 Rust RFC 6238 TOTP 双因素认证（2FA）与 RFC 7636 PKCE SHA-256 原语。
//!
//! 零额外外部加密依赖：完整实现 RFC 4648 Base32、RFC 3174 SHA-1、RFC 2104 HMAC-SHA1、
//! RFC 4226 HOTP、RFC 6238 TOTP（30 秒步长、6 位数字、±1 步长时钟容错、恒定时间比对）
//! 及 RFC 6234 SHA-256（供 MaxKey/OIDC PKCE `S256` 质询派生）。

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

use crate::{error::ServerError, security::constant_time_eq};

/// 默认 TOTP 时间步长（30 秒）。
pub const TOTP_PERIOD_SECS: u64 = 30;
/// 默认 TOTP 验证码位数（6 位）。
pub const TOTP_DIGITS: u32 = 6;
/// 允许的前后时钟漂移步数（±1 步 = ±30 秒）。
pub const TOTP_SKEW_STEPS: i64 = 1;

const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// 生成 20 字节（160 bit）密码学随机 TOTP 密钥并编码为无填充 Base32 字符串。
pub fn generate_totp_secret_b32() -> Result<String, ServerError> {
    let mut secret = [0u8; 20];
    getrandom::fill(&mut secret)
        .map_err(|err| ServerError::Crypto(format!("生成 TOTP 随机密钥失败：{err}")))?;
    Ok(base32_encode(&secret))
}

/// 生成标准 `otpauth://totp/...` 二维码 URI，兼容 Google / Microsoft Authenticator 与 Bitwarden。
pub fn build_otpauth_uri(issuer: &str, username: &str, secret_b32: &str) -> String {
    let enc_issuer = percent_encode_uri_component(issuer);
    let enc_user = percent_encode_uri_component(username);
    format!(
        "otpauth://totp/{enc_issuer}:{enc_user}?secret={secret_b32}&issuer={enc_issuer}&algorithm=SHA1&digits={TOTP_DIGITS}&period={TOTP_PERIOD_SECS}"
    )
}

/// 在给定 Unix 秒时刻计算 RFC 6238 TOTP 6 位验证码（SHA-1，30 秒步长）。
pub fn compute_totp_code(secret_b32: &str, unix_secs: u64) -> Result<String, ServerError> {
    let secret = base32_decode(secret_b32)?;
    let counter = unix_secs / TOTP_PERIOD_SECS;
    Ok(format_hotp_code(&secret, counter, TOTP_DIGITS))
}

/// 计算指定位数的 HOTP/TOTP 数值字符串（支持 RFC 6238 8 位测试向量校验）。
pub fn format_hotp_code(secret: &[u8], counter: u64, digits: u32) -> String {
    let mac = hmac_sha1(secret, &counter.to_be_bytes());
    let offset = (mac[19] & 0x0f) as usize;
    let bin_code = ((u32::from(mac[offset] & 0x7f)) << 24)
        | (u32::from(mac[offset + 1]) << 16)
        | (u32::from(mac[offset + 2]) << 8)
        | u32::from(mac[offset + 3]);
    let modulo = 10u32.pow(digits);
    let value = bin_code % modulo;
    format!("{value:0width$}", width = digits as usize)
}

/// 恒定时间核验用户提交的 6 位 TOTP 验证码（支持 ±1 步长即 ±30 秒时钟偏移）。
pub fn verify_totp_code(secret_b32: &str, candidate: &str, unix_secs: u64) -> Result<bool, ServerError> {
    let normalized: String = candidate
        .chars()
        .filter(|ch| ch.is_ascii_digit())
        .collect();
    if normalized.len() != TOTP_DIGITS as usize {
        return Ok(false);
    }
    let secret = base32_decode(secret_b32)?;
    let base_step = (unix_secs / TOTP_PERIOD_SECS) as i64;
    let mut matched = false;
    for delta in -TOTP_SKEW_STEPS..=TOTP_SKEW_STEPS {
        if let Ok(step) = u64::try_from(base_step + delta) {
            let expected = format_hotp_code(&secret, step, TOTP_DIGITS);
            if constant_time_eq(normalized.as_bytes(), expected.as_bytes()) {
                matched = true;
            }
        }
    }
    Ok(matched)
}

/// RFC 4648 无填充大写 Base32 编码。
pub fn base32_encode(input: &[u8]) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity((input.len() * 8).div_ceil(5));
    let mut buffer: u32 = 0;
    let mut bits_left: u8 = 0;
    for &byte in input {
        buffer = (buffer << 8) | u32::from(byte);
        bits_left += 8;
        while bits_left >= 5 {
            bits_left -= 5;
            let idx = ((buffer >> bits_left) & 0x1f) as usize;
            out.push(BASE32_ALPHABET[idx] as char);
        }
    }
    if bits_left > 0 {
        let idx = ((buffer << (5 - bits_left)) & 0x1f) as usize;
        out.push(BASE32_ALPHABET[idx] as char);
    }
    out
}

/// RFC 4648 Base32 解码（忽略空白、连字符与尾部 `=` 填充）。
pub fn base32_decode(encoded: &str) -> Result<Vec<u8>, ServerError> {
    let mut out = Vec::with_capacity(encoded.len() * 5 / 8);
    let mut buffer: u32 = 0;
    let mut bits_left: u8 = 0;
    for ch in encoded.bytes() {
        if ch == b'=' || ch == b' ' || ch == b'-' || ch == b'\n' || ch == b'\r' {
            continue;
        }
        let val = match ch.to_ascii_uppercase() {
            b'A'..=b'Z' => ch.to_ascii_uppercase() - b'A',
            b'2'..=b'7' => (ch - b'2') + 26,
            _ => {
                return Err(ServerError::Crypto("TOTP Base32 密钥包含非法字符".to_owned()));
            }
        };
        buffer = (buffer << 5) | u32::from(val);
        bits_left += 5;
        if bits_left >= 8 {
            bits_left -= 8;
            out.push(((buffer >> bits_left) & 0xff) as u8);
        }
    }
    if out.is_empty() {
        return Err(ServerError::Crypto("TOTP 密钥为空".to_owned()));
    }
    Ok(out)
}

/// 计算 RFC 2104 HMAC-SHA1（20 字节）。
pub fn hmac_sha1(key: &[u8], message: &[u8]) -> [u8; 20] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha1_digest(key);
        key_block[..20].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut o_key_pad = [0u8; 64];
    let mut i_key_pad = [0u8; 64];
    for i in 0..64 {
        o_key_pad[i] = key_block[i] ^ 0x5c;
        i_key_pad[i] = key_block[i] ^ 0x36;
    }
    let mut inner = Vec::with_capacity(64 + message.len());
    inner.extend_from_slice(&i_key_pad);
    inner.extend_from_slice(message);
    let inner_hash = sha1_digest(&inner);

    let mut outer = Vec::with_capacity(64 + 20);
    outer.extend_from_slice(&o_key_pad);
    outer.extend_from_slice(&inner_hash);
    sha1_digest(&outer)
}

/// 纯 Rust RFC 3174 SHA-1 摘要（仅用于 RFC 6238 TOTP HMAC-SHA1，绝不用于密码哈希）。
pub fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xefcd_ab89;
    let mut h2: u32 = 0x98ba_dcfe;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xc3d2_e1f0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdcu32),
                _ => (b ^ c ^ d, 0xca62_c1d6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

/// 纯 Rust RFC 6234 SHA-256（供 MaxKey / OIDC PKCE `S256` challenge 计算）。
pub fn sha256_digest(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// 根据 PKCE `code_verifier` 派生标准 `S256` `code_challenge`。
pub fn pkce_s256_challenge(code_verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(sha256_digest(code_verifier.as_bytes()))
}

fn percent_encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}
