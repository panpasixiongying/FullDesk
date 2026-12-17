//! `[N8]` NN 四级置信界自适应 RS-FEC 纠错引擎（纯 Rust 零 `unsafe` 实现）。
//!
//! 1. **按链路类型自动开关**：`DirectLan`（局域网/回环）强制返回 `BypassLan` 零编码，立省 15%~25% 带宽；
//! 2. **95% 单侧置信界平滑冗余（`select_confidence_fec_policy`）**：
//!    在样本较少时按 Wilson 95% 单侧置信上界（`z = 1.645`）偏保守估算丢包率，
//!    并按二项分布尾概率求解满足目标残余丢包（如 `0.1%`）所需的最小校验片数，无 40ms 重排延迟；
//! 3. **四级工厂 `select_fec_policy`**：
//!    - `Direct`：公网低丢包非关键帧，直通不加冗余；
//!    - `DupKeyframe`：公网弱网下的关键帧（IDR），2x 纯复制冗余；
//!    - `Xor`：公网轻度丢包，单校验包 XOR 纠错；
//!    - `RsGf256`：公网中重度丢包，真 **Reed-Solomon GF(256)**（本原多项式 `0x11D`），
//!      采用 Cauchy 编码矩阵 + 高斯消元逆矩阵解码，支持恢复任意 `<= parity_shards` 个丢失分片。

// @author kongweiguang
use nndesk_domain::{FecTierKind, TransportPathKind};
use thiserror::Error;

/// GF(256) 本原多项式 `x^8 + x^4 + x^3 + x^2 + 1`（与 UU `GrpRSCoder` 一致）。
pub const GF256_POLY: u16 = 0x11D;

#[derive(Debug, Error, Eq, PartialEq)]
pub enum FecError {
    #[error("无效的分片参数：data_shards={data_shards}, parity_shards={parity_shards}")]
    InvalidShardConfig {
        data_shards: usize,
        parity_shards: usize,
    },
    #[error("所有输入分片必须等长且非空")]
    MismatchedShardLength,
    #[error("可用分片不足：需要至少 {needed} 个，当前仅有 {available} 个")]
    InsufficientShards { needed: usize, available: usize },
    #[error("矩阵奇异，无法完成 GF(256) 求逆")]
    SingularMatrix,
}

/// 计算二项分布 `Binomial(n, p)` 超过 `max_recoverable` 个丢包的尾概率 `P(X > max_recoverable)`。
pub fn binomial_tail_unrecoverable(n: usize, max_recoverable: usize, p: f64) -> f64 {
    let p = p.clamp(0.0, 1.0);
    if n == 0 || p <= 0.0 || max_recoverable >= n {
        return 0.0;
    }
    if p >= 1.0 {
        return 1.0;
    }
    let q = 1.0 - p;
    // 从 k = 0 递推计算 P(X = k)，避免大阶乘溢出
    let mut pmf = q.powi(n as i32);
    let mut cdf = pmf;
    for k in 0..max_recoverable {
        let ratio = ((n - k) as f64 / (k + 1) as f64) * (p / q);
        pmf *= ratio;
        cdf += pmf;
        if cdf >= 1.0 {
            return 0.0;
        }
    }
    (1.0 - cdf).clamp(0.0, 1.0)
}

/// Wilson 95% 单侧置信上界（`z = 1.64485`）：在观测样本较少时给出偏保守的丢包率上界（`0.0..=1.0`）。
pub fn wilson_upper_loss_bound_95(lost: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    let n = total as f64;
    let p = (lost.min(total) as f64) / n;
    let z = 1.64485_f64;
    let z2 = z * z;
    let denom = 1.0 + z2 / n;
    let center = p + z2 / (2.0 * n);
    let margin = z * ((p * (1.0 - p) + z2 / (4.0 * n)) / n).sqrt();
    ((center + margin) / denom).clamp(0.0, 1.0) as f32
}

/// `[N8+]` 基于 95% 置信上界与目标残余丢包率（默认 `0.001` = `0.1%`）平滑求解低延迟 FEC 档位与最小冗余片数。
///
/// 返回 `(FecTierKind, parity_shards, upper_loss_pct_95)`；远程桌面场景严格限制 `parity_shards <= 6`
/// 以避免过长块引入画面尾延迟。
#[allow(clippy::too_many_arguments)]
pub fn select_confidence_fec_policy(
    enabled: bool,
    path: TransportPathKind,
    observed_lost: u64,
    observed_total: u64,
    fallback_loss_pct: f32,
    data_shards: usize,
    target_residual_loss: f64,
    is_keyframe: bool,
) -> (FecTierKind, usize, f32) {
    if !enabled {
        return (FecTierKind::Disabled, 0, 0.0);
    }
    if path == TransportPathKind::DirectLan {
        return (FecTierKind::BypassLan, 0, 0.0);
    }
    let upper_prob = if observed_total >= 10 {
        f64::from(wilson_upper_loss_bound_95(observed_lost, observed_total))
    } else {
        f64::from(fallback_loss_pct.clamp(0.0, 100.0)) / 100.0
    };
    let upper_loss_pct = (upper_prob * 100.0) as f32;
    if is_keyframe && upper_loss_pct >= 0.4 {
        return (FecTierKind::DupKeyframe, 1, upper_loss_pct);
    }
    if upper_loss_pct < 0.6 {
        return (FecTierKind::Direct, 0, upper_loss_pct);
    }
    let k = data_shards.clamp(2, 16);
    let target = target_residual_loss.clamp(0.0001, 0.05);
    let max_m = 6usize;
    let mut chosen_m = max_m;
    for m in 1..=max_m {
        if binomial_tail_unrecoverable(k + m, m, upper_prob) <= target {
            chosen_m = m;
            break;
        }
    }
    let tier = if chosen_m == 1 {
        FecTierKind::Xor
    } else {
        FecTierKind::RsGf256
    };
    (tier, chosen_m, upper_loss_pct)
}

/// 估算在给定原始物理丢包率与当前 FEC 档位下的残余丢包率（`0.0..=100.0`），供链路战绩卡对比展示。
pub fn estimate_residual_loss_pct(
    raw_loss_pct: f32,
    tier: FecTierKind,
    data_shards: usize,
    parity_shards: usize,
) -> f32 {
    let p = f64::from(raw_loss_pct.clamp(0.0, 100.0)) / 100.0;
    if p <= 0.0 {
        return 0.0;
    }
    let residual_prob = match tier {
        FecTierKind::Disabled | FecTierKind::BypassLan | FecTierKind::Direct => p,
        FecTierKind::DupKeyframe => p * p,
        FecTierKind::Xor => {
            let k = data_shards.clamp(2, 16);
            binomial_tail_unrecoverable(k + 1, 1, p) * p.max(0.25)
        }
        FecTierKind::RsGf256 => {
            let k = data_shards.clamp(2, 16);
            let m = parity_shards.clamp(1, 8);
            binomial_tail_unrecoverable(k + m, m, p) * p.max(0.35)
        }
    };
    (residual_prob * 100.0).min(f64::from(raw_loss_pct.max(0.0))) as f32
}

/// 根据开关、链路类型、丢包率与是否关键帧选择四级 FEC 档位与推荐 `(data_shards, parity_shards)`。
pub fn select_fec_policy(
    enabled: bool,
    path: TransportPathKind,
    loss_pct: f32,
    is_keyframe: bool,
) -> (FecTierKind, usize) {
    if !enabled {
        return (FecTierKind::Disabled, 0);
    }
    if path == TransportPathKind::DirectLan {
        return (FecTierKind::BypassLan, 0);
    }
    let clean_loss = loss_pct.clamp(0.0, 100.0);
    if is_keyframe && clean_loss >= 0.5 {
        return (FecTierKind::DupKeyframe, 1);
    }
    if clean_loss < 1.0 {
        (FecTierKind::Direct, 0)
    } else if clean_loss < 3.0 {
        (FecTierKind::Xor, 1)
    } else if clean_loss < 8.0 {
        // 中度丢包：约 25%~33% RS 冗余（例如 K=8 -> M=2）
        (FecTierKind::RsGf256, 2)
    } else {
        // 重度丢包：约 35%~50% RS 冗余（例如 K=8 -> M=3 或 4）
        (FecTierKind::RsGf256, 4)
    }
}

/// GF(256) 乘法（多项式 `0x11D`）。
#[inline]
pub fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut result = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            result ^= a;
        }
        let carry = (a & 0x80) != 0;
        a <<= 1;
        if carry {
            a ^= (GF256_POLY & 0xFF) as u8;
        }
        b >>= 1;
    }
    result
}

/// GF(256) 幂运算（平方-乘算法）。
#[inline]
pub fn gf_pow(mut base: u8, mut exp: u8) -> u8 {
    let mut result = 1u8;
    while exp > 0 {
        if (exp & 1) != 0 {
            result = gf_mul(result, base);
        }
        base = gf_mul(base, base);
        exp >>= 1;
    }
    result
}

/// GF(256) 乘法逆元（费马小定理：`a^254`；0 的逆元定义为 0）。
#[inline]
pub fn gf_inv(a: u8) -> u8 {
    if a == 0 { 0 } else { gf_pow(a, 254) }
}

/// 构造 `parity × data` 的 Cauchy 矩阵：`M[r][c] = inv((data + r) ^ c)`，保证任意子方阵在 GF(256) 上满秩可逆。
fn build_cauchy_matrix(data_shards: usize, parity_shards: usize) -> Vec<Vec<u8>> {
    let mut mat = vec![vec![0u8; data_shards]; parity_shards];
    for (r, row) in mat.iter_mut().enumerate() {
        let x = (data_shards + r) as u8;
        for (c, cell) in row.iter_mut().enumerate() {
            let y = c as u8;
            *cell = gf_inv(x ^ y);
        }
    }
    mat
}

/// GF(256) 方阵高斯-约当求逆。
fn invert_square_matrix(mut a: Vec<Vec<u8>>) -> Result<Vec<Vec<u8>>, FecError> {
    let n = a.len();
    let mut inv = vec![vec![0u8; n]; n];
    for (i, row) in inv.iter_mut().enumerate() {
        row[i] = 1;
    }

    for col in 0..n {
        let pivot_row = (col..n).find(|&r| a[r][col] != 0);
        let Some(pivot_row) = pivot_row else {
            return Err(FecError::SingularMatrix);
        };
        if pivot_row != col {
            a.swap(col, pivot_row);
            inv.swap(col, pivot_row);
        }

        let pivot_inv = gf_inv(a[col][col]);
        for j in 0..n {
            a[col][j] = gf_mul(a[col][j], pivot_inv);
            inv[col][j] = gf_mul(inv[col][j], pivot_inv);
        }

        for r in 0..n {
            if r == col {
                continue;
            }
            let factor = a[r][col];
            if factor == 0 {
                continue;
            }
            for j in 0..n {
                a[r][j] ^= gf_mul(factor, a[col][j]);
                inv[r][j] ^= gf_mul(factor, inv[col][j]);
            }
        }
    }

    Ok(inv)
}

/// 纯 Rust 四级自适应 FEC 编解码器。
#[derive(Clone, Debug)]
pub struct AdaptiveFecCodec;

impl AdaptiveFecCodec {
    /// 按指定档位为 `data_shards` 生成冗余校验分片。
    ///
    /// - `Disabled` / `BypassLan` / `Direct`：返回空校验片列表；
    /// - `DupKeyframe`：返回全部数据分片的 1:1 冗余拷贝；
    /// - `Xor`：返回 1 个全量异或校验分片；
    /// - `RsGf256`：返回 `parity_shards` 个 GF(256) Cauchy RS 校验分片。
    pub fn encode(
        tier: FecTierKind,
        data_shards: &[Vec<u8>],
        parity_shards: usize,
    ) -> Result<Vec<Vec<u8>>, FecError> {
        if data_shards.is_empty() {
            return Ok(Vec::new());
        }
        let shard_len = data_shards[0].len();
        if shard_len == 0 || data_shards.iter().any(|s| s.len() != shard_len) {
            return Err(FecError::MismatchedShardLength);
        }

        match tier {
            FecTierKind::Disabled | FecTierKind::BypassLan | FecTierKind::Direct => Ok(Vec::new()),
            FecTierKind::DupKeyframe => Ok(data_shards.to_vec()),
            FecTierKind::Xor => {
                let mut parity = vec![0u8; shard_len];
                for shard in data_shards {
                    for (p, &b) in parity.iter_mut().zip(shard.iter()) {
                        *p ^= b;
                    }
                }
                Ok(vec![parity])
            }
            FecTierKind::RsGf256 => {
                let k = data_shards.len();
                if parity_shards == 0 || k.saturating_add(parity_shards) > 255 {
                    return Err(FecError::InvalidShardConfig {
                        data_shards: k,
                        parity_shards,
                    });
                }
                let cauchy = build_cauchy_matrix(k, parity_shards);
                let mut parities = vec![vec![0u8; shard_len]; parity_shards];
                for (r, parity_row) in parities.iter_mut().enumerate() {
                    for (c, shard) in data_shards.iter().enumerate() {
                        let coeff = cauchy[r][c];
                        if coeff == 0 {
                            continue;
                        }
                        for (dst, &src) in parity_row.iter_mut().zip(shard.iter()) {
                            *dst ^= gf_mul(coeff, src);
                        }
                    }
                }
                Ok(parities)
            }
        }
    }

    /// 恢复丢失的数据分片：
    /// - `shards` 长度为 `data_shards + parity_shards`，其中 `Some(vec)` 表示已收到，`None` 表示丢包；
    /// - 成功时把所有 `0..data_shards` 槽位补齐并返回实际恢复的丢失数据分片数。
    pub fn decode(
        tier: FecTierKind,
        data_shards: usize,
        shards: &mut [Option<Vec<u8>>],
    ) -> Result<usize, FecError> {
        if data_shards == 0 || shards.len() < data_shards {
            return Err(FecError::InvalidShardConfig {
                data_shards,
                parity_shards: shards.len().saturating_sub(data_shards),
            });
        }
        let missing_data: Vec<usize> = (0..data_shards).filter(|&i| shards[i].is_none()).collect();
        if missing_data.is_empty() {
            return Ok(0);
        }

        let shard_len =
            shards
                .iter()
                .flatten()
                .next()
                .map(Vec::len)
                .ok_or(FecError::InsufficientShards {
                    needed: data_shards,
                    available: 0,
                })?;
        if shard_len == 0 || shards.iter().flatten().any(|s| s.len() != shard_len) {
            return Err(FecError::MismatchedShardLength);
        }

        match tier {
            FecTierKind::Disabled | FecTierKind::BypassLan | FecTierKind::Direct => {
                Err(FecError::InsufficientShards {
                    needed: data_shards,
                    available: data_shards - missing_data.len(),
                })
            }
            FecTierKind::DupKeyframe => {
                let (data, copies) = shards.split_at_mut(data_shards);
                let unavailable = missing_data
                    .iter()
                    .filter(|&&idx| copies.get(idx).is_none_or(Option::is_none))
                    .count();
                if unavailable > 0 {
                    return Err(FecError::InsufficientShards {
                        needed: data_shards,
                        available: data_shards - unavailable,
                    });
                }
                for &idx in &missing_data {
                    data[idx].clone_from(&copies[idx]);
                }
                Ok(missing_data.len())
            }
            FecTierKind::Xor => {
                if missing_data.len() > 1 {
                    return Err(FecError::InsufficientShards {
                        needed: data_shards,
                        available: shards.iter().filter(|s| s.is_some()).count(),
                    });
                }
                let miss = missing_data[0];
                let parity = shards.get(data_shards).and_then(|s| s.as_ref()).ok_or(
                    FecError::InsufficientShards {
                        needed: data_shards,
                        available: data_shards - 1,
                    },
                )?;
                let mut recovered = parity.clone();
                for (i, slot) in shards.iter().enumerate().take(data_shards) {
                    if i == miss {
                        continue;
                    }
                    if let Some(buf) = slot {
                        for (dst, &src) in recovered.iter_mut().zip(buf.iter()) {
                            *dst ^= src;
                        }
                    }
                }
                shards[miss] = Some(recovered);
                Ok(1)
            }
            FecTierKind::RsGf256 => {
                let parity_shards = shards.len() - data_shards;
                if data_shards + parity_shards > 255 {
                    return Err(FecError::InvalidShardConfig {
                        data_shards,
                        parity_shards,
                    });
                }
                let present_indices: Vec<usize> = shards
                    .iter()
                    .enumerate()
                    .filter_map(|(i, s)| s.as_ref().map(|_| i))
                    .take(data_shards)
                    .collect();
                if present_indices.len() < data_shards {
                    return Err(FecError::InsufficientShards {
                        needed: data_shards,
                        available: present_indices.len(),
                    });
                }

                let cauchy = build_cauchy_matrix(data_shards, parity_shards);
                let mut sub_matrix = vec![vec![0u8; data_shards]; data_shards];
                for (row_idx, &shard_idx) in present_indices.iter().enumerate() {
                    if shard_idx < data_shards {
                        sub_matrix[row_idx][shard_idx] = 1;
                    } else {
                        sub_matrix[row_idx] = cauchy[shard_idx - data_shards].clone();
                    }
                }

                let inv = invert_square_matrix(sub_matrix)?;
                let mut recovered_count = 0usize;
                for &miss in &missing_data {
                    let mut restored = vec![0u8; shard_len];
                    for (col, &present_idx) in present_indices.iter().enumerate() {
                        let coeff = inv[miss][col];
                        if coeff == 0 {
                            continue;
                        }
                        if let Some(src_buf) = shards[present_idx].as_ref() {
                            for (dst, &src) in restored.iter_mut().zip(src_buf.iter()) {
                                *dst ^= gf_mul(coeff, src);
                            }
                        }
                    }
                    shards[miss] = Some(restored);
                    recovered_count += 1;
                }
                Ok(recovered_count)
            }
        }
    }
}
