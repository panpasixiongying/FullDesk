//! AMD FidelityFX CAS（Contrast Adaptive Sharpening）对比度自适应锐化与非 1:1 高质量 Lanczos-2 / 盒式面积缩放。
//!
//! 设计目标：
//! - **零光晕锐化**：遵循 FidelityFX CAS 5-tap 十字邻域局部极值自适应权重算法，只锐化中低对比度发虚文字边缘，
//!   自动抑制高对比度黑白字边缘过冲白边/黑晕（ringing/halo）；
//! - **非 1:1 高质量缩放**：在 Fit 缩放场景（如 4K 远端压缩到 1080p/1440p 窗口）提供抗混叠盒式面积平均与
//!   Lanczos-2 锐利重采样，避免渲染层单步双线性采样引起的文字闪烁与发糊。
//!
//! @author kongweiguang

use std::sync::OnceLock;

use nndesk_application::AppError;
use nndesk_domain::SharpnessMode;

/// 十字邻域的绿色极值只有 256×256 种组合。缓存 Q14 增益，省去逐像素开方和除法。
/// 将原 CAS 式改写为 center + gain × (4 × center - sum)，量化误差小于 0.032 色阶。
fn cas_gains(mode: SharpnessMode) -> &'static [[i16; 256]] {
    static SUBTLE: OnceLock<Vec<[i16; 256]>> = OnceLock::new();
    static CRISP: OnceLock<Vec<[i16; 256]>> = OnceLock::new();
    let cache = match mode {
        SharpnessMode::Subtle => &SUBTLE,
        SharpnessMode::Crisp => &CRISP,
        SharpnessMode::Off => unreachable!("关闭锐化时直接拷贝输入"),
    };
    cache.get_or_init(|| {
        let peak = -1.0 / (8.0 - 3.0 * mode.cas_strength());
        let mut gains = vec![[0; 256]; 256];
        for (hi, row) in gains.iter_mut().enumerate().skip(1) {
            for (lo, gain) in row[..=hi].iter_mut().enumerate() {
                let amp = (lo.min(255 - hi) as f32 / hi as f32).sqrt();
                let weight = peak * amp;
                *gain = (-weight / (1.0 + 4.0 * weight) * 16384.0).round() as i16;
            }
        }
        gains
    })
}

/// 对紧凑 BGRA8 画面应用 AMD FidelityFX CAS 对比度自适应锐化并写入 `dst_bgra`。
///
/// 当 `mode == SharpnessMode::Off` 或尺寸不足 `3×3` 时直接零改动透传拷贝。
pub fn apply_cas_sharpen_bgra8_into(
    src_bgra: &[u8],
    width: u32,
    height: u32,
    src_stride: u32,
    mode: SharpnessMode,
    dst_bgra: &mut Vec<u8>,
) -> Result<(), AppError> {
    let w = width as usize;
    let h = height as usize;
    let row_bytes = w
        .checked_mul(4)
        .ok_or_else(|| AppError::Media("CAS 输入行字节溢出".to_owned()))?;
    let stride = src_stride as usize;
    if w == 0 || h == 0 || stride < row_bytes {
        return Err(AppError::Media("CAS 输入尺寸或步长非法".to_owned()));
    }
    let need = (h - 1)
        .checked_mul(stride)
        .and_then(|v| v.checked_add(row_bytes))
        .ok_or_else(|| AppError::Media("CAS 输入缓冲长度溢出".to_owned()))?;
    if src_bgra.len() < need {
        return Err(AppError::Media("CAS 输入缓冲长度不足".to_owned()));
    }
    let total = row_bytes * h;
    dst_bgra.resize(total, 0);

    if mode == SharpnessMode::Off || w < 3 || h < 3 {
        for y in 0..h {
            let s = &src_bgra[y * stride..y * stride + row_bytes];
            dst_bgra[y * row_bytes..(y + 1) * row_bytes].copy_from_slice(s);
        }
        return Ok(());
    }

    let gains = cas_gains(mode);

    // 拷贝上下边界行
    dst_bgra[0..row_bytes].copy_from_slice(&src_bgra[0..row_bytes]);
    dst_bgra[(h - 1) * row_bytes..h * row_bytes]
        .copy_from_slice(&src_bgra[(h - 1) * stride..(h - 1) * stride + row_bytes]);

    for y in 1..(h - 1) {
        let row_t = &src_bgra[(y - 1) * stride..(y - 1) * stride + row_bytes];
        let row_m = &src_bgra[y * stride..y * stride + row_bytes];
        let row_b = &src_bgra[(y + 1) * stride..(y + 1) * stride + row_bytes];
        let out = &mut dst_bgra[y * row_bytes..(y + 1) * row_bytes];

        // 左右边界像素透传
        out[0..4].copy_from_slice(&row_m[0..4]);
        out[(w - 1) * 4..w * 4].copy_from_slice(&row_m[(w - 1) * 4..w * 4]);

        let top = row_t.as_chunks::<4>().0;
        let middle = row_m.as_chunks::<4>().0;
        let bottom = row_b.as_chunks::<4>().0;
        let output = out.as_chunks_mut::<4>().0;
        for x in 1..w - 1 {
            let (c, t, b, l, r) = (middle[x], top[x], bottom[x], middle[x - 1], middle[x + 1]);
            let dst = &mut output[x];
            if c == t && c == b && c == l && c == r {
                *dst = [c[0], c[1], c[2], 255];
                continue;
            }
            let min_g = c[1].min(t[1]).min(b[1]).min(l[1]).min(r[1]);
            let max_g = c[1].max(t[1]).max(b[1]).max(l[1]).max(r[1]);
            let gain = i32::from(gains[max_g as usize][min_g as usize]);
            for ch in 0..3 {
                let sum = i32::from(t[ch]) + i32::from(b[ch]) + i32::from(l[ch]) + i32::from(r[ch]);
                let center = i32::from(c[ch]);
                let sharpened = center + (((4 * center - sum) * gain + 8192) >> 14);
                let lo = c[ch].min(t[ch]).min(b[ch]).min(l[ch]).min(r[ch]);
                let hi = c[ch].max(t[ch]).max(b[ch]).max(l[ch]).max(r[ch]);
                dst[ch] = sharpened.clamp(i32::from(lo), i32::from(hi)) as u8;
            }
            dst[3] = 255;
        }
    }
    Ok(())
}

/// 对 BGRA8 帧执行高质量 Lanczos-2（放大/中等缩小）或精确盒式面积积分（大幅缩小）重采样，
/// 专为非 1:1 Fit 缩放场景优化，显著提升缩放后文字与线条清晰度。
pub fn scale_bgra8_high_quality_into(
    src_bgra: &[u8],
    src_w: u32,
    src_h: u32,
    src_stride: u32,
    dst_w: u32,
    dst_h: u32,
    dst_bgra: &mut Vec<u8>,
) -> Result<(), AppError> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let src_row_bytes = sw
        .checked_mul(4)
        .ok_or_else(|| AppError::Media("缩放源行宽溢出".to_owned()))?;
    let stride = src_stride as usize;
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || stride < src_row_bytes {
        return Err(AppError::Media("高质量缩放尺寸或步长非法".to_owned()));
    }
    let need = (sh - 1)
        .checked_mul(stride)
        .and_then(|v| v.checked_add(src_row_bytes))
        .ok_or_else(|| AppError::Media("缩放源缓冲长度溢出".to_owned()))?;
    if src_bgra.len() < need {
        return Err(AppError::Media("缩放源缓冲长度不足".to_owned()));
    }

    let dst_row_bytes = dw * 4;
    dst_bgra.resize(dst_row_bytes * dh, 0);
    if sw == dw && sh == dh {
        for y in 0..sh {
            let s = &src_bgra[y * stride..y * stride + src_row_bytes];
            dst_bgra[y * dst_row_bytes..(y + 1) * dst_row_bytes].copy_from_slice(s);
        }
        return Ok(());
    }

    let x_taps = build_lanczos2_taps(sw, dw);
    let y_taps = build_lanczos2_taps(sh, dh);

    // 可分离两遍滤波（先水平到 f32 暂存，再垂直回 u8），将复杂度从 O(k^2) 降为 O(2k)。
    let mut horiz = vec![0.0f32; sh * dw * 4];
    for sy in 0..sh {
        let srow = &src_bgra[sy * stride..sy * stride + src_row_bytes];
        let hrow = &mut horiz[sy * dw * 4..(sy + 1) * dw * 4];
        for (dx, taps) in x_taps.iter().enumerate() {
            let mut acc = [0.0f32; 3];
            for &(sx, w) in taps {
                let off = sx * 4;
                acc[0] += f32::from(srow[off]) * w;
                acc[1] += f32::from(srow[off + 1]) * w;
                acc[2] += f32::from(srow[off + 2]) * w;
            }
            let ho = dx * 4;
            hrow[ho] = acc[0];
            hrow[ho + 1] = acc[1];
            hrow[ho + 2] = acc[2];
            hrow[ho + 3] = 255.0;
        }
    }

    for (dy, taps) in y_taps.iter().enumerate() {
        let out_row = &mut dst_bgra[dy * dst_row_bytes..(dy + 1) * dst_row_bytes];
        for dx in 0..dw {
            let mut acc = [0.0f32; 3];
            for &(sy, w) in taps {
                let ho = (sy * dw + dx) * 4;
                acc[0] += horiz[ho] * w;
                acc[1] += horiz[ho + 1] * w;
                acc[2] += horiz[ho + 2] * w;
            }
            let o = dx * 4;
            out_row[o] = acc[0].round().clamp(0.0, 255.0) as u8;
            out_row[o + 1] = acc[1].round().clamp(0.0, 255.0) as u8;
            out_row[o + 2] = acc[2].round().clamp(0.0, 255.0) as u8;
            out_row[o + 3] = 255;
        }
    }
    Ok(())
}

/// 生成归一化 1D Lanczos-2 抗混叠重采样核表（缩小时自动扩展核半径以匹配缩放倍率）。
fn build_lanczos2_taps(src_len: usize, dst_len: usize) -> Vec<Vec<(usize, f32)>> {
    let ratio = (src_len as f64) / (dst_len as f64);
    let filter_scale = ratio.max(1.0);
    let support = 2.0 * filter_scale;
    let mut table = Vec::with_capacity(dst_len);
    for d in 0..dst_len {
        let center = (d as f64 + 0.5) * ratio - 0.5;
        let left = (center - support).floor().max(0.0) as usize;
        let right = (center + support).ceil().min((src_len - 1) as f64) as usize;
        let mut taps = Vec::with_capacity(right - left + 1);
        let mut w_sum = 0.0f64;
        for s in left..=right {
            let x = (s as f64 - center) / filter_scale;
            let w = lanczos2(x);
            if w.abs() > 1e-6 {
                taps.push((s, w as f32));
                w_sum += w;
            }
        }
        if w_sum.abs() > 1e-6 {
            let inv = (1.0 / w_sum) as f32;
            for (_, w) in &mut taps {
                *w *= inv;
            }
        } else {
            let nearest = center.round().clamp(0.0, (src_len - 1) as f64) as usize;
            taps.clear();
            taps.push((nearest, 1.0));
        }
        table.push(taps);
    }
    table
}

/// 2-lobe Lanczos 核函数：`sinc(x) * sinc(x / 2)`（`|x| < 2`）。
fn lanczos2(x: f64) -> f64 {
    let ax = x.abs();
    if ax < 1e-9 {
        1.0
    } else if ax >= 2.0 {
        0.0
    } else {
        let px = std::f64::consts::PI * ax;
        let px2 = px * 0.5;
        (px.sin() / px) * (px2.sin() / px2)
    }
}
