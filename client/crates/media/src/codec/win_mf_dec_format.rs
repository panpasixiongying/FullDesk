//! Windows Media Foundation 硬件解码器输入/输出媒体类型精确协商、比特流 SPS 位深/色度嗅探与表面提取辅助模块。
//!
//! 设计原因：修复旧实现按驱动 `GetOutputAvailableType` 枚举顺序盲选首个子类型（常在 8-bit 4:2:0 流上误选 `P010`
//! 导致 `try_convert_dxgi_nv12_direct_to_bgra` 零中转快路径失效）的根因缺陷。本模块先完整收集驱动候选列表，
//! 再严格按输入流真实位深与色度子采样优先级挑选匹配子类型（8-bit 4:2:0 必优先 `NV12`）。
//!
//! @author kongweiguang

use std::ptr;

use nndesk_application::AppError;
use nndesk_domain::VideoCodecKind;
use windows::{
    Win32::Media::MediaFoundation::{
        IMF2DBuffer, IMFDXGIBuffer, IMFMediaBuffer, IMFMediaType, IMFTransform,
        MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
        MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
        MFCreateMediaType, MFMediaType_Video, MFVideoArea, MFVideoFormat_AYUV, MFVideoFormat_I420,
        MFVideoFormat_IYUV, MFVideoFormat_NV12, MFVideoFormat_P010, MFVideoInterlace_Progressive,
    },
    core::{GUID, Interface},
};

use crate::{
    codec::{
        annex_b::iter_annex_b_nals,
        win_hevc_syntax::{
            BitReader, HevcSps, NAL_SPS, hevc_nal_type, split_hevc_annex_b_nals, unescape_rbsp,
        },
        win_mf_common::{
            codec_to_mf_subtype, get_attr_struct, get_attr_u32, get_attr_u64, pack_u64, unpack_u64,
        },
        win_mf_d3d::{
            DecodedSurfaceLayout, DirectBgraOutputSpec, MfD3d11Context, StagingTextureCache,
            copy_dxgi_surface_to_scratch, copy_i420_planar_strided, copy_packed_rows_strided,
            copy_semiplanar_strided,
        },
    },
    color::{
        AyuvLayout, ColorSpace, I420Layout, Nv12Layout, P010Layout, ayuv_to_bgra_into,
        i420_to_bgra_into, nv12_planes_to_bgra_into_with_scratch, p010_to_bgra_into,
    },
};

/// 硬件解码器当前协商落地的输出像素格式。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecoderPixelFormat {
    Nv12,
    P010,
    Ayuv,
    I420,
}

impl DecoderPixelFormat {
    /// 返回有效像素宽对应的单行字节数。
    pub const fn row_bytes(self, width: u32) -> u32 {
        match self {
            Self::Nv12 | Self::I420 => width,
            Self::P010 => width.saturating_mul(2),
            Self::Ayuv => width.saturating_mul(4),
        }
    }

    /// 构造对应的紧凑回读表面布局元数据。
    pub const fn into_surface_layout(self, stride_bytes: u32) -> DecodedSurfaceLayout {
        match self {
            Self::Nv12 => DecodedSurfaceLayout::Nv12 { stride_bytes },
            Self::P010 => DecodedSurfaceLayout::P010 { stride_bytes },
            Self::Ayuv => DecodedSurfaceLayout::Ayuv { stride_bytes },
            Self::I420 => DecodedSurfaceLayout::I420 { stride_bytes },
        }
    }

    /// 将 Media Foundation 视频子类型 GUID 映射为受支持的解码输出格式。
    pub fn from_mf_subtype(subtype: GUID) -> Option<Self> {
        if subtype == MFVideoFormat_NV12 {
            Some(Self::Nv12)
        } else if subtype == MFVideoFormat_P010 {
            Some(Self::P010)
        } else if subtype == MFVideoFormat_AYUV {
            Some(Self::Ayuv)
        } else if subtype == MFVideoFormat_IYUV || subtype == MFVideoFormat_I420 {
            Some(Self::I420)
        } else {
            None
        }
    }
}

/// 输入压缩视频流经 SPS / Sequence Header 嗅探得到的真实位深、色度子采样与量化范围提示（默认 8-bit 4:2:0 Limited）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StreamFormatHint {
    pub bit_depth: u8,
    pub chroma_format_idc: u8,
    pub full_range: bool,
}

impl Default for StreamFormatHint {
    /// 返回默认 8-bit 4:2:0 有限范围主流桌面编码流格式提示。
    fn default() -> Self {
        Self {
            bit_depth: 8,
            chroma_format_idc: 1,
            full_range: false,
        }
    }
}

impl StreamFormatHint {
    /// 按当前流 VUI 量化范围返回对应 BT.709 色彩空间。
    pub const fn bt709_color_space(self) -> ColorSpace {
        if self.full_range {
            ColorSpace::Bt709Full
        } else {
            ColorSpace::Bt709Limited
        }
    }
}

/// 解码回读与软件色彩空间转换共用的可复用暂存缓冲集合。
#[derive(Default)]
pub(crate) struct DecoderScratchBuffers {
    pub(crate) surface: Vec<u8>,
    pub(crate) uv: Vec<u8>,
    pub(crate) p010_u16: Vec<u16>,
}

/// 解码输出表面拷贝几何参数规格。
#[derive(Clone, Copy, Debug)]
pub(crate) struct SurfaceExtractSpec {
    pub(crate) output_format: OutputFormatInfo,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) coded_h: u32,
}

/// 解码输出视频几何与步长参数。
#[derive(Clone, Copy, Debug)]
pub(crate) struct OutputFormatInfo {
    pub pixel_format: DecoderPixelFormat,
    pub coded_height: u32,
    pub display_width: u32,
    pub display_height: u32,
    pub stride: u32,
}

/// 按输入流真实位深与色度给出严格的输出子类型优先序列（8-bit 4:2:0 必优先 `NV12` 以命中 GPU 快路径）。
pub const fn preferred_decoder_output_order(hint: StreamFormatHint) -> [DecoderPixelFormat; 4] {
    use DecoderPixelFormat::{Ayuv, I420, Nv12, P010};
    if hint.chroma_format_idc == 3 {
        [Ayuv, Nv12, P010, I420]
    } else if hint.bit_depth > 8 {
        [P010, Nv12, Ayuv, I420]
    } else {
        [Nv12, P010, Ayuv, I420]
    }
}

/// 从驱动按任意顺序枚举出的候选像素格式切片中，按 `hint` 真实位深与色度挑选最优候选下标。
pub fn choose_best_decoder_output_index(
    available: &[DecoderPixelFormat],
    hint: StreamFormatHint,
) -> Option<usize> {
    for wanted in preferred_decoder_output_order(hint) {
        if let Some(idx) = available.iter().position(|&cand| cand == wanted) {
            return Some(idx);
        }
    }
    None
}

/// 嗅探 Annex-B 数据包中的 H.264 / HEVC SPS，提取真实位深与 `chroma_format_idc`；未携带 SPS 时返回 `None`。
pub fn sniff_packet_stream_format(
    codec: VideoCodecKind,
    annex_b: &[u8],
) -> Option<StreamFormatHint> {
    match codec {
        VideoCodecKind::Hevc => split_hevc_annex_b_nals(annex_b)
            .into_iter()
            .filter(|nal| hevc_nal_type(nal) == Some(NAL_SPS))
            .filter_map(|nal| HevcSps::parse(nal).ok())
            .map(|sps| StreamFormatHint {
                bit_depth: sps.bit_depth_luma,
                chroma_format_idc: sps.chroma_format_idc,
                full_range: sps.video_full_range,
            })
            .next_back(),
        VideoCodecKind::H264 => iter_annex_b_nals(annex_b)
            .into_iter()
            .filter(|n| n.body.len() >= 4 && (n.body[0] & 0x1F) == 7)
            .filter_map(|n| parse_h264_sps_hint(n.body))
            .next_back(),
        VideoCodecKind::Av1 => parse_av1_sequence_header_hint(annex_b),
    }
}

/// 浅解析 H.264 SPS NAL 的 `chroma_format_idc`、亮度位深及 VUI `video_full_range_flag`。
pub fn parse_h264_sps_hint(sps_nal: &[u8]) -> Option<StreamFormatHint> {
    let profile_idc = *sps_nal.get(1)?;
    let rb = unescape_rbsp(sps_nal.get(4..)?, 256);
    let mut r = BitReader::new(&rb);
    let _sps_id = r.ue_max(31).ok()?;
    let (bit_depth, chroma_format_idc) = if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        let chroma = r.ue_max(3).ok()? as u8;
        if chroma == 3 {
            let _ = r.flag().ok()?;
        }
        let bd_luma = r.ue_max(6).ok()? as u8 + 8;
        let _bd_chroma = r.ue_max(6).ok()?;
        let _qpprime_zero = r.flag().ok()?;
        if r.flag().ok()? {
            // seq_scaling_matrix_present_flag
            let count = if chroma != 3 { 8 } else { 12 };
            for i in 0..count {
                if r.flag().ok()? {
                    let size = if i < 6 { 16 } else { 64 };
                    let mut last_scale = 8i32;
                    let mut next_scale = 8i32;
                    for _ in 0..size {
                        if next_scale != 0 {
                            let delta = r.se_range(-128, 127).ok()?;
                            next_scale = (last_scale + delta + 256) % 256;
                        }
                        if next_scale != 0 {
                            last_scale = next_scale;
                        }
                    }
                }
            }
        }
        (bd_luma, chroma)
    } else {
        (8, 1)
    };

    // 继续向后解析直至 VUI，失败时仍保留已解析出的位深与色度（full_range 回落 false）。
    let full_range = parse_h264_sps_vui_full_range(&mut r).unwrap_or(false);
    Some(StreamFormatHint {
        bit_depth,
        chroma_format_idc,
        full_range,
    })
}

/// 按 ITU-T H.264 7.3.2.1.1 从 `log2_max_frame_num_minus4` 续读至 VUI `video_full_range_flag`。
fn parse_h264_sps_vui_full_range(r: &mut BitReader<'_>) -> Result<bool, AppError> {
    let _log2_max_frame_num = r.ue_max(12)?;
    let pic_order_cnt_type = r.ue_max(2)?;
    if pic_order_cnt_type == 0 {
        let _ = r.ue_max(12)?;
    } else if pic_order_cnt_type == 1 {
        let _ = r.flag()?;
        let _ = r.se_range(i32::MIN + 1, i32::MAX)?;
        let _ = r.se_range(i32::MIN + 1, i32::MAX)?;
        let n = r.ue_max(255)?;
        for _ in 0..n {
            let _ = r.se_range(i32::MIN + 1, i32::MAX)?;
        }
    }
    let _max_num_ref_frames = r.ue_max(16)?;
    let _gaps = r.flag()?;
    let _pic_w = r.ue_max(4096)?;
    let _pic_h = r.ue_max(4096)?;
    let frame_mbs_only = r.flag()?;
    if !frame_mbs_only {
        let _mb_adaptive = r.flag()?;
    }
    let _direct_8x8 = r.flag()?;
    if r.flag()? {
        // frame_cropping_flag
        for _ in 0..4 {
            let _ = r.ue_max(16384)?;
        }
    }
    if !r.flag()? {
        // vui_parameters_present_flag == 0
        return Ok(false);
    }
    if r.flag()? && r.bits(8)? == 255 {
        // aspect_ratio_info_present_flag + Extended_SAR
        r.skip(32)?;
    }
    if r.flag()? {
        // overscan_info_present_flag
        r.skip(1)?;
    }
    if r.flag()? {
        // video_signal_type_present_flag
        r.skip(3)?; // video_format
        return r.flag();
    }
    Ok(false)
}

/// 扫描 AV1 低开销比特流（OBU 序列）提取 `OBU_SEQUENCE_HEADER` 中的位深、色度采样与 `color_range`。
pub fn parse_av1_sequence_header_hint(obu_stream: &[u8]) -> Option<StreamFormatHint> {
    let mut pos = 0usize;
    while pos < obu_stream.len() {
        let header = obu_stream[pos];
        pos += 1;
        if (header & 0x80) != 0 {
            return None;
        }
        let obu_type = (header >> 3) & 0x0F;
        let has_extension = (header & 0x04) != 0;
        let has_size = (header & 0x02) != 0;
        if has_extension {
            if pos >= obu_stream.len() {
                return None;
            }
            pos += 1;
        }
        let payload_len = if has_size {
            let (len, consumed) = read_leb128(&obu_stream[pos..])?;
            pos += consumed;
            len
        } else {
            obu_stream.len().saturating_sub(pos)
        };
        if pos.saturating_add(payload_len) > obu_stream.len() {
            return None;
        }
        let payload = &obu_stream[pos..pos + payload_len];
        pos += payload_len;
        if obu_type == 1 {
            return parse_av1_seq_hdr_payload(payload);
        }
    }
    None
}

fn read_leb128(data: &[u8]) -> Option<(usize, usize)> {
    let mut value: usize = 0;
    for (i, &b) in data.iter().take(8).enumerate() {
        value |= usize::from(b & 0x7F) << (i * 7);
        if (b & 0x80) == 0 {
            return Some((value, i + 1));
        }
    }
    None
}

/// 按 AV1 规范 5.5.1 解析 `sequence_header_obu` 内的 `color_config()`（位深、色度与 `color_range`）。
fn parse_av1_seq_hdr_payload(payload: &[u8]) -> Option<StreamFormatHint> {
    let mut r = BitReader::new(payload);
    let seq_profile = r.bits(3).ok()? as u8;
    let _still_picture = r.flag().ok()?;
    let reduced_still_picture_header = r.flag().ok()?;
    if reduced_still_picture_header {
        r.skip(5).ok()?; // seq_level_idx[0]
    } else {
        let timing_info_present = r.flag().ok()?;
        let mut decoder_model_info_present = false;
        let mut buffer_delay_len_minus1 = 0u32;
        if timing_info_present {
            r.skip(64).ok()?; // num_units_in_display_tick + time_scale
            if r.flag().ok()? {
                // equal_picture_interval -> uvlc
                let _ = read_av1_uvlc(&mut r)?;
            }
            decoder_model_info_present = r.flag().ok()?;
            if decoder_model_info_present {
                buffer_delay_len_minus1 = r.bits(5).ok()?;
                r.skip(32 + 5 + 5).ok()?;
            }
        }
        let initial_display_delay_present = r.flag().ok()?;
        let op_cnt_minus1 = r.bits(5).ok()?;
        for _ in 0..=op_cnt_minus1 {
            r.skip(12).ok()?; // operating_point_idc
            let level = r.bits(5).ok()?;
            if level > 7 {
                r.skip(1).ok()?; // seq_tier
            }
            if decoder_model_info_present && r.flag().ok()? {
                let n = (buffer_delay_len_minus1 + 1) as usize;
                r.skip(n + n + 1).ok()?;
            }
            if initial_display_delay_present && r.flag().ok()? {
                r.skip(4).ok()?;
            }
        }
    }
    let frame_w_bits = r.bits(4).ok()? + 1;
    let frame_h_bits = r.bits(4).ok()? + 1;
    r.skip((frame_w_bits + frame_h_bits) as usize).ok()?;
    let frame_id_present = if reduced_still_picture_header {
        false
    } else {
        r.flag().ok()?
    };
    if frame_id_present {
        r.skip(7).ok()?;
    }
    r.skip(3).ok()?; // use_128x128_superblock, enable_filter_intra, enable_intra_edge_filter
    if !reduced_still_picture_header {
        r.skip(4).ok()?;
        let enable_order_hint = r.flag().ok()?;
        if enable_order_hint {
            r.skip(2).ok()?;
        }
        let seq_force_screen_content_tools = if r.flag().ok()? {
            2
        } else {
            r.bits(1).ok()?
        };
        if seq_force_screen_content_tools > 0 && !r.flag().ok()? {
            r.skip(1).ok()?;
        }
        if enable_order_hint {
            r.skip(3).ok()?;
        }
    }
    r.skip(3).ok()?; // enable_superres, enable_cdef, enable_restoration
    // color_config():
    let high_bitdepth = r.flag().ok()?;
    let bit_depth = if seq_profile == 2 && high_bitdepth {
        if r.flag().ok()? { 12 } else { 10 }
    } else if high_bitdepth {
        10
    } else {
        8
    };
    let mono_chrome = if seq_profile == 1 {
        false
    } else {
        r.flag().ok()?
    };
    let color_desc_present = r.flag().ok()?;
    let (cp, tc, mc) = if color_desc_present {
        (r.bits(8).ok()?, r.bits(8).ok()?, r.bits(8).ok()?)
    } else {
        (2, 2, 2)
    };
    let full_range = if mono_chrome {
        r.flag().ok()?
    } else if cp == 1 && tc == 13 && mc == 0 {
        true
    } else {
        r.flag().ok()?
    };
    let chroma_format_idc = if mono_chrome {
        0
    } else if seq_profile == 1 {
        3
    } else {
        1
    };
    Some(StreamFormatHint {
        bit_depth,
        chroma_format_idc,
        full_range,
    })
}

fn read_av1_uvlc(r: &mut BitReader<'_>) -> Option<u32> {
    let mut leading_zeros = 0u32;
    while !r.flag().ok()? {
        leading_zeros += 1;
        if leading_zeros >= 32 {
            return Some(u32::MAX);
        }
    }
    if leading_zeros == 0 {
        return Some(0);
    }
    let val = r.bits(leading_zeros).ok()?;
    Some(val.saturating_add((1u32 << leading_zeros) - 1))
}

/// 配置硬件解码器输入压缩媒体类型（H.264 / HEVC）。
pub(crate) fn configure_decoder_input_type(
    transform: &IMFTransform,
    codec: VideoCodecKind,
) -> Result<(), AppError> {
    let subtype = codec_to_mf_subtype(codec)?;
    // SAFETY: 构造输入媒体类型并绑定到流 0，附带 1080p@60 初始占位供 HEVC MFT 启动期枚举输出类型。
    unsafe {
        let in_type: IMFMediaType = MFCreateMediaType()
            .map_err(|err| AppError::Media(format!("MFCreateMediaType(dec_in) 失败：{err}")))?;
        in_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|err| AppError::Media(format!("设置解码输入主类型失败：{err}")))?;
        in_type
            .SetGUID(&MF_MT_SUBTYPE, &subtype)
            .map_err(|err| AppError::Media(format!("设置解码输入子类型失败：{err}")))?;
        let _ = in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(1920, 1080));
        let _ = in_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(60, 1));
        let _ = in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1));
        let _ = in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32);
        transform
            .SetInputType(0, &in_type, 0)
            .map_err(|err| AppError::Media(format!("硬件解码器 SetInputType 失败：{err}")))
    }
}

/// 收集解码器全部可用输出媒体类型，严格按 `hint` 位深与色度优先级而非驱动枚举顺序设置输出格式。
pub(crate) fn select_decoder_output_type(
    transform: &IMFTransform,
    hint: StreamFormatHint,
) -> Result<OutputFormatInfo, AppError> {
    let mut candidates: Vec<(IMFMediaType, DecoderPixelFormat)> = Vec::new();
    // SAFETY: 先无副作用完整枚举流 0 的可用输出类型，再按 `preferred_decoder_output_order` 择优绑定。
    unsafe {
        for idx in 0..128u32 {
            let Ok(mt) = transform.GetOutputAvailableType(0, idx) else {
                break;
            };
            if let Ok(sub) = mt.GetGUID(&MF_MT_SUBTYPE)
                && let Some(fmt) = DecoderPixelFormat::from_mf_subtype(sub)
            {
                candidates.push((mt, fmt));
            }
        }
        let mut last_error = String::new();
        for wanted in preferred_decoder_output_order(hint) {
            for (candidate, pixel_format) in &candidates {
                if *pixel_format != wanted {
                    continue;
                }
                if let Err(err) = transform.SetOutputType(0, candidate, 0) {
                    last_error = format!("{pixel_format:?}: {err}");
                    continue;
                }
                let active = transform
                    .GetOutputCurrentType(0)
                    .unwrap_or_else(|_| candidate.clone());
                let active_attrs = active.cast().map_err(|err| {
                    AppError::Media(format!("转换输出媒体类型 IMFAttributes 失败：{err}"))
                })?;
                let (coded_w, coded_h) =
                    get_attr_u64(&active_attrs, &MF_MT_FRAME_SIZE).map_or((0, 0), unpack_u64);
                let (disp_w, disp_h) =
                    get_attr_struct::<MFVideoArea>(&active_attrs, &MF_MT_MINIMUM_DISPLAY_APERTURE)
                        .map_or((coded_w, coded_h), |area| {
                            (
                                (area.Area.cx.max(0) as u32).min(coded_w.max(1)),
                                (area.Area.cy.max(0) as u32).min(coded_h.max(1)),
                            )
                        });
                let min_stride = pixel_format.row_bytes(coded_w);
                let stride = get_attr_u32(&active_attrs, &MF_MT_DEFAULT_STRIDE)
                    .map(|raw| (raw as i32).unsigned_abs())
                    .filter(|&s| s >= min_stride)
                    .unwrap_or(min_stride);
                return Ok(OutputFormatInfo {
                    pixel_format: *pixel_format,
                    coded_height: coded_h,
                    display_width: if disp_w == 0 { coded_w } else { disp_w },
                    display_height: if disp_h == 0 { coded_h } else { disp_h },
                    stride,
                });
            }
        }
        Err(AppError::Media(format!(
            "硬件解码器未提供兼容的 NV12 / P010 / AYUV / IYUV 输出媒体类型（{last_error}）"
        )))
    }
}

/// 将解码器输出缓冲（`IMFDXGIBuffer` / `IMF2DBuffer` / 线性缓冲）规范化复制到 `surface_scratch`。
pub(crate) fn extract_decoder_surface_to_scratch(
    buffer: &IMFMediaBuffer,
    d3d11: Option<&MfD3d11Context>,
    staging: &mut StagingTextureCache,
    spec: SurfaceExtractSpec,
    surface_scratch: &mut Vec<u8>,
) -> Result<DecodedSurfaceLayout, AppError> {
    let SurfaceExtractSpec {
        output_format,
        width,
        height,
        coded_h,
    } = spec;
    if let Ok(dxgi_buf) = buffer.cast::<IMFDXGIBuffer>()
        && let Some(d3d) = d3d11
        && let Ok(layout) =
            copy_dxgi_surface_to_scratch(d3d, staging, &dxgi_buf, width, height, surface_scratch)
    {
        return Ok(layout);
    }

    let fmt = output_format.pixel_format;
    let row_bytes = fmt.row_bytes(width) as usize;
    if let Ok(buf2d) = buffer.cast::<IMF2DBuffer>() {
        let (mut scan0, mut pitch) = (ptr::null_mut(), 0i32);
        // SAFETY: 配对 `Lock2D` / `Unlock2D`，拒绝负 pitch 防止高地址越界。
        if unsafe { buf2d.Lock2D(&mut scan0, &mut pitch) }.is_ok() {
            let res = if !scan0.is_null() && pitch > 0 && (pitch as usize) >= row_bytes {
                unsafe {
                    copy_decoder_surface_bytes(
                        fmt,
                        scan0,
                        pitch as usize,
                        coded_h as usize,
                        row_bytes,
                        height as usize,
                        surface_scratch,
                    );
                }
                Ok(fmt.into_surface_layout(row_bytes as u32))
            } else {
                Err(AppError::Media(format!(
                    "Lock2D 步长非法：pitch={pitch}, min={row_bytes}"
                )))
            };
            let _ = unsafe { buf2d.Unlock2D() };
            if res.is_ok() {
                return res;
            }
        }
    }

    let (mut raw_ptr, mut cur_len) = (ptr::null_mut(), 0u32);
    // SAFETY: 锁定线性缓冲并验证总字节数覆盖全部平面后拷贝，随后立即 `Unlock`。
    unsafe {
        buffer
            .Lock(&mut raw_ptr, None, Some(&mut cur_len))
            .map_err(|err| AppError::Media(format!("IMFMediaBuffer::Lock 失败：{err}")))?;
    }
    let stride = (output_format.stride as usize).max(row_bytes);
    let (ch, h) = (coded_h as usize, height as usize);
    let needed = match fmt {
        DecoderPixelFormat::Nv12 | DecoderPixelFormat::P010 => stride.checked_mul(ch + h / 2),
        DecoderPixelFormat::I420 => stride
            .checked_mul(ch)
            .and_then(|y| (stride / 2).checked_mul(ch / 2 + h / 2)?.checked_add(y)),
        DecoderPixelFormat::Ayuv => stride.checked_mul(h),
    };
    let result = if !raw_ptr.is_null()
        && let Some(min_bytes) = needed
        && (cur_len as usize) >= min_bytes
    {
        unsafe {
            copy_decoder_surface_bytes(
                fmt,
                raw_ptr,
                stride,
                coded_h as usize,
                row_bytes,
                height as usize,
                surface_scratch,
            );
        }
        Ok(fmt.into_surface_layout(row_bytes as u32))
    } else {
        Err(AppError::Media(format!(
            "线性 {fmt:?} 输出长度不足：actual={cur_len}, needed={needed:?}"
        )))
    };
    let _ = unsafe { buffer.Unlock() };
    result
}

/// 将 `scratch.surface` 中已规整布局的 YUV 数据转换为 BGRA8 写入 `dst_bgra`。
pub(crate) fn convert_scratch_surface_to_bgra(
    layout: DecodedSurfaceLayout,
    out: DirectBgraOutputSpec,
    scratch: &mut DecoderScratchBuffers,
    dst_bgra: &mut Vec<u8>,
) -> Result<(), AppError> {
    let (width, height, bgra_stride, color_space) =
        (out.width, out.height, out.bgra_stride, out.color_space);
    match layout {
        DecodedSurfaceLayout::Nv12 { stride_bytes } => {
            let l = Nv12Layout::with_strides(width, height, stride_bytes, stride_bytes)?;
            nv12_planes_to_bgra_into_with_scratch(
                &scratch.surface[..l.y_len],
                &scratch.surface[l.y_len..l.total_len],
                l,
                color_space,
                bgra_stride,
                &mut scratch.uv,
                dst_bgra,
            )
        }
        DecodedSurfaceLayout::P010 { stride_bytes } => {
            let l = P010Layout::with_byte_strides(width, height, stride_bytes, stride_bytes)?;
            p010_to_bgra_into(
                &scratch.surface,
                l,
                color_space,
                bgra_stride,
                &mut scratch.p010_u16,
                dst_bgra,
            )
        }
        DecodedSurfaceLayout::Ayuv { stride_bytes } => {
            let l = AyuvLayout::with_stride(width, height, stride_bytes)?;
            ayuv_to_bgra_into(
                &scratch.surface,
                l,
                color_space,
                bgra_stride,
                dst_bgra,
            )
        }
        DecodedSurfaceLayout::I420 { stride_bytes } => {
            let l = I420Layout::with_strides(
                width,
                height,
                stride_bytes,
                stride_bytes / 2,
                stride_bytes / 2,
            )?;
            i420_to_bgra_into(
                &scratch.surface,
                l,
                color_space,
                bgra_stride,
                dst_bgra,
            )
        }
    }
}

/// 按解码表面像素格式将步长对齐平面紧密拷贝至 `dst_bytes`。
unsafe fn copy_decoder_surface_bytes(
    fmt: DecoderPixelFormat,
    src_base: *const u8,
    src_stride: usize,
    coded_h: usize,
    row_bytes: usize,
    height: usize,
    dst_bytes: &mut Vec<u8>,
) {
    // SAFETY: 调用方已验证 `src_base` 非空且缓冲区大小覆盖目标平面扫描行。
    unsafe {
        match fmt {
            DecoderPixelFormat::Nv12 | DecoderPixelFormat::P010 => {
                copy_semiplanar_strided(
                    src_base, src_stride, coded_h, row_bytes, height, dst_bytes,
                );
            }
            DecoderPixelFormat::I420 => {
                copy_i420_planar_strided(
                    src_base, src_stride, coded_h, row_bytes, height, dst_bytes,
                );
            }
            DecoderPixelFormat::Ayuv => {
                copy_packed_rows_strided(src_base, src_stride, row_bytes, height, dst_bytes);
            }
        }
    }
}
