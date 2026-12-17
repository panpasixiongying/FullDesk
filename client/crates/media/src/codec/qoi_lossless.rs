//! 零依赖纯 Rust QOI（Quite OK Image）静帧脏区无损编解码器。
//!
//! 直接面向桌面采集/解码热路径的 `BGRA8` 内存布局读写（无需额外 `RGBA` 中间拷贝），
//! 完整实现标准 QOI 14 字节 `qoif` 首部、全部 6 种操作码（`RUN` / `INDEX` / `DIFF` / `LUMA` /
//! `RGB` / `RGBA`）与 8 字节结束标记，同时提供脏区矩形归并、400 KiB 软预算护栏及补丁叠加能力。
//!
//! @author kongweiguang

use nndesk_application::{AppError, ports::media::DirtyRect};
use nndesk_protocol::{
    MAX_STILL_PATCH_PAYLOAD_BYTES, MAX_STILL_PATCH_TILES, STILL_PATCH_HEADER_BYTES,
    STILL_PATCH_TILE_HEADER_BYTES, StillLosslessPatch, StillLosslessTile, StillPatchEncoding,
};

const QOI_MAGIC: [u8; 4] = *b"qoif";
const QOI_HEADER_BYTES: usize = 14;
const QOI_END_MARKER: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 1];
const QOI_INDEX_LEN: usize = 64;
const QOI_OP_INDEX: u8 = 0x00;
const QOI_OP_DIFF: u8 = 0x40;
const QOI_OP_LUMA: u8 = 0x80;
const QOI_OP_RUN: u8 = 0xC0;
const QOI_OP_RGB: u8 = 0xFE;
const QOI_OP_RGBA: u8 = 0xFF;
const QOI_MASK_2: u8 = 0xC0;

/// 计算标准 QOI 6-bit 颜色索引哈希值。
#[inline]
const fn qoi_color_hash(r: u8, g: u8, b: u8, a: u8) -> usize {
    ((r as usize) * 3 + (g as usize) * 5 + (b as usize) * 7 + (a as usize) * 11) & 63
}

/// 校验整幅 BGRA8 画布缓冲区长度与行步长是否满足访问约束。
fn validate_bgra_surface(buf_len: usize, full_w: u32, full_h: u32, stride: u32) -> Result<(), AppError> {
    if full_w == 0 || full_h == 0 {
        return Err(AppError::Media("BGRA8 画布宽高不能为 0".to_owned()));
    }
    let min_stride = full_w
        .checked_mul(4)
        .ok_or_else(|| AppError::Media("BGRA8 行步长计算溢出".to_owned()))?;
    if stride < min_stride {
        return Err(AppError::Media(format!("BGRA8 行步长 {stride} 小于最小行宽 {min_stride}")));
    }
    let required = (stride as usize)
        .checked_mul((full_h - 1) as usize)
        .and_then(|v| v.checked_add(min_stride as usize))
        .ok_or_else(|| AppError::Media("BGRA8 画布字节数溢出".to_owned()))?;
    if buf_len < required {
        return Err(AppError::Media(format!("BGRA8 缓冲区长度 {buf_len} 小于最小需求 {required}")));
    }
    Ok(())
}

/// 校验 BGRA8 画布尺寸、行步长与目标矩形是否全部处于合法边界内。
fn validate_bgra_region(
    buf_len: usize,
    full_w: u32,
    full_h: u32,
    stride: u32,
    rect: DirtyRect,
) -> Result<(), AppError> {
    validate_bgra_surface(buf_len, full_w, full_h, stride)?;
    if rect.width == 0 || rect.height == 0 {
        return Err(AppError::Media("QOI 脏区矩形宽高不能为 0".to_owned()));
    }
    let right = rect.x.checked_add(rect.width).ok_or_else(|| AppError::Media("QOI 脏区 X 坐标溢出".to_owned()))?;
    let bottom = rect.y.checked_add(rect.height).ok_or_else(|| AppError::Media("QOI 脏区 Y 坐标溢出".to_owned()))?;
    if right > full_w || bottom > full_h {
        return Err(AppError::Media(format!(
            "QOI 脏区矩形 ({},{},{}x{}) 超出画布 {}x{}",
            rect.x, rect.y, rect.width, rect.height, full_w, full_h
        )));
    }
    Ok(())
}

/// 将 BGRA8 画布上的指定脏区矩形直接无损编码为标准 QOI 字节流（零额外 RGBA 中间拷贝）。
pub fn encode_bgra8_region_to_qoi(
    bgra: &[u8],
    full_w: u32,
    full_h: u32,
    stride: u32,
    rect: DirtyRect,
    out: &mut Vec<u8>,
) -> Result<(), AppError> {
    validate_bgra_region(bgra.len(), full_w, full_h, stride, rect)?;
    let pixel_count = (rect.width as usize)
        .checked_mul(rect.height as usize)
        .ok_or_else(|| AppError::Media("QOI 脏区像素总数溢出".to_owned()))?;

    out.clear();
    out.reserve(QOI_HEADER_BYTES + (pixel_count / 2).max(64) + QOI_END_MARKER.len());
    out.extend_from_slice(&QOI_MAGIC);
    out.extend_from_slice(&rect.width.to_be_bytes());
    out.extend_from_slice(&rect.height.to_be_bytes());
    out.extend_from_slice(&[4, 0]);

    let mut index = [[0u8; 4]; QOI_INDEX_LEN];
    let mut prev = [0u8, 0u8, 0u8, 255u8];
    let mut run: u8 = 0;
    let (stride_usize, x_byte, row_bytes) = (stride as usize, (rect.x as usize) * 4, (rect.width as usize) * 4);

    for local_y in 0..rect.height as usize {
        let row_off = ((rect.y as usize) + local_y) * stride_usize + x_byte;
        for px_bgra in bgra[row_off..row_off + row_bytes].as_chunks::<4>().0 {
            let cur = [px_bgra[2], px_bgra[1], px_bgra[0], px_bgra[3]];
            if cur == prev {
                run += 1;
                if run == 62 {
                    out.push(QOI_OP_RUN | (run - 1));
                    run = 0;
                }
                continue;
            }
            if run > 0 {
                out.push(QOI_OP_RUN | (run - 1));
                run = 0;
            }
            let hash = qoi_color_hash(cur[0], cur[1], cur[2], cur[3]);
            if index[hash] == cur {
                out.push(QOI_OP_INDEX | (hash as u8));
            } else {
                index[hash] = cur;
                if cur[3] == prev[3] {
                    let vr = cur[0].wrapping_sub(prev[0]) as i8;
                    let vg = cur[1].wrapping_sub(prev[1]) as i8;
                    let vb = cur[2].wrapping_sub(prev[2]) as i8;
                    let (vg_r, vg_b) = (vr.wrapping_sub(vg), vb.wrapping_sub(vg));
                    if (-2..=1).contains(&vr) && (-2..=1).contains(&vg) && (-2..=1).contains(&vb) {
                        out.push(
                            QOI_OP_DIFF | (((vr + 2) as u8) << 4) | (((vg + 2) as u8) << 2) | ((vb + 2) as u8),
                        );
                    } else if (-32..=31).contains(&vg) && (-8..=7).contains(&vg_r) && (-8..=7).contains(&vg_b) {
                        out.push(QOI_OP_LUMA | ((vg + 32) as u8));
                        out.push((((vg_r + 8) as u8) << 4) | ((vg_b + 8) as u8));
                    } else {
                        out.extend_from_slice(&[QOI_OP_RGB, cur[0], cur[1], cur[2]]);
                    }
                } else {
                    out.extend_from_slice(&[QOI_OP_RGBA, cur[0], cur[1], cur[2], cur[3]]);
                }
            }
            prev = cur;
        }
    }
    if run > 0 {
        out.push(QOI_OP_RUN | (run - 1));
    }
    out.extend_from_slice(&QOI_END_MARKER);
    Ok(())
}

/// 将标准 QOI 字节流直接无损解码并覆写至目标 BGRA8 画布的指定矩形区域。
pub fn decode_qoi_into_bgra8_region(
    qoi: &[u8],
    dst_bgra: &mut [u8],
    full_w: u32,
    full_h: u32,
    dst_stride: u32,
    rect: DirtyRect,
) -> Result<(), AppError> {
    validate_bgra_region(dst_bgra.len(), full_w, full_h, dst_stride, rect)?;
    if qoi.len() < QOI_HEADER_BYTES + QOI_END_MARKER.len() || qoi[0..4] != QOI_MAGIC {
        return Err(AppError::Media("QOI 头部缺失或魔数不匹配".to_owned()));
    }
    let qoi_w = u32::from_be_bytes(qoi[4..8].try_into().expect("4 bytes"));
    let qoi_h = u32::from_be_bytes(qoi[8..12].try_into().expect("4 bytes"));
    if qoi_w != rect.width || qoi_h != rect.height {
        return Err(AppError::Media(format!(
            "QOI 尺寸 {qoi_w}x{qoi_h} 与目标脏区 {}x{} 不匹配",
            rect.width, rect.height
        )));
    }
    if !matches!(qoi[12], 3 | 4) || !matches!(qoi[13], 0 | 1) {
        return Err(AppError::Media(format!(
            "QOI 头部通道或色彩空间非法：channels={} colorspace={}",
            qoi[12], qoi[13]
        )));
    }
    let data_end = qoi.len() - QOI_END_MARKER.len();
    if qoi[data_end..] != QOI_END_MARKER {
        return Err(AppError::Media("QOI 缺少合法 8 字节结束标记".to_owned()));
    }

    let mut index = [[0u8; 4]; QOI_INDEX_LEN];
    let mut px = [0u8, 0u8, 0u8, 255u8];
    let mut run: u8 = 0;
    let mut pos = QOI_HEADER_BYTES;
    let (stride_usize, x_byte, row_bytes) = (dst_stride as usize, (rect.x as usize) * 4, (rect.width as usize) * 4);

    for local_y in 0..rect.height as usize {
        let row_off = ((rect.y as usize) + local_y) * stride_usize + x_byte;
        for dst_px in dst_bgra[row_off..row_off + row_bytes].as_chunks_mut::<4>().0 {
            if run > 0 {
                run -= 1;
            } else {
                if pos >= data_end {
                    return Err(AppError::Media("QOI 像素流提前截断".to_owned()));
                }
                let b1 = qoi[pos];
                pos += 1;
                if b1 == QOI_OP_RGB {
                    if pos + 3 > data_end {
                        return Err(AppError::Media("QOI RGB 操作码字节不足".to_owned()));
                    }
                    px[0..3].copy_from_slice(&qoi[pos..pos + 3]);
                    pos += 3;
                } else if b1 == QOI_OP_RGBA {
                    if pos + 4 > data_end {
                        return Err(AppError::Media("QOI RGBA 操作码字节不足".to_owned()));
                    }
                    px.copy_from_slice(&qoi[pos..pos + 4]);
                    pos += 4;
                } else {
                    match b1 & QOI_MASK_2 {
                        QOI_OP_INDEX => px = index[(b1 & 0x3F) as usize],
                        QOI_OP_DIFF => {
                            px[0] = px[0].wrapping_add(((b1 >> 4) & 0x03).wrapping_sub(2));
                            px[1] = px[1].wrapping_add(((b1 >> 2) & 0x03).wrapping_sub(2));
                            px[2] = px[2].wrapping_add((b1 & 0x03).wrapping_sub(2));
                        }
                        QOI_OP_LUMA => {
                            if pos >= data_end {
                                return Err(AppError::Media("QOI LUMA 操作码字节不足".to_owned()));
                            }
                            let b2 = qoi[pos];
                            pos += 1;
                            let vg = (b1 & 0x3F).wrapping_sub(32);
                            px[0] = px[0].wrapping_add(vg.wrapping_sub(8).wrapping_add((b2 >> 4) & 0x0F));
                            px[1] = px[1].wrapping_add(vg);
                            px[2] = px[2].wrapping_add(vg.wrapping_sub(8).wrapping_add(b2 & 0x0F));
                        }
                        QOI_OP_RUN => run = b1 & 0x3F,
                        _ => unreachable!("2-bit mask only has 4 states"),
                    }
                }
                index[qoi_color_hash(px[0], px[1], px[2], px[3])] = px;
            }
            dst_px.copy_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
    }

    if run != 0 || pos != data_end {
        return Err(AppError::Media(format!(
            "QOI 像素流存在未消费载荷或残留游程：pos={pos} data_end={data_end} run={run}"
        )));
    }
    Ok(())
}

/// 裁剪单条脏区矩形至画布边界内；若落空则返回 `None`。
fn clamp_dirty_rect(rect: DirtyRect, full_w: u32, full_h: u32) -> Option<DirtyRect> {
    if rect.width == 0 || rect.height == 0 || rect.x >= full_w || rect.y >= full_h {
        return None;
    }
    let (width, height) = (rect.width.min(full_w - rect.x), rect.height.min(full_h - rect.y));
    (width > 0 && height > 0).then_some(DirtyRect { x: rect.x, y: rect.y, width, height })
}

/// 判断两个有效矩形是否存在重叠或邻接关系。
fn rects_overlap_or_touch(a: DirtyRect, b: DirtyRect) -> bool {
    let (a_r, a_b) = (a.x.saturating_add(a.width), a.y.saturating_add(a.height));
    let (b_r, b_b) = (b.x.saturating_add(b.width), b.y.saturating_add(b.height));
    a.x <= b_r && b.x <= a_r && a.y <= b_b && b.y <= a_b
}

/// 计算两个矩形的最小外接并集矩形。
fn union_rects(a: DirtyRect, b: DirtyRect) -> DirtyRect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    let r = a.x.saturating_add(a.width).max(b.x.saturating_add(b.width));
    let bottom = a.y.saturating_add(a.height).max(b.y.saturating_add(b.height));
    DirtyRect { x, y, width: r.saturating_sub(x), height: bottom.saturating_sub(y) }
}

/// 归并一组原始脏区矩形：裁剪至画布边界、合并重叠或相邻矩形，超出 `max_tiles` 时坍缩为单一外接包围盒。
pub fn coalesce_dirty_rects(rects: &[DirtyRect], full_w: u32, full_h: u32, max_tiles: usize) -> Vec<DirtyRect> {
    if full_w == 0 || full_h == 0 || max_tiles == 0 || rects.is_empty() {
        return Vec::new();
    }
    let mut merged: Vec<DirtyRect> = rects.iter().filter_map(|&r| clamp_dirty_rect(r, full_w, full_h)).collect();
    if merged.is_empty() {
        return merged;
    }

    let mut changed = true;
    while changed {
        changed = false;
        let mut i = 0;
        while i < merged.len() {
            let mut j = i + 1;
            while j < merged.len() {
                if rects_overlap_or_touch(merged[i], merged[j]) {
                    merged[i] = union_rects(merged[i], merged[j]);
                    merged.swap_remove(j);
                    changed = true;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
    }

    if merged.len() > max_tiles {
        let bbox = merged[1..].iter().copied().fold(merged[0], union_rects);
        return vec![bbox];
    }
    merged.sort_unstable_by_key(|r| (r.y, r.x, r.width, r.height));
    merged
}

/// 将指定脏区编码封装为 `StillLosslessPatch`；若编码总线缆体积超出 `budget_bytes` 则优雅返回 `Ok(None)`。
pub fn build_still_lossless_patch(
    bgra: &[u8],
    full_w: u32,
    full_h: u32,
    stride: u32,
    dirty_rects: &[DirtyRect],
    budget_bytes: usize,
) -> Result<Option<StillLosslessPatch>, AppError> {
    validate_bgra_surface(bgra.len(), full_w, full_h, stride)?;
    let effective_budget = budget_bytes.min(MAX_STILL_PATCH_PAYLOAD_BYTES);
    if effective_budget <= STILL_PATCH_HEADER_BYTES {
        return Ok(None);
    }
    let rects = coalesce_dirty_rects(dirty_rects, full_w, full_h, MAX_STILL_PATCH_TILES);
    if rects.is_empty() {
        return Ok(None);
    }

    let mut total_bytes = STILL_PATCH_HEADER_BYTES;
    let mut tiles = Vec::with_capacity(rects.len());
    for rect in rects {
        let mut payload = Vec::new();
        encode_bgra8_region_to_qoi(bgra, full_w, full_h, stride, rect, &mut payload)?;
        total_bytes = total_bytes.saturating_add(STILL_PATCH_TILE_HEADER_BYTES).saturating_add(payload.len());
        if total_bytes > effective_budget {
            return Ok(None);
        }
        tiles.push(StillLosslessTile { x: rect.x, y: rect.y, width: rect.width, height: rect.height, payload });
    }

    let patch = StillLosslessPatch { encoding: StillPatchEncoding::Qoi, full_width: full_w, full_height: full_h, tiles };
    patch.validate().map_err(|err| AppError::Media(format!("静帧无损补丁结构校验失败：{err}")))?;
    Ok(Some(patch))
}

/// 将 `StillLosslessPatch` 内的全部脏区无损解码并原位叠加至目标 BGRA8 画布，返回应用的分块数量。
pub fn apply_still_lossless_patch_to_bgra8(
    patch: &StillLosslessPatch,
    dst_bgra: &mut [u8],
    full_w: u32,
    full_h: u32,
    dst_stride: u32,
) -> Result<usize, AppError> {
    patch.validate().map_err(|err| AppError::Media(format!("静帧无损补丁校验失败：{err}")))?;
    if patch.full_width != full_w || patch.full_height != full_h {
        return Err(AppError::Media(format!(
            "静帧无损补丁画布尺寸 {}x{} 与目标画布 {}x{} 不一致",
            patch.full_width, patch.full_height, full_w, full_h
        )));
    }
    validate_bgra_surface(dst_bgra.len(), full_w, full_h, dst_stride)?;

    for tile in &patch.tiles {
        match patch.encoding {
            StillPatchEncoding::Qoi => decode_qoi_into_bgra8_region(
                &tile.payload,
                dst_bgra,
                full_w,
                full_h,
                dst_stride,
                DirtyRect { x: tile.x, y: tile.y, width: tile.width, height: tile.height },
            )?,
        }
    }
    Ok(patch.tiles.len())
}
