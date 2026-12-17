//! 挑战响应鉴权证明摘要纯函数（自 `nndesk-application` 下沉，供桌面、移动端与浏览器 WASM 主控端共享）。
//!
//! @author kongweiguang

/// 计算挑战响应 BLAKE3 证明摘要，确保 PIN 或无人值守凭据不以明文形式在线缆上传输。
///
/// 设计原因：下沉到协议层后，不依赖 `tokio` 的浏览器/移动端也能复用同一算法，杜绝多端各写一份导致鉴权漂移；
/// 约束：域分隔前缀 `nndesk-auth-v1:` 与字段顺序属于线缆契约，严禁修改。
pub fn compute_auth_proof_digest(
    server_nonce: &[u8; 32],
    client_nonce: &[u8; 16],
    credential: &[u8],
) -> Vec<u8> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"nndesk-auth-v1:");
    hasher.update(server_nonce);
    hasher.update(client_nonce);
    hasher.update(credential);
    hasher.finalize().as_bytes().to_vec()
}

/// 旧版口令派生转录辅助（非 PAKE：仅把口令作为 BLAKE3 keyed hash 的密钥，保留用于旧测试与线缆兼容）。
/// 新的双向口令认证握手请使用本文件的 `spake2_*` 系列函数。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Spake2HandshakeTranscript {
    pub server_nonce: [u8; 32],
    pub client_nonce: [u8; 16],
    pub client_ephemeral: [u8; 32],
    pub server_ephemeral: [u8; 32],
}

impl Spake2HandshakeTranscript {
    /// 基于口令与双方随机/临时公钥材料派生 32 字节双向会话根密钥。
    pub fn derive_session_key(&self, passphrase: &[u8]) -> [u8; 32] {
        let mut pw_hasher = blake3::Hasher::new();
        pw_hasher.update(b"nndesk-spake2-pw-v1:");
        pw_hasher.update(passphrase);
        let pw_key = *pw_hasher.finalize().as_bytes();

        let mut h = blake3::Hasher::new_keyed(&pw_key);
        h.update(b"nndesk-spake2-transcript-v1:");
        h.update(&self.server_nonce);
        h.update(&self.client_nonce);
        h.update(&self.client_ephemeral);
        h.update(&self.server_ephemeral);
        *h.finalize().as_bytes()
    }

    /// 计算主控端密钥确认 MAC（供被控端常量时间核验）。
    pub fn client_confirmation_mac(&self, session_key: &[u8; 32]) -> [u8; 32] {
        let mut h = blake3::Hasher::new_keyed(session_key);
        h.update(b"nndesk-spake2-confirm-client-v1:");
        h.update(&self.client_ephemeral);
        h.update(&self.server_ephemeral);
        *h.finalize().as_bytes()
    }

    /// 计算被控端密钥确认 MAC（供主控端常量时间核验，防伪造被控端）。
    pub fn server_confirmation_mac(&self, session_key: &[u8; 32]) -> [u8; 32] {
        let mut h = blake3::Hasher::new_keyed(session_key);
        h.update(b"nndesk-spake2-confirm-server-v1:");
        h.update(&self.server_ephemeral);
        h.update(&self.client_ephemeral);
        *h.finalize().as_bytes()
    }

    /// 常量时间比对 32 字节确认 MAC，防止时序侧信道泄露。
    pub fn verify_mac_constant_time(expected: &[u8; 32], provided: &[u8]) -> bool {
        if provided.len() != 32 {
            return false;
        }
        let mut diff = 0u8;
        for (a, b) in expected.iter().zip(provided.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }
}

use curve25519_dalek::{
    constants::RISTRETTO_BASEPOINT_POINT,
    ristretto::{CompressedRistretto, RistrettoPoint},
    scalar::Scalar,
};

/// 真实 SPAKE2（Ristretto255）双方公开消息长度（32 字节压缩点编码）。
pub const SPAKE2_MESSAGE_BYTES: usize = 32;

fn spake2_expand(domain: &[u8], data: &[u8]) -> [u8; 64] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain);
    hasher.update(data);
    let mut out = [0u8; 64];
    hasher.finalize_xof().fill(&mut out);
    out
}

fn spake2_password_scalar(passphrase: &[u8]) -> Scalar {
    Scalar::from_bytes_mod_order_wide(&spake2_expand(b"nndesk-spake2-pw-v1:", passphrase))
}

fn spake2_generator(label: &[u8]) -> RistrettoPoint {
    RistrettoPoint::from_uniform_bytes(&spake2_expand(b"nndesk-spake2-point-v1:", label))
}

fn spake2_ephemeral_scalar() -> Result<Scalar, &'static str> {
    for _ in 0..8 {
        let mut buf = [0u8; 64];
        getrandom::fill(&mut buf).map_err(|_| "SPAKE2_RNG_FAILED")?;
        let scalar = Scalar::from_bytes_mod_order_wide(&buf);
        if scalar != Scalar::ZERO {
            return Ok(scalar);
        }
    }
    Err("SPAKE2_RNG_FAILED")
}

fn spake2_decompress(message: &[u8; SPAKE2_MESSAGE_BYTES]) -> Result<RistrettoPoint, &'static str> {
    CompressedRistretto(*message)
        .decompress()
        .ok_or("SPAKE2_INVALID_MESSAGE")
}

/// 客户端（发起方）第一轮状态：保存临时标量并输出公开消息 `X = x*G + w*M`。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Spake2ClientState {
    secret: Scalar,
    pub message: [u8; SPAKE2_MESSAGE_BYTES],
}

/// 服务端（响应方）第一轮状态：保存临时标量并输出公开消息 `Y = y*G + w*N`。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Spake2ServerState {
    secret: Scalar,
    pub message: [u8; SPAKE2_MESSAGE_BYTES],
}

/// 完成 SPAKE2 后得到的 32 字节高熵会话根密钥与双向确认 MAC。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Spake2SessionKey {
    key: [u8; 32],
}

impl Spake2SessionKey {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.key
    }

    /// 主控端/客户端密钥确认 MAC（绑定双方公开消息与上下文，防中间人转发）。
    pub fn client_confirmation_mac(&self, context: &[u8]) -> [u8; 32] {
        let mut h = blake3::Hasher::new_keyed(&self.key);
        h.update(b"nndesk-spake2-confirm-client-v1:");
        h.update(context);
        *h.finalize().as_bytes()
    }

    /// 被控端/服务端密钥确认 MAC。
    pub fn server_confirmation_mac(&self, context: &[u8]) -> [u8; 32] {
        let mut h = blake3::Hasher::new_keyed(&self.key);
        h.update(b"nndesk-spake2-confirm-server-v1:");
        h.update(context);
        *h.finalize().as_bytes()
    }

    pub fn verify_mac_constant_time(expected: &[u8; 32], provided: &[u8]) -> bool {
        Spake2HandshakeTranscript::verify_mac_constant_time(expected, provided)
    }
}

/// 客户端发起 SPAKE2：`X = x*G + w*M`（w 为由口令推导的标量，不落线缆）。
pub fn spake2_client_start(passphrase: &[u8]) -> Result<Spake2ClientState, &'static str> {
    let secret = spake2_ephemeral_scalar()?;
    let password = spake2_password_scalar(passphrase);
    let point = (RISTRETTO_BASEPOINT_POINT * secret) + (spake2_generator(b"M") * password);
    Ok(Spake2ClientState {
        secret,
        message: point.compress().to_bytes(),
    })
}

/// 服务端响应 SPAKE2：`Y = y*G + w*N`。
pub fn spake2_server_start(passphrase: &[u8]) -> Result<Spake2ServerState, &'static str> {
    let secret = spake2_ephemeral_scalar()?;
    let password = spake2_password_scalar(passphrase);
    let point = (RISTRETTO_BASEPOINT_POINT * secret) + (spake2_generator(b"N") * password);
    Ok(Spake2ServerState {
        secret,
        message: point.compress().to_bytes(),
    })
}

impl Spake2ClientState {
    /// 客户端用自己口令与对方 `Y` 完成计算：`K = x * (Y - w*N)`。
    pub fn finish(
        self,
        passphrase: &[u8],
        server_message: &[u8; SPAKE2_MESSAGE_BYTES],
        context: &[u8],
    ) -> Result<Spake2SessionKey, &'static str> {
        let password = spake2_password_scalar(passphrase);
        let client_message = self.message;
        let peer = spake2_decompress(server_message)?;
        let shared = (peer - (spake2_generator(b"N") * password)) * self.secret;
        let mut h = blake3::Hasher::new();
        h.update(b"nndesk-spake2-key-v1:");
        h.update(&shared.compress().to_bytes());
        h.update(&client_message);
        h.update(server_message);
        h.update(&(context.len() as u64).to_le_bytes());
        h.update(context);
        Ok(Spake2SessionKey {
            key: *h.finalize().as_bytes(),
        })
    }
}

impl Spake2ServerState {
    /// 服务端用自己口令与对方 `X` 完成计算：`K = y * (X - w*M)`。
    pub fn finish(
        self,
        passphrase: &[u8],
        client_message: &[u8; SPAKE2_MESSAGE_BYTES],
        context: &[u8],
    ) -> Result<Spake2SessionKey, &'static str> {
        let password = spake2_password_scalar(passphrase);
        let server_message = self.message;
        let peer = spake2_decompress(client_message)?;
        let shared = (peer - (spake2_generator(b"M") * password)) * self.secret;
        let mut h = blake3::Hasher::new();
        h.update(b"nndesk-spake2-key-v1:");
        h.update(&shared.compress().to_bytes());
        h.update(client_message);
        h.update(&server_message);
        h.update(&(context.len() as u64).to_le_bytes());
        h.update(context);
        Ok(Spake2SessionKey {
            key: *h.finalize().as_bytes(),
        })
    }
}
