//! AVC444v2 垂直拼接双 4:2:0（`W × 2H` NV12）全色度 4:4:4 打包/解包与 Windows D3D11 HLSL 回归测试。
//!
//! @author kongweiguang

use nndesk_domain::{
    Chroma444ArbitrationInput, Chroma444DeliveryMode, ChromaSubsampling,
    select_chroma_444_delivery,
};
use nndesk_media::color::{
    AVC444V2_MAX_SOURCE_HEIGHT, ColorSpace, Nv12Layout, Yuv444Layout, avc444v2_stacked_dimensions,
    pack_bgra8_to_avc444v2_nv12_into, pack_yuv444_to_avc444v2_nv12_into,
    unpack_avc444v2_nv12_to_bgra8_into, unpack_avc444v2_nv12_to_yuv444_into,
};
use nndesk_protocol::{FEAT_FORK_AVC444V2_DUAL_420, FrameFlags};

/// 验证 YUV 4:4:4 → 垂直拼接 NV12 → YUV 4:4:4 严格比特级无损双射，并校验 4 个色度象限落位与对齐步长解包。
#[test]
fn yuv444_avc444v2_stacked_nv12_roundtrip_is_bit_exact_across_all_quadrants() {
    let (w, h) = (18u32, 14u32);
    let src_layout = Yuv444Layout::with_strides(w, h, w + 6, w + 4, w + 8)
        .expect("padded yuv444 layout should be valid");
    let mut src_yuv = vec![0xA5u8; src_layout.total_len];

    // 给每个 (x, y) 赋予互不相同的 Y/U/V 样本值，覆盖所有 2×2 块的 4 个象限。
    for y in 0..h as usize {
        for x in 0..w as usize {
            let y_val = ((y * 19 + x * 7 + 11) & 0xFF) as u8;
            let u_val = ((y * 29 + x * 13 + 37) & 0xFF) as u8;
            let v_val = ((y * 41 + x * 17 + 73) & 0xFF) as u8;
            src_yuv[y * src_layout.y_stride as usize + x] = y_val;
            src_yuv[src_layout.y_len + y * src_layout.u_stride as usize + x] = u_val;
            src_yuv[src_layout.y_len + src_layout.u_len + y * src_layout.v_stride as usize + x] =
                v_val;
        }
    }

    let mut stacked_nv12 = Vec::new();
    let stacked_layout =
        pack_yuv444_to_avc444v2_nv12_into(&src_yuv, src_layout, &mut stacked_nv12)
            .expect("pack yuv444 -> avc444v2 nv12");
    assert_eq!(stacked_layout.width, w);
    assert_eq!(stacked_layout.height, h * 2);
    assert_eq!(stacked_nv12.len(), stacked_layout.total_len);

    // 显式抽检 2×2 块 (2*cx, 2*cy) 四个象限在拼接 NV12 中的精确落位。
    let half_w = (w / 2) as usize;
    let half_h = (h / 2) as usize;
    let (nv12_y, nv12_uv) = stacked_nv12.split_at(stacked_layout.y_len);
    for cy in 0..half_h {
        for cx in 0..half_w {
            let (ex, ox, ey, oy) = (cx * 2, cx * 2 + 1, cy * 2, cy * 2 + 1);
            let u_at = |x: usize, y: usize| src_yuv[src_layout.y_len + y * src_layout.u_stride as usize + x];
            let v_at = |x: usize, y: usize| {
                src_yuv[src_layout.y_len + src_layout.u_len + y * src_layout.v_stride as usize + x]
            };
            // 上半 UV: (2x, 2y)
            assert_eq!(nv12_uv[cy * w as usize + ex], u_at(ex, ey));
            assert_eq!(nv12_uv[cy * w as usize + ox], v_at(ex, ey));
            // 下半 Y 上区: 左 U(2x+1, 2y)，右 V(2x+1, 2y)
            assert_eq!(nv12_y[(h as usize + cy) * w as usize + cx], u_at(ox, ey));
            assert_eq!(
                nv12_y[(h as usize + cy) * w as usize + half_w + cx],
                v_at(ox, ey)
            );
            // 下半 Y 下区: 左 U(2x, 2y+1)，右 V(2x, 2y+1)
            assert_eq!(
                nv12_y[(h as usize + half_h + cy) * w as usize + cx],
                u_at(ex, oy)
            );
            assert_eq!(
                nv12_y[(h as usize + half_h + cy) * w as usize + half_w + cx],
                v_at(ex, oy)
            );
            // 下半 UV: (2x+1, 2y+1)
            assert_eq!(nv12_uv[(half_h + cy) * w as usize + ex], u_at(ox, oy));
            assert_eq!(nv12_uv[(half_h + cy) * w as usize + ox], v_at(ox, oy));
        }
    }

    // 将拼接 NV12 拷贝到带硬件解码器 256B 对齐步长的缓冲中再解包，验证任意对齐步长零误差还原。
    let padded_layout = Nv12Layout::with_strides(w, h * 2, 256, 256).expect("padded nv12 layout");
    let mut padded_nv12 = vec![0x5Au8; padded_layout.total_len];
    for row in 0..(h * 2) as usize {
        padded_nv12[row * 256..row * 256 + w as usize]
            .copy_from_slice(&nv12_y[row * w as usize..(row + 1) * w as usize]);
    }
    for row in 0..h as usize {
        let dst_off = padded_layout.y_len + row * 256;
        padded_nv12[dst_off..dst_off + w as usize]
            .copy_from_slice(&nv12_uv[row * w as usize..(row + 1) * w as usize]);
    }

    let mut unpacked_yuv = Vec::new();
    let unpacked_layout =
        unpack_avc444v2_nv12_to_yuv444_into(&padded_nv12, padded_layout, &mut unpacked_yuv)
            .expect("unpack padded avc444v2 nv12 -> yuv444");
    assert_eq!(unpacked_layout, Yuv444Layout::packed(w, h).expect("packed layout"));

    let (uy, urest) = unpacked_yuv.split_at(unpacked_layout.y_len);
    let (uu, uv) = urest.split_at(unpacked_layout.u_len);
    for y in 0..h as usize {
        for x in 0..w as usize {
            let idx = y * w as usize + x;
            assert_eq!(uy[idx], src_yuv[y * src_layout.y_stride as usize + x]);
            assert_eq!(
                uu[idx],
                src_yuv[src_layout.y_len + y * src_layout.u_stride as usize + x]
            );
            assert_eq!(
                uv[idx],
                src_yuv[src_layout.y_len + src_layout.u_len + y * src_layout.v_stride as usize + x]
            );
        }
    }
}

/// 构造 1px 交替红/蓝竖条纹与横条纹 BGRA8 极端压力测试图（4:2:0 的最差色度混叠场景）。
fn make_1px_red_blue_stripes_bgra(width: u32, height: u32, stride: u32, horizontal: bool) -> Vec<u8> {
    let mut buf = vec![0x33u8; (stride as usize) * (height as usize)];
    for y in 0..height as usize {
        for x in 0..width as usize {
            let is_red = if horizontal { (y & 1) == 0 } else { (x & 1) == 0 };
            let px: [u8; 4] = if is_red {
                [20, 20, 235, 255] // 红 (B, G, R, A)
            } else {
                [235, 20, 20, 255] // 蓝 (B, G, R, A)
            };
            let off = y * stride as usize + x * 4;
            buf[off..off + 4].copy_from_slice(&px);
        }
    }
    buf
}

/// 验证 1px 交替红蓝竖/横条纹在 `Bt709Full` 与 `Bt709Limited` 下往返 AVC444v2 仍保持逐像素锐利分离（误差 <= 2）。
#[test]
fn bgra_1px_red_blue_stripes_preserve_per_pixel_chroma_in_full_and_limited_bt709() {
    let (w, h) = (32u32, 24u32);
    let src_stride = w * 4 + 16;
    let dst_stride = w * 4 + 32;
    let mut scratch = Vec::new();
    let mut stacked = Vec::new();
    let mut restored = Vec::new();

    for horizontal in [false, true] {
        let src = make_1px_red_blue_stripes_bgra(w, h, src_stride, horizontal);
        for color_space in [ColorSpace::Bt709Full, ColorSpace::Bt709Limited] {
            let stacked_layout = pack_bgra8_to_avc444v2_nv12_into(
                &src,
                w,
                h,
                src_stride,
                color_space,
                &mut scratch,
                &mut stacked,
            )
            .expect("pack bgra8 -> avc444v2 nv12");
            assert_eq!(stacked_layout.width, w);
            assert_eq!(stacked_layout.height, h * 2);

            unpack_avc444v2_nv12_to_bgra8_into(
                &stacked,
                stacked_layout,
                color_space,
                dst_stride,
                &mut scratch,
                &mut restored,
            )
            .expect("unpack avc444v2 nv12 -> bgra8");

            for y in 0..h as usize {
                for x in 0..w as usize {
                    let s_off = y * src_stride as usize + x * 4;
                    let d_off = y * dst_stride as usize + x * 4;
                    for ch in 0..3 {
                        let diff = src[s_off + ch].abs_diff(restored[d_off + ch]);
                        assert!(
                            diff <= 2,
                            "1px 红蓝条纹(horizontal={horizontal}, {color_space:?}) 像素({x},{y}) 通道 {ch} 误差过大：src={} dst={}",
                            src[s_off + ch],
                            restored[d_off + ch]
                        );
                    }
                }
            }
        }
    }
}

/// 验证 AVC444v2 尺寸与上限护栏：拒绝零尺寸、奇数宽高与超过 1440p 的源高度，接受边界 2560×1440。
#[test]
fn avc444v2_dimension_validation_rejects_odd_and_over_1440p() {
    assert_eq!(AVC444V2_MAX_SOURCE_HEIGHT, 1440);
    assert_eq!(
        avc444v2_stacked_dimensions(1920, 1080).expect("1080p valid"),
        (1920, 2160)
    );
    assert_eq!(
        avc444v2_stacked_dimensions(2560, 1440).expect("1440p boundary valid"),
        (2560, 2880)
    );

    for (w, h) in [
        (0, 1080),
        (1920, 0),
        (1, 2),
        (2, 1),
        (1921, 1080),
        (1920, 1081),
        (2560, 1442),
        (3840, 2160),
    ] {
        assert!(
            avc444v2_stacked_dimensions(w, h).is_err(),
            "非法尺寸 {w}x{h} 应被拒绝"
        );
    }

    // 拼接高度为 6（对应源高度 3 为奇数）时解包也必须被拒绝。
    let bad_stacked = Nv12Layout::packed(8, 6).expect("nv12 8x6");
    let buf = vec![0u8; bad_stacked.total_len];
    let mut out = Vec::new();
    assert!(unpack_avc444v2_nv12_to_yuv444_into(&buf, bad_stacked, &mut out).is_err());
}

/// 验证 `select_chroma_444_delivery` 优先级仲裁链与 AVC444v2 协议特性位集成约束。
#[test]
fn select_chroma_444_delivery_priority_arbitration_matches_avc444v2_limits() {
    assert_eq!(FEAT_FORK_AVC444V2_DUAL_420, 1u64 << 57);
    assert_eq!(FrameFlags::DUAL_420_CHROMA_444, 1u8 << 6);
    assert!(
        FrameFlags::empty()
            .with(FrameFlags::DUAL_420_CHROMA_444)
            .is_dual_420_chroma_444()
    );

    let base = Chroma444ArbitrationInput {
        requested_chroma: ChromaSubsampling::Yuv444,
        is_hdr10: false,
        target_fps: 60,
        width: 2560,
        height: AVC444V2_MAX_SOURCE_HEIGHT,
        native_hw_444_supported: true,
        peer_supports_avc444v2: true,
        peer_supports_still_lossless: true,
        still_lossless_enabled: true,
    };

    // 1. 最高优先级：原生硬编 4:4:4
    assert_eq!(
        select_chroma_444_delivery(base),
        Chroma444DeliveryMode::NativeHardware444
    );

    // 2. 次优先级：无原生硬编 4:4:4 时自动降档至 AVC444v2 双 4:2:0 合成
    let dual = Chroma444ArbitrationInput {
        native_hw_444_supported: false,
        ..base
    };
    assert_eq!(
        select_chroma_444_delivery(dual),
        Chroma444DeliveryMode::Avc444v2Dual420
    );

    // 3. 超过 1440p 或超过 60fps 时跳过 AVC444v2，回退静帧无损兜底
    assert_eq!(
        select_chroma_444_delivery(Chroma444ArbitrationInput {
            height: AVC444V2_MAX_SOURCE_HEIGHT + 2,
            ..dual
        }),
        Chroma444DeliveryMode::Yuv420StillLosslessFallback
    );
    assert_eq!(
        select_chroma_444_delivery(Chroma444ArbitrationInput {
            target_fps: 120,
            ..dual
        }),
        Chroma444DeliveryMode::Yuv420StillLosslessFallback
    );

    // 4. 关闭静帧无损且无 AVC444v2 时回退标准 4:2:0；HDR10 互斥直接走标准 4:2:0
    assert_eq!(
        select_chroma_444_delivery(Chroma444ArbitrationInput {
            peer_supports_avc444v2: false,
            still_lossless_enabled: false,
            ..dual
        }),
        Chroma444DeliveryMode::Yuv420Standard
    );
    assert_eq!(
        select_chroma_444_delivery(Chroma444ArbitrationInput {
            is_hdr10: true,
            ..base
        }),
        Chroma444DeliveryMode::Yuv420Standard
    );
}

/// Windows 回归测试：通过 `d3dcompiler_47.dll` 编译全部 3 组 AVC444v2 SM 5.0 HLSL 着色器并校验有效 DXBC 头。
#[cfg(windows)]
#[test]
fn windows_avc444v2_hlsl_shaders_compile_to_valid_dxbc() {
    use nndesk_media::color::win_d3d11_avc444v2::{
        Avc444v2ShaderParams, avc444v2_fullscreen_vs_bytecode, avc444v2_pack_uv_shader_bytecode,
        avc444v2_pack_y_shader_bytecode, avc444v2_unpack_bgra_shader_bytecode,
    };

    assert_eq!(std::mem::size_of::<Avc444v2ShaderParams>(), 16);
    assert_eq!(
        Avc444v2ShaderParams::new(1920, 1080, ColorSpace::Bt709Full).full_range,
        1
    );
    assert_eq!(
        Avc444v2ShaderParams::new(1920, 1080, ColorSpace::Bt709Limited).full_range,
        0
    );

    let vs_shared = avc444v2_fullscreen_vs_bytecode().expect("fullscreen VS should compile");
    let (vs_y, ps_y) = avc444v2_pack_y_shader_bytecode().expect("pack Y PS should compile");
    let (vs_uv, ps_uv) = avc444v2_pack_uv_shader_bytecode().expect("pack UV PS should compile");
    let (vs_unpack, ps_unpack) =
        avc444v2_unpack_bgra_shader_bytecode().expect("unpack BGRA PS should compile");

    for (name, bytes) in [
        ("vs_shared", vs_shared),
        ("vs_y", vs_y),
        ("ps_y", ps_y),
        ("vs_uv", vs_uv),
        ("ps_uv", ps_uv),
        ("vs_unpack", vs_unpack),
        ("ps_unpack", ps_unpack),
    ] {
        assert!(
            bytes.len() >= 32 && &bytes[..4] == b"DXBC",
            "{name} 必须为非空有效 DXBC 字节码，实际长度 {}",
            bytes.len()
        );
    }
    assert_eq!(vs_shared, vs_y);
    assert_eq!(vs_shared, vs_uv);
    assert_eq!(vs_shared, vs_unpack);
}
