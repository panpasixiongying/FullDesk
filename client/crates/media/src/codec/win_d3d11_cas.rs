//! Windows D3D11 HLSL GPU 对比度自适应锐化（AMD FidelityFX CAS）后处理管线。
//!
//! 复用内置 `d3dcompiler_47.dll` 编译全屏 CAS 像素着色器，在 GPU 显存中完成零光晕对比度自适应锐化，
//! 并导出 `cas_shader_bytecode()` 供 D3D11/WARP 回归测试验证编译与像素正确性。
//!
//! @author kongweiguang

use std::sync::OnceLock;

use nndesk_application::AppError;
use nndesk_domain::SharpnessMode;
use windows::{
    Win32::Graphics::{
        Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_TEXTURE2D},
        Direct3D11::{
            D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
            D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
            D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_SUBRESOURCE_DATA,
            D3D11_TEX2D_SRV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
            D3D11_VIEWPORT, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
            ID3D11RenderTargetView, ID3D11Resource, ID3D11ShaderResourceView, ID3D11Texture2D,
            ID3D11VertexShader,
        },
        Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
    },
    core::Interface,
};

use crate::win_d3dcompiler::{CompiledShaderPair, compile_hlsl};

/// 全屏三角形顶点着色器（零顶点缓冲，3 顶点直接覆盖裁剪空间）。
const HLSL_CAS_FULLSCREEN_VS: &str = r#"
float4 main_vs(uint id : SV_VertexID) : SV_Position {
    float x = float((id << 1) & 2) * 2.0 - 1.0;
    float y = 1.0 - float(id & 2) * 2.0;
    return float4(x, y, 0.0, 1.0);
}
"#;

/// AMD FidelityFX CAS 对比度自适应锐化像素着色器（含局部极值防振铃钳制）。
const HLSL_CAS_SHARPEN_PS: &str = r#"
Texture2D<float4> src_bgra : register(t0);
cbuffer CasParams : register(b0) {
    float peak;
    float inv_width;
    float inv_height;
    float _pad;
};

float4 main_ps(float4 pos : SV_Position) : SV_Target {
    int2 p = int2(pos.xy);
    uint w, h;
    src_bgra.GetDimensions(w, h);
    int2 max_p = int2(int(w) - 1, int(h) - 1);
    float3 c = src_bgra.Load(int3(clamp(p, int2(0, 0), max_p), 0)).rgb;
    if (peak >= 0.0 || p.x <= 0 || p.y <= 0 || p.x >= max_p.x || p.y >= max_p.y) {
        return float4(c, 1.0);
    }
    float3 t = src_bgra.Load(int3(p + int2(0, -1), 0)).rgb;
    float3 b = src_bgra.Load(int3(p + int2(0,  1), 0)).rgb;
    float3 l = src_bgra.Load(int3(p + int2(-1, 0), 0)).rgb;
    float3 r = src_bgra.Load(int3(p + int2( 1, 0), 0)).rgb;

    float min_g = min(c.g, min(min(t.g, b.g), min(l.g, r.g)));
    float max_g = max(c.g, max(max(t.g, b.g), max(l.g, r.g)));
    float amp = (max_g > 1e-6) ? sqrt(saturate(min(min_g, 1.0 - max_g) / max_g)) : 0.0;
    float w_cas = amp * peak;
    float inv_norm = rcp(1.0 + 4.0 * w_cas);

    float3 out_rgb = ((t + b + l + r) * w_cas + c) * inv_norm;
    float3 lo = min(c, min(min(t, b), min(l, r)));
    float3 hi = max(c, max(max(t, b), max(l, r)));
    return float4(clamp(out_rgb, lo, hi), 1.0);
}
"#;

static COMPILED_CAS_SHADERS: OnceLock<Result<CompiledShaderPair, String>> = OnceLock::new();

/// 获取（并缓存）编译后的 GPU CAS（VS, PS）DXBC 字节码，供运行期与 D3D11/WARP 回归测试共享。
pub fn cas_shader_bytecode() -> Result<(&'static [u8], &'static [u8]), AppError> {
    let cached = COMPILED_CAS_SHADERS.get_or_init(|| {
        let vs = compile_hlsl(HLSL_CAS_FULLSCREEN_VS, c"main_vs", c"vs_4_0")?;
        let ps = compile_hlsl(HLSL_CAS_SHARPEN_PS, c"main_ps", c"ps_4_0")?;
        Ok((vs, ps))
    });
    match cached {
        Ok((vs, ps)) => Ok((vs.as_slice(), ps.as_slice())),
        Err(msg) => Err(AppError::Media(msg.clone())),
    }
}

struct CasSurfaces {
    width: u32,
    height: u32,
    src_tex: ID3D11Texture2D,
    src_srv: ID3D11ShaderResourceView,
    dst_tex: ID3D11Texture2D,
    dst_rtv: ID3D11RenderTargetView,
    staging_tex: ID3D11Texture2D,
}

/// D3D11 GPU CAS 锐化后处理器（支持直接操作 GPU BGRA8 纹理或 BGRA8 内存帧复用回读）。
pub struct D3d11CasPostProcessor {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cbuffer: ID3D11Buffer,
    surfaces: Option<CasSurfaces>,
}

// SAFETY: 仅由所属解码/渲染线程串行使用，且所属 `ID3D11Device` 已开启多线程保护。
unsafe impl Send for D3d11CasPostProcessor {}

impl D3d11CasPostProcessor {
    /// 在指定 D3D11 设备上编译并创建 GPU CAS 锐化后处理器。
    pub fn new(device: ID3D11Device, context: ID3D11DeviceContext) -> Result<Self, AppError> {
        let (vs_bytes, ps_bytes) = cas_shader_bytecode()?;
        let (mut vs, mut ps, mut cb) = (None, None, None);
        let init_params = [0.0f32; 4];
        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let init_data = D3D11_SUBRESOURCE_DATA {
            pSysMem: init_params.as_ptr().cast(),
            SysMemPitch: 0,
            SysMemSlicePitch: 0,
        };
        // SAFETY: `vs_bytes` / `ps_bytes` 均为 `D3DCompile` 产出的有效 DXBC，16 字节常量缓冲满足 16B 对齐。
        unsafe {
            device
                .CreateVertexShader(vs_bytes, None, Some(&mut vs))
                .map_err(|e| AppError::Media(format!("CreateVertexShader(CAS) 失败：{e}")))?;
            device
                .CreatePixelShader(ps_bytes, None, Some(&mut ps))
                .map_err(|e| AppError::Media(format!("CreatePixelShader(CAS) 失败：{e}")))?;
            device
                .CreateBuffer(&cb_desc, Some(&init_data), Some(&mut cb))
                .map_err(|e| AppError::Media(format!("CreateBuffer(CAS) 失败：{e}")))?;
        }
        Ok(Self {
            device,
            context,
            vs: vs.ok_or_else(|| AppError::Media("CAS VS 返回空句柄".to_owned()))?,
            ps: ps.ok_or_else(|| AppError::Media("CAS PS 返回空句柄".to_owned()))?,
            cbuffer: cb.ok_or_else(|| AppError::Media("CAS CBuffer 返回空句柄".to_owned()))?,
            surfaces: None,
        })
    }

    /// 对内存 BGRA8 帧执行 GPU CAS 锐化并回读写入 `dst_bgra`（支持任意源步长）。
    pub fn sharpen_bgra_into(
        &mut self,
        src_bgra: &[u8],
        width: u32,
        height: u32,
        src_stride: u32,
        mode: SharpnessMode,
        dst_bgra: &mut Vec<u8>,
    ) -> Result<(), AppError> {
        let row_bytes = (width as usize) * 4;
        let stride = src_stride as usize;
        if width == 0 || height == 0 || stride < row_bytes {
            return Err(AppError::Media("GPU CAS 输入尺寸或步长非法".to_owned()));
        }
        let need = (height as usize - 1) * stride + row_bytes;
        if src_bgra.len() < need {
            return Err(AppError::Media("GPU CAS 输入缓冲不足".to_owned()));
        }
        self.ensure_surfaces(width, height)?;
        let s = self.surfaces.as_ref().expect("cas surfaces ensured");

        let strength = mode.cas_strength();
        let peak = if strength > 0.0 {
            -1.0f32 / (8.0 - 3.0 * strength.clamp(0.0, 1.0))
        } else {
            0.0f32
        };
        let params = [peak, 1.0 / (width as f32), 1.0 / (height as f32), 0.0f32];
        let viewport = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: width as f32,
            Height: height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let total = row_bytes * (height as usize);
        dst_bgra.resize(total, 0);

        // SAFETY: 上传 BGRA8 至内部纹理、绑定全屏 CAS 着色器绘制 3 顶点、对称解绑并回读 Staging 表面。
        unsafe {
            let src_res: ID3D11Resource = s
                .src_tex
                .cast()
                .map_err(|e| AppError::Media(format!("CAS src 转 Resource 失败：{e}")))?;
            let dst_res: ID3D11Resource = s
                .dst_tex
                .cast()
                .map_err(|e| AppError::Media(format!("CAS dst 转 Resource 失败：{e}")))?;
            let stg_res: ID3D11Resource = s
                .staging_tex
                .cast()
                .map_err(|e| AppError::Media(format!("CAS staging 转 Resource 失败：{e}")))?;
            let cb_res: ID3D11Resource = self
                .cbuffer
                .cast()
                .map_err(|e| AppError::Media(format!("CAS cbuffer 转 Resource 失败：{e}")))?;

            self.context.UpdateSubresource(
                &src_res,
                0,
                None,
                src_bgra.as_ptr().cast(),
                src_stride,
                0,
            );
            self.context
                .UpdateSubresource(&cb_res, 0, None, params.as_ptr().cast(), 0, 0);

            let rtvs = [Some(s.dst_rtv.clone())];
            let srvs = [Some(s.src_srv.clone())];
            let cbs = [Some(self.cbuffer.clone())];
            let null_rtvs: [Option<ID3D11RenderTargetView>; 1] = [None];
            let null_srvs: [Option<ID3D11ShaderResourceView>; 1] = [None];
            let null_cbs: [Option<ID3D11Buffer>; 1] = [None];

            self.context.IASetInputLayout(None);
            self.context
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.context.VSSetShader(&self.vs, None);
            self.context.PSSetShader(&self.ps, None);
            self.context.PSSetConstantBuffers(0, Some(&cbs));
            self.context.PSSetShaderResources(0, Some(&srvs));
            self.context.RSSetViewports(Some(&[viewport]));
            self.context.RSSetState(None);
            self.context.OMSetBlendState(None, None, 0xFFFF_FFFF);
            self.context.OMSetDepthStencilState(None, 0);
            self.context.OMSetRenderTargets(Some(&rtvs), None);
            self.context.Draw(3, 0);
            self.context.PSSetShaderResources(0, Some(&null_srvs));
            self.context.PSSetConstantBuffers(0, Some(&null_cbs));
            self.context.OMSetRenderTargets(Some(&null_rtvs), None);

            self.context.CopyResource(&stg_res, &dst_res);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&stg_res, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| AppError::Media(format!("Map(CAS Staging) 失败：{e}")))?;
            let base = mapped.pData.cast::<u8>();
            let pitch = mapped.RowPitch as usize;
            let res = if base.is_null() || pitch < row_bytes {
                Err(AppError::Media(format!(
                    "CAS Staging 映射 pitch={pitch} < {row_bytes}"
                )))
            } else {
                for y in 0..height as usize {
                    let srow = std::slice::from_raw_parts(base.add(y * pitch), row_bytes);
                    dst_bgra[y * row_bytes..(y + 1) * row_bytes].copy_from_slice(srow);
                }
                Ok(())
            };
            self.context.Unmap(&stg_res, 0);
            res
        }
    }

    fn ensure_surfaces(&mut self, width: u32, height: u32) -> Result<(), AppError> {
        if self
            .surfaces
            .as_ref()
            .is_some_and(|s| s.width == width && s.height == height)
        {
            return Ok(());
        }
        let sample = DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        };
        let make_tex = |usage, bind, cpu| -> Result<ID3D11Texture2D, AppError> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: sample,
                Usage: usage,
                BindFlags: bind,
                CPUAccessFlags: cpu,
                MiscFlags: 0,
            };
            let mut tex = None;
            unsafe {
                self.device
                    .CreateTexture2D(&desc, None, Some(&mut tex))
                    .map_err(|e| AppError::Media(format!("CreateTexture2D(CAS) 失败：{e}")))?;
            }
            tex.ok_or_else(|| AppError::Media("CreateTexture2D(CAS) 返回空".to_owned()))
        };
        let src_tex = make_tex(D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE.0 as u32, 0)?;
        let dst_tex = make_tex(
            D3D11_USAGE_DEFAULT,
            (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            0,
        )?;
        let staging_tex = make_tex(D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32)?;

        let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                },
            },
        };
        let (mut src_srv, mut dst_rtv) = (None, None);
        unsafe {
            let sr: ID3D11Resource = src_tex
                .cast()
                .map_err(|e| AppError::Media(format!("CAS src 转 Resource 失败：{e}")))?;
            self.device
                .CreateShaderResourceView(&sr, Some(&srv_desc), Some(&mut src_srv))
                .map_err(|e| AppError::Media(format!("CreateSRV(CAS) 失败：{e}")))?;
            let dr: ID3D11Resource = dst_tex
                .cast()
                .map_err(|e| AppError::Media(format!("CAS dst 转 Resource 失败：{e}")))?;
            self.device
                .CreateRenderTargetView(&dr, None, Some(&mut dst_rtv))
                .map_err(|e| AppError::Media(format!("CreateRTV(CAS) 失败：{e}")))?;
        }
        self.surfaces = Some(CasSurfaces {
            width,
            height,
            src_tex,
            src_srv: src_srv.ok_or_else(|| AppError::Media("CAS SRV 为空".to_owned()))?,
            dst_tex,
            dst_rtv: dst_rtv.ok_or_else(|| AppError::Media("CAS RTV 为空".to_owned()))?,
            staging_tex,
        });
        Ok(())
    }
}
