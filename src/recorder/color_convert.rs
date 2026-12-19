use std::ffi::c_void;

use windows::core::{Interface, PCSTR};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11ComputeShader, ID3D11Device, ID3D11DeviceContext, ID3D11SamplerState,
    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11UnorderedAccessView, ID3D11VideoContext,
    ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView, D3D11_BIND_CONSTANT_BUFFER,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_UNORDERED_ACCESS,
    D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_SAMPLER_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_TEXTURE2D_DESC,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_UAV_DIMENSION_TEXTURE2D, D3D11_UNORDERED_ACCESS_VIEW_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11_VIDEO_COLOR, D3D11_VIDEO_COLOR_0,
    D3D11_VIDEO_COLOR_RGBA, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_NV12, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};

#[repr(C)]
struct ConvertParams {
    src_size: [u32; 2],
    dst_size: [u32; 2],
    src_rect: [i32; 4],
    dst_rect: [i32; 4],
    mask_info: [u32; 4],
    masks: [[f32; 4]; 8],
}

/// ウィンドウリサイズ時でもアスペクト比を維持してレターボックス配置を計算する
pub fn calc_letterbox_rect(src_w: u32, src_h: u32, out_w: u32, out_h: u32) -> (i32, i32, i32, i32) {
    let sw = src_w.max(1) as f64;
    let sh = src_h.max(1) as f64;
    let ow = out_w.max(2) as f64;
    let oh = out_h.max(2) as f64;
    let scale = (ow / sw).min(oh / sh);
    let dw = ((sw * scale).round() as i32).max(2).min(out_w as i32);
    let dh = ((sh * scale).round() as i32).max(2).min(out_h as i32);
    let dx = ((out_w as i32) - dw).max(0) / 2;
    let dy = ((out_h as i32) - dh).max(0) / 2;
    (dx, dy, dw, dh)
}

struct VideoProcPath {
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
    vp_enum: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    vpovs: Vec<ID3D11VideoProcessorOutputView>,
    last_in_tex_ptr: usize,
    last_in_view: Option<ID3D11VideoProcessorInputView>,
}

struct HlslCsPath {
    cs_y: ID3D11ComputeShader,
    cs_uv: ID3D11ComputeShader,
    cb: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    nv12_direct_uavs: Option<Vec<(ID3D11UnorderedAccessView, ID3D11UnorderedAccessView)>>,
    y_tex: ID3D11Texture2D,
    y_uav: ID3D11UnorderedAccessView,
    uv_tex: ID3D11Texture2D,
    uv_uav: ID3D11UnorderedAccessView,
    y_staging: Option<ID3D11Texture2D>,
    uv_staging: Option<ID3D11Texture2D>,
    last_cs_used: bool,
    last_src_ptr: usize,
    last_src_srv: Option<ID3D11ShaderResourceView>,
}

/// 4枚リングの NV12 サーフェスプールを保持し、D3D11 VideoProcessor または HLSL Compute Shader で
/// BGRA -> NV12 + レターボックス変換を行う（VRAM 使用は 1080p で約 12MB 以内）。
pub struct BgraToNv12Converter {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    out_w: u32,
    out_h: u32,
    pool: Vec<ID3D11Texture2D>,
    pool_idx: usize,
    staging: Option<ID3D11Texture2D>,
    vp_path: Option<VideoProcPath>,
    cs_path: Option<HlslCsPath>,
    /// 目隠しを引くための、録る相手の sid（窓まるごと・PC 版は None）
    pub mask_sid: Option<usize>,
}

impl BgraToNv12Converter {
    pub unsafe fn new(
        device: ID3D11Device,
        ctx: ID3D11DeviceContext,
        out_w: u32,
        out_h: u32,
        fps: u32,
    ) -> Result<Self, String> {
        let out_w = (out_w.max(64)) & !1;
        let out_h = (out_h.max(64)) & !1;
        let pool_len = 4usize;
        let mut pool = Vec::with_capacity(pool_len);
        for _ in 0..pool_len {
            let desc_uav = D3D11_TEXTURE2D_DESC {
                Width: out_w,
                Height: out_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_UNORDERED_ACCESS).0 as u32,
                ..Default::default()
            };
            let mut tex = None;
            if device.CreateTexture2D(&desc_uav, None, Some(&mut tex)).is_err() {
                let desc_rt = D3D11_TEXTURE2D_DESC {
                    BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                    ..desc_uav
                };
                if device.CreateTexture2D(&desc_rt, None, Some(&mut tex)).is_err() {
                    let desc_min = D3D11_TEXTURE2D_DESC {
                        BindFlags: 0,
                        ..desc_uav
                    };
                    device
                        .CreateTexture2D(&desc_min, None, Some(&mut tex))
                        .map_err(|e| format!("NV12 CreateTexture2D: {e}"))?;
                }
            }
            pool.push(tex.ok_or_else(|| "NV12 CreateTexture2D returned null".to_string())?);
        }

        let vp_path = Self::init_video_proc(&device, &ctx, out_w, out_h, fps, &pool).ok();
        let cs_path = if vp_path.is_none() {
            Some(Self::init_hlsl_cs(&device, out_w, out_h, &pool)?)
        } else {
            Self::init_hlsl_cs(&device, out_w, out_h, &pool).ok()
        };
        if vp_path.is_none() && cs_path.is_none() {
            return Err("BGRA->NV12 変換パイプラインを初期化できませんでした".to_string());
        }

        Ok(BgraToNv12Converter {
            mask_sid: None,
            device,
            ctx,
            out_w,
            out_h,
            pool,
            pool_idx: 0,
            staging: None,
            vp_path,
            cs_path,
        })
    }

    unsafe fn init_video_proc(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        out_w: u32,
        out_h: u32,
        fps: u32,
        pool: &[ID3D11Texture2D],
    ) -> Result<VideoProcPath, String> {
        let vdev: ID3D11VideoDevice = device.cast().map_err(|e| format!("ID3D11VideoDevice: {e}"))?;
        let vctx: ID3D11VideoContext = ctx.cast().map_err(|e| format!("ID3D11VideoContext: {e}"))?;
        let cdesc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL { Numerator: fps, Denominator: 1 },
            InputWidth: out_w,
            InputHeight: out_h,
            OutputFrameRate: DXGI_RATIONAL { Numerator: fps, Denominator: 1 },
            OutputWidth: out_w,
            OutputHeight: out_h,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let vp_enum = vdev
            .CreateVideoProcessorEnumerator(&cdesc)
            .map_err(|e| format!("CreateVideoProcessorEnumerator: {e}"))?;
        let vp = vdev
            .CreateVideoProcessor(&vp_enum, 0)
            .map_err(|e| format!("CreateVideoProcessor: {e}"))?;
        let bg = D3D11_VIDEO_COLOR {
            Anonymous: D3D11_VIDEO_COLOR_0 {
                RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.0, G: 0.0, B: 0.0, A: 1.0 },
            },
        };
        vctx.VideoProcessorSetOutputBackgroundColor(&vp, false, &bg);
        let mut vpovs = Vec::with_capacity(pool.len());
        for tex in pool {
            let mut odesc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC::default();
            odesc.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
            odesc.Anonymous.Texture2D.MipSlice = 0;
            let mut out_view = None;
            vdev.CreateVideoProcessorOutputView(tex, &vp_enum, &odesc, Some(&mut out_view))
                .map_err(|e| format!("CreateVideoProcessorOutputView: {e}"))?;
            vpovs.push(out_view.ok_or_else(|| "CreateVideoProcessorOutputView returned null".to_string())?);
        }
        Ok(VideoProcPath {
            vdev,
            vctx,
            vp_enum,
            vp,
            vpovs,
            last_in_tex_ptr: 0,
            last_in_view: None,
        })
    }

    unsafe fn init_hlsl_cs(
        device: &ID3D11Device,
        out_w: u32,
        out_h: u32,
        pool: &[ID3D11Texture2D],
    ) -> Result<HlslCsPath, String> {
        let src = crate::codec::asset_str(crate::codec::ASSET_BGRA_TO_NV12_HLSL);
        let bc_y = compile_cs(&src, b"CS_Y\0")?;
        let bc_uv = compile_cs(&src, b"CS_UV\0")?;
        let mut cs_y = None;
        device
            .CreateComputeShader(&bc_y, None, Some(&mut cs_y))
            .map_err(|e| format!("CreateComputeShader Y: {e}"))?;
        let mut cs_uv = None;
        device
            .CreateComputeShader(&bc_uv, None, Some(&mut cs_uv))
            .map_err(|e| format!("CreateComputeShader UV: {e}"))?;

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<ConvertParams>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        let mut cb = None;
        device
            .CreateBuffer(&cb_desc, None, Some(&mut cb))
            .map_err(|e| format!("CreateBuffer cb: {e}"))?;

        let sdesc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let mut sampler = None;
        device
            .CreateSamplerState(&sdesc, Some(&mut sampler))
            .map_err(|e| format!("CreateSamplerState: {e}"))?;

        let y_desc = D3D11_TEXTURE2D_DESC {
            Width: out_w,
            Height: out_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
            ..Default::default()
        };
        let mut y_tex = None;
        device
            .CreateTexture2D(&y_desc, None, Some(&mut y_tex))
            .map_err(|e| format!("CreateTexture2D Y: {e}"))?;
        let y_tex = y_tex.ok_or_else(|| "CreateTexture2D Y returned null".to_string())?;
        let mut y_uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R8_UNORM,
            ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        y_uav_desc.Anonymous.Texture2D.MipSlice = 0;
        let mut y_uav = None;
        device
            .CreateUnorderedAccessView(&y_tex, Some(&y_uav_desc), Some(&mut y_uav))
            .map_err(|e| format!("CreateUAV Y: {e}"))?;

        let uv_desc = D3D11_TEXTURE2D_DESC {
            Width: out_w / 2,
            Height: out_h / 2,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
            ..Default::default()
        };
        let mut uv_tex = None;
        device
            .CreateTexture2D(&uv_desc, None, Some(&mut uv_tex))
            .map_err(|e| format!("CreateTexture2D UV: {e}"))?;
        let uv_tex = uv_tex.ok_or_else(|| "CreateTexture2D UV returned null".to_string())?;
        let mut uv_uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R8G8_UNORM,
            ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        uv_uav_desc.Anonymous.Texture2D.MipSlice = 0;
        let mut uv_uav = None;
        device
            .CreateUnorderedAccessView(&uv_tex, Some(&uv_uav_desc), Some(&mut uv_uav))
            .map_err(|e| format!("CreateUAV UV: {e}"))?;

        let mut nv12_direct = Vec::with_capacity(pool.len());
        let mut direct_ok = true;
        for tex in pool {
            let mut y_d = D3D11_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R8_UNORM,
                ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            y_d.Anonymous.Texture2D.MipSlice = 0;
            let mut uv_d = D3D11_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R8G8_UNORM,
                ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            uv_d.Anonymous.Texture2D.MipSlice = 0;
            let mut yu = None;
            let mut uvu = None;
            if device.CreateUnorderedAccessView(tex, Some(&y_d), Some(&mut yu)).is_ok()
                && device.CreateUnorderedAccessView(tex, Some(&uv_d), Some(&mut uvu)).is_ok()
            {
                if let (Some(yu), Some(uvu)) = (yu, uvu) {
                    nv12_direct.push((yu, uvu));
                } else {
                    direct_ok = false;
                    break;
                }
            } else {
                direct_ok = false;
                break;
            }
        }

        Ok(HlslCsPath {
            cs_y: cs_y.ok_or_else(|| "CreateComputeShader Y null".to_string())?,
            cs_uv: cs_uv.ok_or_else(|| "CreateComputeShader UV null".to_string())?,
            cb: cb.ok_or_else(|| "CreateBuffer cb null".to_string())?,
            sampler: sampler.ok_or_else(|| "CreateSamplerState null".to_string())?,
            nv12_direct_uavs: if direct_ok { Some(nv12_direct) } else { None },
            y_tex,
            y_uav: y_uav.ok_or_else(|| "CreateUAV Y null".to_string())?,
            uv_tex,
            uv_uav: uv_uav.ok_or_else(|| "CreateUAV UV null".to_string())?,
            y_staging: None,
            uv_staging: None,
            last_cs_used: false,
            last_src_ptr: 0,
            last_src_srv: None,
        })
    }

    pub unsafe fn convert(&mut self, src_tex: &ID3D11Texture2D) -> Result<ID3D11Texture2D, String> {
        if self.pool.is_empty() {
            return Err("NV12 プール未初期化".into());
        }
        let mut sdesc = D3D11_TEXTURE2D_DESC::default();
        src_tex.GetDesc(&mut sdesc);
        let sw = sdesc.Width.max(1);
        let sh = sdesc.Height.max(1);
        let (dx, dy, dw, dh) = calc_letterbox_rect(sw, sh, self.out_w, self.out_h);
        let idx = self.pool_idx;
        self.pool_idx = (self.pool_idx + 1) % self.pool.len();
        let out_tex = self.pool[idx].clone();
        if let Some(cs) = &mut self.cs_path {
            cs.last_cs_used = false;
        }

        if let Some(vp_p) = &mut self.vp_path {
            let ptr = src_tex.as_raw() as usize;
            if vp_p.last_in_tex_ptr != ptr || vp_p.last_in_view.is_none() {
                let mut idesc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC::default();
                idesc.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
                let mut in_view = None;
                if vp_p
                    .vdev
                    .CreateVideoProcessorInputView(src_tex, &vp_p.vp_enum, &idesc, Some(&mut in_view))
                    .is_ok()
                {
                    vp_p.last_in_tex_ptr = ptr;
                    vp_p.last_in_view = in_view;
                } else {
                    vp_p.last_in_view = None;
                }
            }
            if let Some(in_view) = &vp_p.last_in_view {
                let src_rc = RECT { left: 0, top: 0, right: sw as i32, bottom: sh as i32 };
                let dst_rc = RECT { left: dx, top: dy, right: dx + dw, bottom: dy + dh };
                let tgt_rc = RECT { left: 0, top: 0, right: self.out_w as i32, bottom: self.out_h as i32 };
                vp_p.vctx.VideoProcessorSetStreamSourceRect(&vp_p.vp, 0, true, Some(&src_rc));
                vp_p.vctx.VideoProcessorSetStreamDestRect(&vp_p.vp, 0, true, Some(&dst_rc));
                vp_p.vctx.VideoProcessorSetOutputTargetRect(&vp_p.vp, true, Some(&tgt_rc));
                let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                    Enable: true.into(),
                    pInputSurface: std::mem::ManuallyDrop::new(Some(in_view.clone())),
                    ..Default::default()
                }];
                let blt_res = vp_p
                    .vctx
                    .VideoProcessorBlt(&vp_p.vp, &vp_p.vpovs[idx], 0, &streams);
                std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface);
                if blt_res.is_ok() {
                    if let Some(cs) = self.cs_path.as_mut() {
                        cs.last_cs_used = false;
                    }
                    return Ok(out_tex);
                }
            }
        }

        // フォールバック: HLSL Compute Shader による BT.709 BGRA -> NV12
        self.convert_via_cs(src_tex, sw, sh, (dx, dy, dw, dh), idx)?;
        Ok(out_tex)
    }

    pub unsafe fn convert_via_cs_only(&mut self, src_tex: &ID3D11Texture2D) -> Result<ID3D11Texture2D, String> {
        if self.pool.is_empty() {
            return Err("NV12 プール未初期化".into());
        }
        let mut sdesc = D3D11_TEXTURE2D_DESC::default();
        src_tex.GetDesc(&mut sdesc);
        let sw = sdesc.Width.max(1);
        let sh = sdesc.Height.max(1);
        let letter = calc_letterbox_rect(sw, sh, self.out_w, self.out_h);
        let idx = self.pool_idx;
        self.pool_idx = (self.pool_idx + 1) % self.pool.len();
        let out_tex = self.pool[idx].clone();
        self.convert_via_cs(src_tex, sw, sh, letter, idx)?;
        Ok(out_tex)
    }

    pub fn last_frame_is_indirect_cs(&self) -> bool {
        self.cs_path.as_ref().is_some_and(|cs| cs.last_cs_used)
    }

    unsafe fn convert_via_cs(
        &mut self,
        src_tex: &ID3D11Texture2D,
        sw: u32,
        sh: u32,
        dst_rect: (i32, i32, i32, i32),
        pool_idx: usize,
    ) -> Result<(), String> {
        let cs = self.cs_path.as_mut().ok_or("CS パス未初期化")?;
        let ptr = src_tex.as_raw() as usize;
        if cs.last_src_ptr != ptr || cs.last_src_srv.is_none() {
            let mut srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            srv_desc.Anonymous.Texture2D.MipLevels = 1;
            let mut srv = None;
            self.device
                .CreateShaderResourceView(src_tex, Some(&srv_desc), Some(&mut srv))
                .map_err(|e| format!("CS SRV: {e}"))?;
            cs.last_src_ptr = ptr;
            cs.last_src_srv = srv;
        }
        let rects = crate::features::privacy::recording_masks(self.mask_sid);
        let mut masks = [[0f32; 4]; 8];
        for (i, r) in rects.iter().take(8).enumerate() {
            masks[i] = *r;
        }
        let params = ConvertParams {
            src_size: [sw, sh],
            dst_size: [self.out_w, self.out_h],
            src_rect: [0, 0, sw as i32, sh as i32],
            dst_rect: [dst_rect.0, dst_rect.1, dst_rect.2, dst_rect.3],
            mask_info: [rects.len().min(8) as u32, (self.out_w.min(self.out_h) / 40).max(8), 0, 0],
            masks,
        };
        self.ctx
            .UpdateSubresource(&cs.cb, 0, None, &params as *const _ as *const c_void, 0, 0);

        let (uav_y, uav_uv) = if let Some(pair) = cs.nv12_direct_uavs.as_ref().and_then(|v| v.get(pool_idx)) {
            cs.last_cs_used = false;
            (pair.0.clone(), pair.1.clone())
        } else {
            cs.last_cs_used = true;
            (cs.y_uav.clone(), cs.uv_uav.clone())
        };

        self.ctx.CSSetConstantBuffers(0, Some(&[Some(cs.cb.clone())]));
        self.ctx.CSSetSamplers(0, Some(&[Some(cs.sampler.clone())]));
        self.ctx.CSSetShaderResources(0, Some(std::slice::from_ref(&cs.last_src_srv)));
        self.ctx
            .CSSetUnorderedAccessViews(0, 2, Some([Some(uav_y), Some(uav_uv)].as_ptr()), None);

        self.ctx.CSSetShader(&cs.cs_y, None);
        self.ctx.Dispatch(self.out_w.div_ceil(8), self.out_h.div_ceil(8), 1);
        self.ctx.CSSetShader(&cs.cs_uv, None);
        self.ctx
            .Dispatch((self.out_w / 2).div_ceil(8), (self.out_h / 2).div_ceil(8), 1);

        let null_uavs: [Option<ID3D11UnorderedAccessView>; 2] = [None, None];
        self.ctx.CSSetUnorderedAccessViews(0, 2, Some(null_uavs.as_ptr()), None);
        self.ctx.CSSetShaderResources(0, Some(&[None]));
        Ok(())
    }

    /// 外部 ffmpeg パイプや CPU MFT 入力用に NV12 テクスチャを連続バイト列 (Y + UV) へ読み戻す
    pub unsafe fn readback_nv12_bytes(&mut self, nv12_tex: &ID3D11Texture2D, dst: &mut Vec<u8>) -> Result<(), String> {
        let w = self.out_w as usize;
        let h = self.out_h as usize;
        let uv_h = h / 2;
        if let Some(cs) = self.cs_path.as_mut() {
            if cs.last_cs_used {
                if cs.y_staging.is_none() {
                    let y_desc = D3D11_TEXTURE2D_DESC {
                        Width: self.out_w,
                        Height: self.out_h,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_R8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_STAGING,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        ..Default::default()
                    };
                    let uv_desc = D3D11_TEXTURE2D_DESC {
                        Width: self.out_w / 2,
                        Height: self.out_h / 2,
                        Format: DXGI_FORMAT_R8G8_UNORM,
                        ..y_desc
                    };
                    let mut ys = None;
                    let mut uvs = None;
                    self.device.CreateTexture2D(&y_desc, None, Some(&mut ys)).map_err(|e| format!("Y staging: {e}"))?;
                    self.device.CreateTexture2D(&uv_desc, None, Some(&mut uvs)).map_err(|e| format!("UV staging: {e}"))?;
                    cs.y_staging = ys;
                    cs.uv_staging = uvs;
                }
                let (Some(ys), Some(uvs)) = (cs.y_staging.as_ref(), cs.uv_staging.as_ref()) else {
                    return Err("staging tex null".into());
                };
                self.ctx.CopyResource(ys, &cs.y_tex);
                self.ctx.CopyResource(uvs, &cs.uv_tex);
                dst.clear();
                dst.reserve(w * h + w * uv_h);

                let mut ym = D3D11_MAPPED_SUBRESOURCE::default();
                self.ctx.Map(ys, 0, D3D11_MAP_READ, 0, Some(&mut ym)).map_err(|e| format!("Y Map: {e}"))?;
                let y_raw = std::slice::from_raw_parts(ym.pData as *const u8, (ym.RowPitch as usize) * h);
                for row in 0..h {
                    let off = row * (ym.RowPitch as usize);
                    dst.extend_from_slice(&y_raw[off..off + w]);
                }
                self.ctx.Unmap(ys, 0);

                let mut uvm = D3D11_MAPPED_SUBRESOURCE::default();
                self.ctx.Map(uvs, 0, D3D11_MAP_READ, 0, Some(&mut uvm)).map_err(|e| format!("UV Map: {e}"))?;
                let uv_raw = std::slice::from_raw_parts(uvm.pData as *const u8, (uvm.RowPitch as usize) * uv_h);
                for row in 0..uv_h {
                    let off = row * (uvm.RowPitch as usize);
                    dst.extend_from_slice(&uv_raw[off..off + w]);
                }
                self.ctx.Unmap(uvs, 0);
                return Ok(());
            }
        }
        if self.staging.is_none() {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: self.out_w,
                Height: self.out_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            };
            let mut st = None;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut st))
                .map_err(|e| format!("NV12 staging: {e}"))?;
            self.staging = st;
        }
        let Some(st) = self.staging.as_ref() else {
            return Err("NV12 staging null".into());
        };
        self.ctx.CopyResource(st, nv12_tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        self.ctx
            .Map(st, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| format!("NV12 Map: {e}"))?;

        let w = self.out_w as usize;
        let h = self.out_h as usize;
        let uv_h = h / 2;
        let need = w * h + w * uv_h;
        dst.clear();
        dst.reserve(need);

        let pitch = mapped.RowPitch as usize;
        let total_rows = h + uv_h;
        let raw = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * total_rows);
        for row in 0..total_rows {
            let off = row * pitch;
            dst.extend_from_slice(&raw[off..off + w]);
        }
        self.ctx.Unmap(st, 0);
        Ok(())
    }
}

unsafe fn compile_cs(src: &str, entry: &[u8]) -> Result<Vec<u8>, String> {
    let mut blob = None;
    let mut err = None;
    let res = D3DCompile(
        src.as_ptr() as *const c_void,
        src.len(),
        None,
        None,
        None,
        PCSTR(entry.as_ptr()),
        PCSTR(c"cs_5_0".as_ptr().cast()),
        0,
        0,
        &mut blob,
        Some(&mut err),
    );
    if let Err(e) = res {
        let msg = err
            .map(|eb| {
                let s = std::slice::from_raw_parts(eb.GetBufferPointer() as *const u8, eb.GetBufferSize());
                String::from_utf8_lossy(s).into_owned()
            })
            .unwrap_or_default();
        return Err(format!("D3DCompile CS: {e} {msg}"));
    }
    let b = blob.ok_or_else(|| "D3DCompile CS blob null".to_string())?;
    let sl = std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize());
    Ok(sl.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::{D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

    #[test]
    fn bgra_to_nv12_hlsl_compiles_and_converts_on_d3d11() {
        unsafe {
            let mut dev = None;
            let mut ctx = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
            .expect("D3D11CreateDevice");
            let dev = dev.unwrap();
            let ctx = ctx.unwrap();

            let w = 320u32;
            let h = 240u32;
            let mut conv = BgraToNv12Converter::new(dev.clone(), ctx.clone(), w, h, 60).expect("converter");

            // 緑〜青系のテストBGRA画像を作成
            let mut bgra = vec![0u8; (w * h * 4) as usize];
            for px in bgra.as_chunks_mut::<4>().0 {
                px[0] = 200; // B
                px[1] = 150; // G
                px[2] = 60;  // R
                px[3] = 255; // A
            }
            let src_desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: bgra.as_ptr() as *const c_void,
                SysMemPitch: w * 4,
                SysMemSlicePitch: 0,
            };
            let mut src_tex = None;
            dev.CreateTexture2D(&src_desc, Some(&init), Some(&mut src_tex)).expect("src tex");
            let src_tex = src_tex.unwrap();

            let nv12 = conv.convert_via_cs_only(&src_tex).expect("convert_via_cs_only");
            let mut bytes = Vec::new();
            conv.readback_nv12_bytes(&nv12, &mut bytes).expect("readback");
            assert_eq!(bytes.len(), (w * h * 3 / 2) as usize);
            // BT.709 Y は黒(16)より大きく白(235)以下、Cb は 128 超 (青が強い)
            let y0 = bytes[0];
            let u0 = bytes[(w * h) as usize];
            let v0 = bytes[(w * h) as usize + 1];
            assert!(y0 > 80 && y0 < 180, "unexpected Y={y0}");
            assert!(u0 > 135, "unexpected Cb={u0}");
            assert!(v0 < 120, "unexpected Cr={v0}");
        }
    }
}
