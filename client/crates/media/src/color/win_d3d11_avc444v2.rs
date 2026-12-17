//! Windows D3D11 HLSL（SM 5.0）AVC444v2 垂直拼接双 4:2:0 打包与解包着色器字节码模块。
//!
//! 复用系统内置 `d3dcompiler_47.dll`（经由 `crate::win_d3dcompiler::compile_hlsl` 安全加载）与 `OnceLock`
//! 进程级缓存，为 GPU 显存零拷贝管线提供与 `avc444v2_pack.rs` 完全一致的空间相干 2×2 双射着色器：
//! - `avc444v2_pack_y_shader_bytecode()`：BGRA8 → `W × 2H` `R8_UNORM` 拼接 Y 平面；
//! - `avc444v2_pack_uv_shader_bytecode()`：BGRA8 → `(W/2) × H` `R8G8_UNORM` 拼接 UV 平面；
//! - `avc444v2_unpack_bgra_shader_bytecode()`：拼接 Y SRV + 拼接 UV SRV → 全分辨率 `W × H` 真 4:4:4 BGRA8。
//!
//! 均通过 `cbuffer Avc444v2Params : register(b0)` 中的 `full_range` 标志无缝支持 BT.709 Full 与 Limited 范围。
//!
//! @author kongweiguang

use std::sync::OnceLock;

use nndesk_application::AppError;

use super::ColorSpace;
use crate::win_d3dcompiler::compile_hlsl;

/// AVC444v2 D3D11 着色器 16 字节对齐常量缓冲结构（与 HLSL `cbuffer Avc444v2Params : register(b0)` 严格一致）。
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Avc444v2ShaderParams {
    pub src_width: u32,
    pub src_height: u32,
    pub full_range: u32,
    pub _pad: u32,
}

impl Avc444v2ShaderParams {
    /// 根据源分辨率与色彩空间构造 16 字节对齐的着色器常量缓冲参数。
    pub const fn new(src_width: u32, src_height: u32, color_space: ColorSpace) -> Self {
        let full_range = match color_space {
            ColorSpace::Bt709Full | ColorSpace::Bt601Full => 1,
            ColorSpace::Bt709Limited | ColorSpace::Bt601Limited => 0,
        };
        Self {
            src_width,
            src_height,
            full_range,
            _pad: 0,
        }
    }
}

/// 全屏三角形顶点着色器（SM 5.0，零顶点缓冲 3 顶点覆盖裁剪空间）。
const HLSL_AVC444V2_FULLSCREEN_VS: &str = r#"
float4 main_vs(uint id : SV_VertexID) : SV_Position {
    float x = float((id << 1) & 2) * 2.0 - 1.0;
    float y = 1.0 - float(id & 2) * 2.0;
    return float4(x, y, 0.0, 1.0);
}
"#;

/// BGRA8 → `W × 2H` `R8_UNORM` 垂直拼接 Y 平面像素着色器（SM 5.0）。
/// 上半区 `0..H` 输出全分辨率亮度 `Y(x, y)`；
/// 下半区上段 `H..H+H/2` 左/右分别输出 `U/V(2x+1, 2y)`；
/// 下半区下段 `H+H/2..2H` 左/右分别输出 `U/V(2x, 2y+1)`。
const HLSL_AVC444V2_PACK_Y_PS: &str = r#"
Texture2D<float4> src_bgra : register(t0);
cbuffer Avc444v2Params : register(b0) {
    uint src_width;
    uint src_height;
    uint full_range;
    uint _pad;
};

float3 rgb_to_bt709_yuv_unorm(float3 rgb) {
    if (full_range != 0u) {
        float y = (0.21260000 * rgb.r + 0.71520000 * rgb.g + 0.07220000 * rgb.b) * 255.0;
        float u = (-0.11457211 * rgb.r - 0.38542789 * rgb.g + 0.50000000 * rgb.b) * 255.0 + 128.0;
        float v = (0.50000000 * rgb.r - 0.45415291 * rgb.g - 0.04584709 * rgb.b) * 255.0 + 128.0;
        return float3(
            clamp(floor(y + 0.5), 0.0, 255.0),
            clamp(floor(u + 0.5), 0.0, 255.0),
            clamp(floor(v + 0.5), 0.0, 255.0)
        ) * (1.0 / 255.0);
    } else {
        float y = (0.18258588 * rgb.r + 0.61423059 * rgb.g + 0.06200706 * rgb.b) * 255.0 + 16.0;
        float u = (-0.10064373 * rgb.r - 0.33857195 * rgb.g + 0.43921569 * rgb.b) * 255.0 + 128.0;
        float v = (0.43921569 * rgb.r - 0.39894216 * rgb.g - 0.04027352 * rgb.b) * 255.0 + 128.0;
        return float3(
            clamp(floor(y + 0.5), 16.0, 235.0),
            clamp(floor(u + 0.5), 16.0, 240.0),
            clamp(floor(v + 0.5), 16.0, 240.0)
        ) * (1.0 / 255.0);
    }
}

float main_ps(float4 pos : SV_Position) : SV_Target {
    uint2 p = uint2(pos.xy);
    uint half_w = src_width >> 1u;
    uint half_h = src_height >> 1u;

    if (p.y < src_height) {
        float3 rgb = src_bgra.Load(int3(int(p.x), int(p.y), 0)).rgb;
        return rgb_to_bt709_yuv_unorm(rgb).x;
    }

    uint bot_y = p.y - src_height;
    bool is_right = (p.x >= half_w);
    uint cx = is_right ? (p.x - half_w) : p.x;
    uint2 src_coord;
    if (bot_y < half_h) {
        src_coord = uint2((cx << 1u) + 1u, bot_y << 1u);
    } else {
        uint cy = bot_y - half_h;
        src_coord = uint2(cx << 1u, (cy << 1u) + 1u);
    }
    float3 rgb = src_bgra.Load(int3(int(src_coord.x), int(src_coord.y), 0)).rgb;
    float3 yuv = rgb_to_bt709_yuv_unorm(rgb);
    return is_right ? yuv.z : yuv.y;
}
"#;

/// BGRA8 → `(W/2) × H` `R8G8_UNORM` 垂直拼接 UV 平面像素着色器（SM 5.0）。
/// 上半区 `0..H/2` 输出偶行偶列 `U/V(2x, 2y)`；下半区 `H/2..H` 输出奇行奇列 `U/V(2x+1, 2y+1)`。
const HLSL_AVC444V2_PACK_UV_PS: &str = r#"
Texture2D<float4> src_bgra : register(t0);
cbuffer Avc444v2Params : register(b0) {
    uint src_width;
    uint src_height;
    uint full_range;
    uint _pad;
};

float2 rgb_to_bt709_uv_unorm(float3 rgb) {
    if (full_range != 0u) {
        float u = (-0.11457211 * rgb.r - 0.38542789 * rgb.g + 0.50000000 * rgb.b) * 255.0 + 128.0;
        float v = (0.50000000 * rgb.r - 0.45415291 * rgb.g - 0.04584709 * rgb.b) * 255.0 + 128.0;
        return float2(
            clamp(floor(u + 0.5), 0.0, 255.0),
            clamp(floor(v + 0.5), 0.0, 255.0)
        ) * (1.0 / 255.0);
    } else {
        float u = (-0.10064373 * rgb.r - 0.33857195 * rgb.g + 0.43921569 * rgb.b) * 255.0 + 128.0;
        float v = (0.43921569 * rgb.r - 0.39894216 * rgb.g - 0.04027352 * rgb.b) * 255.0 + 128.0;
        return float2(
            clamp(floor(u + 0.5), 16.0, 240.0),
            clamp(floor(v + 0.5), 16.0, 240.0)
        ) * (1.0 / 255.0);
    }
}

float2 main_ps(float4 pos : SV_Position) : SV_Target {
    uint2 p = uint2(pos.xy);
    uint half_h = src_height >> 1u;
    uint2 src_coord;
    if (p.y < half_h) {
        src_coord = uint2(p.x << 1u, p.y << 1u);
    } else {
        uint cy = p.y - half_h;
        src_coord = uint2((p.x << 1u) + 1u, (cy << 1u) + 1u);
    }
    float3 rgb = src_bgra.Load(int3(int(src_coord.x), int(src_coord.y), 0)).rgb;
    return rgb_to_bt709_uv_unorm(rgb);
}
"#;

/// 垂直拼接 NV12（`stacked_y` `R8_UNORM` + `stacked_uv` `R8G8_UNORM`）→ 全分辨率 `W × H` 真 4:4:4 BGRA8 像素着色器（SM 5.0）。
const HLSL_AVC444V2_UNPACK_BGRA_PS: &str = r#"
Texture2D<float> stacked_y : register(t0);
Texture2D<float2> stacked_uv : register(t1);
cbuffer Avc444v2Params : register(b0) {
    uint src_width;
    uint src_height;
    uint full_range;
    uint _pad;
};

float4 main_ps(float4 pos : SV_Position) : SV_Target {
    uint2 p = uint2(pos.xy);
    uint half_w = src_width >> 1u;
    uint half_h = src_height >> 1u;
    uint cx = p.x >> 1u;
    uint cy = p.y >> 1u;
    uint odd_x = p.x & 1u;
    uint odd_y = p.y & 1u;

    float y_norm = stacked_y.Load(int3(int(p.x), int(p.y), 0));
    float2 uv_norm;
    if (odd_x == 0u && odd_y == 0u) {
        uv_norm = stacked_uv.Load(int3(int(cx), int(cy), 0));
    } else if (odd_x == 1u && odd_y == 0u) {
        int row = int(src_height + cy);
        uv_norm = float2(
            stacked_y.Load(int3(int(cx), row, 0)),
            stacked_y.Load(int3(int(half_w + cx), row, 0))
        );
    } else if (odd_x == 0u && odd_y == 1u) {
        int row = int(src_height + half_h + cy);
        uv_norm = float2(
            stacked_y.Load(int3(int(cx), row, 0)),
            stacked_y.Load(int3(int(half_w + cx), row, 0))
        );
    } else {
        uv_norm = stacked_uv.Load(int3(int(cx), int(half_h + cy), 0));
    }

    float y_255 = y_norm * 255.0;
    float u_255 = uv_norm.x * 255.0;
    float v_255 = uv_norm.y * 255.0;

    float y;
    float u;
    float v;
    if (full_range != 0u) {
        y = y_255 * (1.0 / 255.0);
        u = (u_255 - 128.0) * (1.0 / 255.0);
        v = (v_255 - 128.0) * (1.0 / 255.0);
    } else {
        y = (y_255 - 16.0) * (1.0 / 219.0);
        u = (u_255 - 128.0) * (1.0 / 224.0);
        v = (v_255 - 128.0) * (1.0 / 224.0);
    }

    float r = saturate(y + 1.57480000 * v);
    float g = saturate(y - 0.18732427 * u - 0.46812427 * v);
    float b = saturate(y + 1.85560000 * u);
    return float4(r, g, b, 1.0);
}
"#;

static COMPILED_FULLSCREEN_VS: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
static COMPILED_PACK_Y_PS: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
static COMPILED_PACK_UV_PS: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
static COMPILED_UNPACK_BGRA_PS: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();

/// 获取（并缓存）SM 5.0 全屏三角形顶点着色器 DXBC 字节码。
pub fn avc444v2_fullscreen_vs_bytecode() -> Result<&'static [u8], AppError> {
    let cached = COMPILED_FULLSCREEN_VS
        .get_or_init(|| compile_hlsl(HLSL_AVC444V2_FULLSCREEN_VS, c"main_vs", c"vs_5_0"));
    match cached {
        Ok(vs) => Ok(vs.as_slice()),
        Err(msg) => Err(AppError::Media(msg.clone())),
    }
}

/// 获取（并缓存）AVC444v2 拼接 Y 平面（BGRA8 → `W × 2H` `R8_UNORM`）的（VS, PS）DXBC 字节码对。
pub fn avc444v2_pack_y_shader_bytecode() -> Result<(&'static [u8], &'static [u8]), AppError> {
    let vs = avc444v2_fullscreen_vs_bytecode()?;
    let cached = COMPILED_PACK_Y_PS
        .get_or_init(|| compile_hlsl(HLSL_AVC444V2_PACK_Y_PS, c"main_ps", c"ps_5_0"));
    match cached {
        Ok(ps) => Ok((vs, ps.as_slice())),
        Err(msg) => Err(AppError::Media(msg.clone())),
    }
}

/// 获取（并缓存）AVC444v2 拼接 UV 平面（BGRA8 → `(W/2) × H` `R8G8_UNORM`）的（VS, PS）DXBC 字节码对。
pub fn avc444v2_pack_uv_shader_bytecode() -> Result<(&'static [u8], &'static [u8]), AppError> {
    let vs = avc444v2_fullscreen_vs_bytecode()?;
    let cached = COMPILED_PACK_UV_PS
        .get_or_init(|| compile_hlsl(HLSL_AVC444V2_PACK_UV_PS, c"main_ps", c"ps_5_0"));
    match cached {
        Ok(ps) => Ok((vs, ps.as_slice())),
        Err(msg) => Err(AppError::Media(msg.clone())),
    }
}

/// 获取（并缓存）AVC444v2 解包着色器（拼接 Y + 拼接 UV → 全分辨率 `W × H` 真 4:4:4 BGRA8）的（VS, PS）DXBC 字节码对。
pub fn avc444v2_unpack_bgra_shader_bytecode() -> Result<(&'static [u8], &'static [u8]), AppError> {
    let vs = avc444v2_fullscreen_vs_bytecode()?;
    let cached = COMPILED_UNPACK_BGRA_PS
        .get_or_init(|| compile_hlsl(HLSL_AVC444V2_UNPACK_BGRA_PS, c"main_ps", c"ps_5_0"));
    match cached {
        Ok(ps) => Ok((vs, ps.as_slice())),
        Err(msg) => Err(AppError::Media(msg.clone())),
    }
}
