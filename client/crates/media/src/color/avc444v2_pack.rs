//! AVC444v2 风格垂直拼接双 4:2:0（`W × 2H` NV12）全色度 4:4:4 无损重排与还原模块。
//!
//! 设计背景与数学双射布局：
//! - 面向仅支持标准 4:2:0 的通用硬件编解码器（AMD/Intel/Apple VideoToolbox/OpenH264 等），
//!   将一帧 `W × H` 的 YUV 4:4:4 全部样本按空间相干的 2×2 色度子图双射打包进单张 `W × 2H` NV12：
//!   - 上半 `Y`（行 `0..H`）：完整亮度 `Y(x, y)`；
//!   - 上半 `UV`（行 `0..H/2`，交错 `U, V`）：偶行偶列色度 `U(2x, 2y), V(2x, 2y)`（使上半张画面本身即为合法标准 4:2:0 图像）；
//!   - 下半 `Y` 上半区（行 `H..H+H/2`）：左半 `0..W/2` 存 `U(2x+1, 2y)`，右半 `W/2..W` 存 `V(2x+1, 2y)`；
//!   - 下半 `Y` 下半区（行 `H+H/2..2H`）：左半 `0..W/2` 存 `U(2x, 2y+1)`，右半 `W/2..W` 存 `V(2x, 2y+1)`；
//!   - 下半 `UV`（行 `H/2..H`，交错 `U, V`）：奇行奇列色度 `U(2x+1, 2y+1), V(2x+1, 2y+1)`。
//! - 四个色度象限各自保持空间连续性，便于 DCT 与运动估计高效压缩，且 `pack -> unpack` 在 YUV 4:4:4 域内严格比特级无损。
//!
//! @author kongweiguang

use nndesk_application::AppError;

use super::{
    ColorSpace, Nv12Layout, Yuv444Layout, bgra_to_yuv444_into, yuv444_to_bgra_into,
};

/// AVC444v2 垂直拼接模式允许的最大源画面高度（拼接后高度 `2H <= 2880`，位于主流硬编器上限内）。
pub const AVC444V2_MAX_SOURCE_HEIGHT: u32 = 1440;

/// 校验源画面尺寸并返回 AVC444v2 垂直拼接后的 NV12 目标尺寸 `(W, 2H)`。
///
/// 约束：
/// - `width` 与 `height` 均为 `>= 2` 的偶数；
/// - `height <= AVC444V2_MAX_SOURCE_HEIGHT`（1440），避免 4K 翻倍至 4320 高触发硬编初始化失败。
pub fn avc444v2_stacked_dimensions(width: u32, height: u32) -> Result<(u32, u32), AppError> {
    if width < 2 || height < 2 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return Err(AppError::Media(format!(
            "AVC444v2 双 4:2:0 拼接要求宽高为 >=2 的偶数，实际为 {width}x{height}"
        )));
    }
    if height > AVC444V2_MAX_SOURCE_HEIGHT {
        return Err(AppError::Media(format!(
            "AVC444v2 源高度 {height} 超过上限 {AVC444V2_MAX_SOURCE_HEIGHT}"
        )));
    }
    let stacked_height = height
        .checked_mul(2)
        .ok_or_else(|| AppError::Media("AVC444v2 拼接高度计算溢出".to_owned()))?;
    Ok((width, stacked_height))
}

/// 将连续存储的 YUV 4:4:4 三平面按空间相干 2×2 双射打包进紧凑的 `W × 2H` NV12 缓冲区。
pub fn pack_yuv444_to_avc444v2_nv12_into(
    yuv444: &[u8],
    yuv_layout: Yuv444Layout,
    stacked_nv12_out: &mut Vec<u8>,
) -> Result<Nv12Layout, AppError> {
    let (width, stacked_height) = avc444v2_stacked_dimensions(yuv_layout.width, yuv_layout.height)?;
    if yuv444.len() < yuv_layout.total_len {
        return Err(AppError::Media(format!(
            "AVC444v2 打包输入 YUV444 缓冲不足：实际 {}，期望至少 {}",
            yuv444.len(),
            yuv_layout.total_len
        )));
    }

    let stacked_layout = Nv12Layout::packed(width, stacked_height)?;
    if stacked_nv12_out.len() != stacked_layout.total_len {
        stacked_nv12_out.resize(stacked_layout.total_len, 0);
    }

    let (src_y, src_rest) = yuv444.split_at(yuv_layout.y_len);
    let (src_u, src_v) = src_rest.split_at(yuv_layout.u_len);
    let (dst_y, dst_uv) = stacked_nv12_out.split_at_mut(stacked_layout.y_len);

    let w = width as usize;
    let h = yuv_layout.height as usize;
    let half_w = w / 2;
    let half_h = h / 2;
    let sy_stride = yuv_layout.y_stride as usize;
    let su_stride = yuv_layout.u_stride as usize;
    let sv_stride = yuv_layout.v_stride as usize;
    let dy_stride = stacked_layout.y_stride as usize;
    let duv_stride = stacked_layout.uv_stride as usize;

    // 1) 上半 Y 平面（行 0..H）：完整亮度 Y(x, y)
    for y in 0..h {
        let s_off = y * sy_stride;
        let d_off = y * dy_stride;
        dst_y[d_off..d_off + w].copy_from_slice(&src_y[s_off..s_off + w]);
    }

    // 2) 四个空间相干色度子图（按 2x2 块逐行拆分，零越界且对缓存友好）
    let (dst_uv_top, dst_uv_bot) = dst_uv.split_at_mut(half_h * duv_stride);
    let (_, dst_y_bot) = dst_y.split_at_mut(h * dy_stride);
    let (dst_y_bot_upper, dst_y_bot_lower) = dst_y_bot.split_at_mut(half_h * dy_stride);

    for cy in 0..half_h {
        let even_y = cy * 2;
        let odd_y = even_y + 1;
        let u_even = &src_u[even_y * su_stride..even_y * su_stride + w];
        let v_even = &src_v[even_y * sv_stride..even_y * sv_stride + w];
        let u_odd = &src_u[odd_y * su_stride..odd_y * su_stride + w];
        let v_odd = &src_v[odd_y * sv_stride..odd_y * sv_stride + w];

        let top_uv_row = &mut dst_uv_top[cy * duv_stride..cy * duv_stride + w];
        let bot_uv_row = &mut dst_uv_bot[cy * duv_stride..cy * duv_stride + w];
        let bot_y_upper = &mut dst_y_bot_upper[cy * dy_stride..cy * dy_stride + w];
        let bot_y_lower = &mut dst_y_bot_lower[cy * dy_stride..cy * dy_stride + w];

        for cx in 0..half_w {
            let even_x = cx * 2;
            let odd_x = even_x + 1;
            // 上半 UV: (2x, 2y)
            top_uv_row[even_x] = u_even[even_x];
            top_uv_row[odd_x] = v_even[even_x];
            // 下半 Y 上区: 左 U(2x+1, 2y)，右 V(2x+1, 2y)
            bot_y_upper[cx] = u_even[odd_x];
            bot_y_upper[half_w + cx] = v_even[odd_x];
            // 下半 Y 下区: 左 U(2x, 2y+1)，右 V(2x, 2y+1)
            bot_y_lower[cx] = u_odd[even_x];
            bot_y_lower[half_w + cx] = v_odd[even_x];
            // 下半 UV: (2x+1, 2y+1)
            bot_uv_row[even_x] = u_odd[odd_x];
            bot_uv_row[odd_x] = v_odd[odd_x];
        }
    }

    Ok(stacked_layout)
}

/// 将 `W × 2H` 垂直拼接 NV12（支持硬件解码器任意对齐行步长）无损还原为紧凑 YUV 4:4:4 三平面。
pub fn unpack_avc444v2_nv12_to_yuv444_into(
    stacked_nv12: &[u8],
    stacked_layout: Nv12Layout,
    yuv444_out: &mut Vec<u8>,
) -> Result<Yuv444Layout, AppError> {
    if !stacked_layout.height.is_multiple_of(2) {
        return Err(AppError::Media(format!(
            "AVC444v2 拼接 NV12 高度必须为偶数，实际为 {}",
            stacked_layout.height
        )));
    }
    let src_width = stacked_layout.width;
    let src_height = stacked_layout.height / 2;
    let _ = avc444v2_stacked_dimensions(src_width, src_height)?;

    if stacked_nv12.len() < stacked_layout.total_len {
        return Err(AppError::Media(format!(
            "AVC444v2 解包输入 NV12 缓冲不足：实际 {}，期望至少 {}",
            stacked_nv12.len(),
            stacked_layout.total_len
        )));
    }
    if stacked_layout.y_stride < src_width || stacked_layout.uv_stride < src_width {
        return Err(AppError::Media(format!(
            "AVC444v2 拼接 NV12 步长非法：width={src_width}, y_stride={}, uv_stride={}",
            stacked_layout.y_stride, stacked_layout.uv_stride
        )));
    }

    let yuv_layout = Yuv444Layout::packed(src_width, src_height)?;
    if yuv444_out.len() != yuv_layout.total_len {
        yuv444_out.resize(yuv_layout.total_len, 0);
    }

    let (src_y, src_uv) = stacked_nv12.split_at(stacked_layout.y_len);
    let (dst_y, dst_rest) = yuv444_out.split_at_mut(yuv_layout.y_len);
    let (dst_u, dst_v) = dst_rest.split_at_mut(yuv_layout.u_len);

    let w = src_width as usize;
    let h = src_height as usize;
    let half_w = w / 2;
    let half_h = h / 2;
    let sy_stride = stacked_layout.y_stride as usize;
    let suv_stride = stacked_layout.uv_stride as usize;

    // 1) 还原完整亮度 Y(x, y)
    for y in 0..h {
        let s_off = y * sy_stride;
        let d_off = y * w;
        dst_y[d_off..d_off + w].copy_from_slice(&src_y[s_off..s_off + w]);
    }

    // 2) 从四个色度子图逆映射还原全分辨率 U/V 平面
    for cy in 0..half_h {
        let even_y = cy * 2;

        let top_uv_row = &src_uv[cy * suv_stride..cy * suv_stride + w];
        let bot_uv_row = &src_uv[(half_h + cy) * suv_stride..(half_h + cy) * suv_stride + w];
        let bot_y_upper = &src_y[(h + cy) * sy_stride..(h + cy) * sy_stride + w];
        let bot_y_lower = &src_y[(h + half_h + cy) * sy_stride..(h + half_h + cy) * sy_stride + w];

        let (u_even, u_odd) = dst_u[even_y * w..(even_y + 2) * w].split_at_mut(w);
        let (v_even, v_odd) = dst_v[even_y * w..(even_y + 2) * w].split_at_mut(w);

        for cx in 0..half_w {
            let even_x = cx * 2;
            let odd_x = even_x + 1;
            // (2x, 2y) <- 上半 UV
            u_even[even_x] = top_uv_row[even_x];
            v_even[even_x] = top_uv_row[odd_x];
            // (2x+1, 2y) <- 下半 Y 上区
            u_even[odd_x] = bot_y_upper[cx];
            v_even[odd_x] = bot_y_upper[half_w + cx];
            // (2x, 2y+1) <- 下半 Y 下区
            u_odd[even_x] = bot_y_lower[cx];
            v_odd[even_x] = bot_y_lower[half_w + cx];
            // (2x+1, 2y+1) <- 下半 UV
            u_odd[odd_x] = bot_uv_row[even_x];
            v_odd[odd_x] = bot_uv_row[odd_x];
        }
    }

    Ok(yuv_layout)
}

/// 将 BGRA8 画面经 SIMD YUV444 转换并打包为 AVC444v2 垂直拼接 `W × 2H` NV12，复用 `scratch_yuv444` 零稳态分配。
pub fn pack_bgra8_to_avc444v2_nv12_into(
    bgra: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    color_space: ColorSpace,
    scratch_yuv444: &mut Vec<u8>,
    stacked_nv12_out: &mut Vec<u8>,
) -> Result<Nv12Layout, AppError> {
    let _ = avc444v2_stacked_dimensions(width, height)?;
    let yuv_layout = Yuv444Layout::packed(width, height)?;
    bgra_to_yuv444_into(bgra, stride, yuv_layout, color_space, scratch_yuv444)?;
    pack_yuv444_to_avc444v2_nv12_into(scratch_yuv444, yuv_layout, stacked_nv12_out)
}

/// 将 AVC444v2 垂直拼接 `W × 2H` NV12 解包并通过 SIMD 还原为真 4:4:4 BGRA8 画面。
pub fn unpack_avc444v2_nv12_to_bgra8_into(
    stacked_nv12: &[u8],
    stacked_layout: Nv12Layout,
    color_space: ColorSpace,
    dst_stride: u32,
    scratch_yuv444: &mut Vec<u8>,
    dst_bgra: &mut Vec<u8>,
) -> Result<(), AppError> {
    let yuv_layout = unpack_avc444v2_nv12_to_yuv444_into(
        stacked_nv12,
        stacked_layout,
        scratch_yuv444,
    )?;
    yuv444_to_bgra_into(
        scratch_yuv444,
        yuv_layout,
        color_space,
        dst_stride,
        dst_bgra,
    )
}
