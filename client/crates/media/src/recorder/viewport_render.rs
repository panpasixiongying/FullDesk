//! 跟鼠平滑放大视口裁切缩放器（可分离 4-tap Catmull-Rom 双三次锐利重采样）、宣传片圆角渐变画框、矢量光标与点击光圈涟漪渲染器。
//!
//! 性能优化与画质保障：
//! - `1.0×` 全景且尺寸 1:1 匹配时走零缩放直拷快路径，文本 100% 像素级锐利；
//! - 非 1:1 放大/缩小时采用可分离 4-tap Catmull-Rom（`a = -0.5`）12-bit 定点双三次重采样，中文小字边缘清晰度显著优于双线性；
//! - `region_offset` + `ClampedViewport` 双重钳制，确保任何 4-tap 采样点都不会越出录制锁定框；
//! - 宣传片圆角渐变衬底按 `(dst_w, dst_h)` 复用缓存，避免每帧重复计算数百万像素渐变。
//!
//! @author kongweiguang

use nndesk_domain::{ActiveClickRipple, ClampedViewport};

/// 画面在输出画布中的有效承载矩形（关闭圆角衬底时为全画布，开启宣传片衬底时为居中留白圆角卡片）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PromoFrameRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// 计算 Catmull-Rom (`a = -0.5`) 4-tap 12-bit 有符号定点权重（权重之和恒为 4096）。
#[inline]
fn catmull_rom_weights_12bit(t: f64) -> [i32; 4] {
    let t = t.clamp(0.0, 1.0);
    let t2 = t * t;
    let t3 = t2 * t;
    let w0 = (-0.5 * t + t2 - 0.5 * t3) * 4096.0;
    let w1 = (1.0 - 2.5 * t2 + 1.5 * t3) * 4096.0;
    let w2 = (0.5 * t + 2.0 * t2 - 1.5 * t3) * 4096.0;
    let w3 = (-0.5 * t2 + 0.5 * t3) * 4096.0;
    let i0 = w0.round() as i32;
    let i1 = w1.round() as i32;
    let i2 = w2.round() as i32;
    let i3 = 4096 - i0 - i1 - i2;
    let _ = w3;
    [i0, i1, i2, i3]
}

/// 将全屏 BGRA8 源帧中位于 `region_origin + viewport` 内的画面经可分离 4-tap Catmull-Rom 双三次锐利重采样至 `dst`（`dst_w × dst_h` BGRA8）。
#[allow(clippy::too_many_arguments)]
pub fn render_clamped_viewport_bgra(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    src_stride: u32,
    region_origin: (u32, u32),
    region_size: (u32, u32),
    viewport: ClampedViewport,
    dst: &mut Vec<u8>,
    dst_w: u32,
    dst_h: u32,
) {
    let dst_w = dst_w.max(2);
    let dst_h = dst_h.max(2);
    let dst_len = (dst_w as usize) * (dst_h as usize) * 4;
    dst.resize(dst_len, 0);

    if src_w == 0 || src_h == 0 || src_stride < src_w * 4 || src.len() < (src_stride * src_h) as usize
    {
        return;
    }

    let reg_x0 = region_origin.0.min(src_w.saturating_sub(1));
    let reg_y0 = region_origin.1.min(src_h.saturating_sub(1));
    let reg_w = region_size.0.min(src_w.saturating_sub(reg_x0)).max(1);
    let reg_h = region_size.1.min(src_h.saturating_sub(reg_y0)).max(1);
    let max_sx = reg_x0 + reg_w - 1;
    let max_sy = reg_y0 + reg_h - 1;

    // 1:1 零缩放直拷快路径（zoom == 1.0 且源区域尺寸 == 输出尺寸）
    if (viewport.zoom - 1.0).abs() <= 1e-4 && reg_w == dst_w && reg_h == dst_h {
        let row_bytes = (dst_w as usize) * 4;
        for dy in 0..dst_h {
            let sy = (reg_y0 + dy).min(max_sy) as usize;
            let src_start = sy * (src_stride as usize) + (reg_x0 as usize) * 4;
            let dst_start = (dy as usize) * row_bytes;
            dst[dst_start..dst_start + row_bytes]
                .copy_from_slice(&src[src_start..src_start + row_bytes]);
        }
        return;
    }

    let vp_x0 = f64::from(reg_x0) + viewport.x.clamp(0.0, f64::from(reg_w - 1));
    let vp_y0 = f64::from(reg_y0) + viewport.y.clamp(0.0, f64::from(reg_h - 1));
    let vp_w = viewport.width.clamp(1.0, f64::from(reg_w));
    let vp_h = viewport.height.clamp(1.0, f64::from(reg_h));

    let min_x = reg_x0 as isize;
    let max_x = max_sx as isize;
    let min_y = reg_y0 as isize;
    let max_y = max_sy as isize;
    let stride = src_stride as usize;

    // 1) 预计算水平 4-tap 采样索引（严格钳制在 [min_x, max_x] 绝不越界）与定点权重
    let mut x_lut: Vec<([usize; 4], [i32; 4])> = Vec::with_capacity(dst_w as usize);
    let x_scale = vp_w / f64::from(dst_w);
    for dx in 0..dst_w {
        let fx = (vp_x0 + (f64::from(dx) + 0.5) * x_scale - 0.5)
            .clamp(min_x as f64, max_x as f64);
        let ix = fx.floor() as isize;
        let t = fx - (ix as f64);
        let offs = [
            (ix - 1).clamp(min_x, max_x) as usize * 4,
            ix.clamp(min_x, max_x) as usize * 4,
            (ix + 1).clamp(min_x, max_x) as usize * 4,
            (ix + 2).clamp(min_x, max_x) as usize * 4,
        ];
        x_lut.push((offs, catmull_rom_weights_12bit(t)));
    }

    // 2) 确定当前视口涉及的源行范围，仅对该有效行带执行水平 4-tap 卷积，再执行垂直 4-tap 卷积
    let y_scale = vp_h / f64::from(dst_h);
    let first_fy = (vp_y0 + 0.5 * y_scale - 0.5).clamp(min_y as f64, max_y as f64);
    let last_fy = (vp_y0 + (f64::from(dst_h) - 0.5) * y_scale - 0.5).clamp(min_y as f64, max_y as f64);
    let band_y0 = ((first_fy.floor() as isize) - 1).clamp(min_y, max_y) as usize;
    let band_y1 = ((last_fy.floor() as isize) + 2).clamp(min_y, max_y) as usize;
    let band_rows = band_y1.saturating_sub(band_y0) + 1;
    let row_elems = (dst_w as usize) * 3;
    let mut horiz = vec![0u8; band_rows * row_elems];

    for r in 0..band_rows {
        let src_row = (band_y0 + r) * stride;
        let h_row = &mut horiz[r * row_elems..(r + 1) * row_elems];
        for (dx, &(offs, w)) in x_lut.iter().enumerate() {
            let p0 = src_row + offs[0];
            let p1 = src_row + offs[1];
            let p2 = src_row + offs[2];
            let p3 = src_row + offs[3];
            let base = dx * 3;
            for c in 0..3 {
                let acc = i32::from(src[p0 + c]) * w[0]
                    + i32::from(src[p1 + c]) * w[1]
                    + i32::from(src[p2 + c]) * w[2]
                    + i32::from(src[p3 + c]) * w[3];
                h_row[base + c] = ((acc + 2048) >> 12).clamp(0, 255) as u8;
            }
        }
    }

    for dy in 0..dst_h {
        let fy = (vp_y0 + (f64::from(dy) + 0.5) * y_scale - 0.5)
            .clamp(min_y as f64, max_y as f64);
        let iy = fy.floor() as isize;
        let wy = catmull_rom_weights_12bit(fy - (iy as f64));
        let r0 = ((iy - 1).clamp(min_y, max_y) as usize).saturating_sub(band_y0) * row_elems;
        let r1 = (iy.clamp(min_y, max_y) as usize).saturating_sub(band_y0) * row_elems;
        let r2 = ((iy + 1).clamp(min_y, max_y) as usize).saturating_sub(band_y0) * row_elems;
        let r3 = ((iy + 2).clamp(min_y, max_y) as usize).saturating_sub(band_y0) * row_elems;
        let dst_row = (dy as usize) * (dst_w as usize) * 4;

        for dx in 0..(dst_w as usize) {
            let b = dx * 3;
            let d = dst_row + dx * 4;
            for c in 0..3 {
                let acc = i32::from(horiz[r0 + b + c]) * wy[0]
                    + i32::from(horiz[r1 + b + c]) * wy[1]
                    + i32::from(horiz[r2 + b + c]) * wy[2]
                    + i32::from(horiz[r3 + b + c]) * wy[3];
                dst[d + c] = ((acc + 2048) >> 12).clamp(0, 255) as u8;
            }
            dst[d + 3] = 255;
        }
    }
}

/// 宣传片级圆角渐变画框合成器：在 `dst_w × dst_h` 画布上绘制深靛蓝对角渐变衬底与柔影，
/// 并将严格钳制在录制区域内的缩放画面嵌入居中圆角卡片，返回内框坐标以对齐涟漪与矢量光标。
#[allow(clippy::too_many_arguments)]
pub fn render_promo_framed_viewport_bgra(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    src_stride: u32,
    region_origin: (u32, u32),
    region_size: (u32, u32),
    viewport: ClampedViewport,
    dst: &mut Vec<u8>,
    dst_w: u32,
    dst_h: u32,
) -> PromoFrameRect {
    let dst_w = dst_w.max(64);
    let dst_h = dst_h.max(64);
    let dst_len = (dst_w as usize) * (dst_h as usize) * 4;
    dst.resize(dst_len, 0);

    let pad_x = ((f64::from(dst_w) * 0.045).round() as u32).clamp(8, 72);
    let pad_y = ((f64::from(dst_h) * 0.05).round() as u32).clamp(8, 60);
    let inner_w = dst_w.saturating_sub(pad_x * 2).max(32);
    let inner_h = dst_h.saturating_sub(pad_y * 2).max(32);
    let frame_rect = PromoFrameRect {
        x: (dst_w - inner_w) / 2,
        y: (dst_h - inner_h) / 2,
        width: inner_w,
        height: inner_h,
    };

    // 1. 渲染高级深靛蓝→紫灰对角渐变衬底 + 底部柔影
    let w_denom = f32::from((dst_w.saturating_sub(1)).max(1) as u16).max(1.0);
    let h_denom = f32::from((dst_h.saturating_sub(1)).max(1) as u16).max(1.0);
    let fx0 = frame_rect.x as i32;
    let fy0 = frame_rect.y as i32;
    let fx1 = (frame_rect.x + frame_rect.width) as i32;
    let fy1 = (frame_rect.y + frame_rect.height) as i32;
    let shadow_spread = 18i32;

    for y in 0..dst_h {
        let ty = (y as f32) / h_denom;
        let row_off = (y as usize) * (dst_w as usize) * 4;
        let py = y as i32;
        for x in 0..dst_w {
            let tx = (x as f32) / w_denom;
            let t = (tx * 0.62 + ty * 0.38).clamp(0.0, 1.0);
            // 左上深海军蓝 (#111936) → 右下优雅靛紫 (#2b2248)
            let mut r = (17.0 + t * 28.0) as u8;
            let mut g = (25.0 + t * 14.0) as u8;
            let mut b = (54.0 + t * 28.0) as u8;

            // 外侧卡片投射柔影（下偏 6px）
            let px = x as i32;
            let sx = (fx0 - px).max(0).max(px - fx1);
            let sy = (fy0 + 6 - py).max(0).max(py - (fy1 + 6));
            let dist = sx.max(sy);
            if dist > 0 && dist < shadow_spread {
                let factor = 1.0 - (1.0 - (dist as f32 / shadow_spread as f32)) * 0.42;
                r = (f32::from(r) * factor) as u8;
                g = (f32::from(g) * factor) as u8;
                b = (f32::from(b) * factor) as u8;
            }
            let d = row_off + (x as usize) * 4;
            dst[d] = b;
            dst[d + 1] = g;
            dst[d + 2] = r;
            dst[d + 3] = 255;
        }
    }

    // 2. 将严格钳制的视口缩放至内框缓冲并带抗锯齿圆角混合贴入
    let mut inner_buf = Vec::new();
    render_clamped_viewport_bgra(
        src,
        src_w,
        src_h,
        src_stride,
        region_origin,
        region_size,
        viewport,
        &mut inner_buf,
        frame_rect.width,
        frame_rect.height,
    );

    let radius = ((frame_rect.width.min(frame_rect.height) as f32) * 0.022).clamp(8.0, 20.0);
    let iw = frame_rect.width as usize;
    let ih = frame_rect.height as usize;

    for iy in 0..ih {
        let dst_row = ((frame_rect.y as usize) + iy) * (dst_w as usize) * 4;
        let src_row = iy * iw * 4;
        for ix in 0..iw {
            let alpha = rounded_rect_coverage(ix as f32 + 0.5, iy as f32 + 0.5, iw as f32, ih as f32, radius);
            if alpha == 0 {
                continue;
            }
            let d = dst_row + ((frame_rect.x as usize) + ix) * 4;
            let s = src_row + ix * 4;
            if alpha == 255 {
                dst[d..d + 4].copy_from_slice(&inner_buf[s..s + 4]);
            } else {
                let a = u32::from(alpha);
                let inv = 255 - a;
                for c in 0..3 {
                    dst[d + c] =
                        ((u32::from(dst[d + c]) * inv + u32::from(inner_buf[s + c]) * a) / 255) as u8;
                }
                dst[d + 3] = 255;
            }
        }
    }

    frame_rect
}

fn rounded_rect_coverage(px: f32, py: f32, w: f32, h: f32, r: f32) -> u8 {
    let cx = if px < r {
        r - px
    } else if px > w - r {
        px - (w - r)
    } else {
        0.0
    };
    let cy = if py < r {
        r - py
    } else if py > h - r {
        py - (h - r)
    } else {
        0.0
    };
    if cx <= 0.0 || cy <= 0.0 {
        return 255;
    }
    let dist = (cx * cx + cy * cy).sqrt();
    let cov = (r + 0.5 - dist).clamp(0.0, 1.0);
    (cov * 255.0).round() as u8
}

/// 在输出 BGRA8 帧上叠加平滑点击扩散光圈涟漪（默认覆盖全画布）。
pub fn overlay_click_ripples_bgra(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    viewport: ClampedViewport,
    ripples: &[ActiveClickRipple],
) {
    overlay_click_ripples_in_rect_bgra(
        dst,
        dst_w,
        dst_h,
        PromoFrameRect {
            x: 0,
            y: 0,
            width: dst_w,
            height: dst_h,
        },
        viewport,
        ripples,
    );
}

/// 在指定 `frame_rect` 区域内叠加平滑点击扩散光圈涟漪（放大态精确贴合鼠标落点）。
pub fn overlay_click_ripples_in_rect_bgra(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    frame_rect: PromoFrameRect,
    viewport: ClampedViewport,
    ripples: &[ActiveClickRipple],
) {
    if ripples.is_empty()
        || dst_w == 0
        || dst_h == 0
        || frame_rect.width == 0
        || frame_rect.height == 0
        || viewport.width <= 0.0
        || viewport.height <= 0.0
    {
        return;
    }
    let w = dst_w as i32;
    let h = dst_h as i32;
    for r in ripples {
        let norm_x = (r.local_x - viewport.x) / viewport.width;
        let norm_y = (r.local_y - viewport.y) / viewport.height;
        if !(0.0..=1.0).contains(&norm_x) || !(0.0..=1.0).contains(&norm_y) {
            continue;
        }
        let cx = frame_rect.x as i32 + (norm_x * f64::from(frame_rect.width)).round() as i32;
        let cy = frame_rect.y as i32 + (norm_y * f64::from(frame_rect.height)).round() as i32;
        let p = r.progress.clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - p).powi(3);
        let radius = (10.0 + ease * 28.0).round() as i32;
        let alpha = ((1.0 - p) * 210.0).round().clamp(0.0, 210.0) as u32;
        if alpha < 8 {
            continue;
        }
        draw_bgra_ring(dst, w, h, cx, cy, radius, 3, [255, 196, 20], alpha);
        let inner_r = (6.0 + ease * 10.0).round() as i32;
        draw_bgra_ring(dst, w, h, cx, cy, inner_r, 2, [255, 255, 255], alpha / 2);
    }
}

/// 在输出分辨率上绘制锐利矢量光标（黑芯白描边 + 点击微缩反馈），避免跟鼠 2× 放大时系统位图光标锯齿模糊。
#[allow(clippy::too_many_arguments)]
pub fn overlay_vector_cursor_bgra(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    frame_rect: PromoFrameRect,
    viewport: ClampedViewport,
    cursor_local_x: f64,
    cursor_local_y: f64,
    pressed: bool,
) {
    if dst_w == 0
        || dst_h == 0
        || frame_rect.width == 0
        || frame_rect.height == 0
        || viewport.width <= 0.0
        || viewport.height <= 0.0
    {
        return;
    }
    let norm_x = (cursor_local_x - viewport.x) / viewport.width;
    let norm_y = (cursor_local_y - viewport.y) / viewport.height;
    if !(0.0..=1.0).contains(&norm_x) || !(0.0..=1.0).contains(&norm_y) {
        return;
    }
    let tip_x = f64::from(frame_rect.x) + norm_x * f64::from(frame_rect.width);
    let tip_y = f64::from(frame_rect.y) + norm_y * f64::from(frame_rect.height);

    // 标准 macOS/ScreenStudio 风格锐利箭头多边形（18×24 基准，按下略收缩 10%）
    let base_scale = (f64::from(frame_rect.width) / 1440.0).clamp(0.85, 1.45);
    let scale = if pressed {
        base_scale * 0.90
    } else {
        base_scale
    };
    const POLY: [(f64, f64); 7] = [
        (0.0, 0.0),
        (0.0, 21.0),
        (5.2, 16.4),
        (8.6, 23.2),
        (11.6, 21.8),
        (8.2, 15.0),
        (14.8, 15.0),
    ];
    let verts: Vec<(f64, f64)> = POLY
        .iter()
        .map(|&(vx, vy)| (tip_x + vx * scale, tip_y + vy * scale))
        .collect();

    let min_x = (tip_x.floor() as i32 - 3).max(0);
    let min_y = (tip_y.floor() as i32 - 3).max(0);
    let max_x = ((tip_x + 18.0 * scale).ceil() as i32 + 3).min(dst_w as i32 - 1);
    let max_y = ((tip_y + 26.0 * scale).ceil() as i32 + 3).min(dst_h as i32 - 1);

    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let fx = f64::from(px) + 0.5;
            let fy = f64::from(py) + 0.5;
            let inside = point_in_polygon(fx, fy, &verts);
            let edge_dist = min_distance_to_polygon_edges(fx, fy, &verts);

            let (bgr, alpha) = if inside {
                if edge_dist <= 1.35 {
                    ([255u8, 255u8, 255u8], 255u32)
                } else {
                    ([24u8, 22u8, 20u8], 245u32)
                }
            } else if edge_dist <= 1.6 {
                let cov = ((1.6 - edge_dist) / 1.6).clamp(0.0, 1.0);
                ([255u8, 255u8, 255u8], (cov * 235.0).round() as u32)
            } else if edge_dist <= 3.2 {
                let cov = ((3.2 - edge_dist) / 1.6).clamp(0.0, 1.0);
                ([0u8, 0u8, 0u8], (cov * 70.0).round() as u32)
            } else {
                continue;
            };

            let idx = ((py as usize) * (dst_w as usize) + (px as usize)) * 4;
            if idx + 3 < dst.len() {
                let inv = 255 - alpha;
                dst[idx] = ((u32::from(dst[idx]) * inv + u32::from(bgr[0]) * alpha) / 255) as u8;
                dst[idx + 1] =
                    ((u32::from(dst[idx + 1]) * inv + u32::from(bgr[1]) * alpha) / 255) as u8;
                dst[idx + 2] =
                    ((u32::from(dst[idx + 2]) * inv + u32::from(bgr[2]) * alpha) / 255) as u8;
                dst[idx + 3] = 255;
            }
        }
    }
}

fn point_in_polygon(x: f64, y: f64, poly: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        let intersects =
            ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi + 1e-12) + xi);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn min_distance_to_polygon_edges(px: f64, py: f64, poly: &[(f64, f64)]) -> f64 {
    let mut best = f64::MAX;
    let n = poly.len();
    for i in 0..n {
        let (ax, ay) = poly[i];
        let (bx, by) = poly[(i + 1) % n];
        let abx = bx - ax;
        let aby = by - ay;
        let len2 = abx * abx + aby * aby;
        let t = if len2 > 1e-12 {
            (((px - ax) * abx + (py - ay) * aby) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let cx = ax + t * abx;
        let cy = ay + t * aby;
        let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
        if d < best {
            best = d;
        }
    }
    best
}

#[allow(clippy::too_many_arguments)]
fn draw_bgra_ring(
    dst: &mut [u8],
    w: i32,
    h: i32,
    cx: i32,
    cy: i32,
    radius: i32,
    thickness: i32,
    bgr: [u8; 3],
    alpha: u32,
) {
    let outer = radius + thickness;
    let inner = (radius - thickness).max(0);
    let outer2 = outer * outer;
    let inner2 = inner * inner;
    let inv_a = 255 - alpha;
    for dy in -outer..=outer {
        let py = cy + dy;
        if py < 0 || py >= h {
            continue;
        }
        for dx in -outer..=outer {
            let px = cx + dx;
            if px < 0 || px >= w {
                continue;
            }
            let d2 = dx * dx + dy * dy;
            if d2 <= outer2 && d2 >= inner2 {
                let idx = ((py as usize) * (w as usize) + (px as usize)) * 4;
                if idx + 3 < dst.len() {
                    dst[idx] = ((u32::from(dst[idx]) * inv_a + u32::from(bgr[0]) * alpha) / 255) as u8;
                    dst[idx + 1] =
                        ((u32::from(dst[idx + 1]) * inv_a + u32::from(bgr[1]) * alpha) / 255) as u8;
                    dst[idx + 2] =
                        ((u32::from(dst[idx + 2]) * inv_a + u32::from(bgr[2]) * alpha) / 255) as u8;
                }
            }
        }
    }
}
