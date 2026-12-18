use windows::core::Interface;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BOX, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsIconic};

pub struct WgcWindowCapture {
    hwnd: HWND,
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    winrt_dev: IDirect3DDevice,
    frame_pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    _item: GraphicsCaptureItem,
    last_frame: Option<ID3D11Texture2D>,
    last_w: u32,
    last_h: u32,
}

impl WgcWindowCapture {
    pub unsafe fn new(hwnd: HWND, device: ID3D11Device, ctx: ID3D11DeviceContext) -> Result<Self, String> {
        let step = |n: &str, e: windows::core::Error| format!("WGC {n}: {e}");
        let dxgi_dev: IDXGIDevice = device.cast().map_err(|e| step("IDXGIDevice", e))?;
        let winrt_dev: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_dev)
            .map_err(|e| step("CreateDirect3D11Device", e))?
            .cast()
            .map_err(|e| step("IDirect3DDevice", e))?;
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| step("IGraphicsCaptureItemInterop", e))?;
        let item: GraphicsCaptureItem = interop
            .CreateForWindow(hwnd)
            .map_err(|e| step("CreateForWindow", e))?;
        let sz = item.Size().map_err(|e| step("item.Size", e))?;
        let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_dev,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            sz,
        )
        .map_err(|e| step("CreateFreeThreaded", e))?;
        let session = frame_pool
            .CreateCaptureSession(&item)
            .map_err(|e| step("CreateCaptureSession", e))?;
        let _ = session.SetIsCursorCaptureEnabled(false);
        let _ = session.SetIsBorderRequired(false);
        session.StartCapture().map_err(|e| step("StartCapture", e))?;

        Ok(WgcWindowCapture {
            hwnd,
            device,
            ctx,
            winrt_dev,
            frame_pool,
            session,
            _item: item,
            last_frame: None,
            last_w: 0,
            last_h: 0,
        })
    }

    /// 最新フレームをクロップして返す（新規フレームがない場合は直前フレームを返す）。
    /// `client_sub_rect` はクライアント領域基準の (x, y, w, h)（None でクライアント全域）。
    pub unsafe fn acquire_cropped(
        &mut self,
        client_sub_rect: Option<(i32, i32, u32, u32)>,
        bottom_inset_px: u32,
    ) -> Result<Option<(ID3D11Texture2D, u32, u32, bool)>, String> {
        if IsIconic(self.hwnd).as_bool() {
            return Ok(self.last_frame.clone().map(|t| (t, self.last_w, self.last_h, true)));
        }

        let mut got_new = false;
        if let Ok(mut frame) = self.frame_pool.TryGetNextFrame() {
            while let Ok(newer) = self.frame_pool.TryGetNextFrame() {
                frame = newer;
            }
            if let (Ok(content_size), Ok(surface)) = (frame.ContentSize(), frame.Surface()) {
                if let Ok(access) = surface.cast::<IDirect3DDxgiInterfaceAccess>() {
                    if let Ok(cap_tex) = access.GetInterface::<ID3D11Texture2D>() {
                        let mut cap_desc = D3D11_TEXTURE2D_DESC::default();
                        cap_tex.GetDesc(&mut cap_desc);

                        if content_size.Width != cap_desc.Width as i32
                            || content_size.Height != cap_desc.Height as i32
                        {
                            if content_size.Width > 0 && content_size.Height > 0 {
                                let _ = self.frame_pool.Recreate(
                                    &self.winrt_dev,
                                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                                    2,
                                    content_size,
                                );
                            }
                        } else if cap_desc.Width > 0 && cap_desc.Height > 0 {
                            let crop = compute_capture_crop(
                                self.hwnd,
                                cap_desc.Width,
                                cap_desc.Height,
                                client_sub_rect,
                                bottom_inset_px,
                            );
                            if let Some((cx, cy, cw, ch)) = crop {
                                if self.last_frame.is_none() || self.last_w != cw || self.last_h != ch {
                                    let desc = D3D11_TEXTURE2D_DESC {
                                        Width: cw,
                                        Height: ch,
                                        MipLevels: 1,
                                        ArraySize: 1,
                                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                                        Usage: D3D11_USAGE_DEFAULT,
                                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                                        ..Default::default()
                                    };
                                    let mut dst = None;
                                    if self.device.CreateTexture2D(&desc, None, Some(&mut dst)).is_ok() {
                                        self.last_frame = dst;
                                        self.last_w = cw;
                                        self.last_h = ch;
                                    }
                                }
                                if let Some(dst) = self.last_frame.as_ref().filter(|_| self.last_w == cw && self.last_h == ch) {
                                    let src_box = D3D11_BOX {
                                        left: cx,
                                        top: cy,
                                        front: 0,
                                        right: cx + cw,
                                        bottom: cy + ch,
                                        back: 1,
                                    };
                                    self.ctx.CopySubresourceRegion(dst, 0, 0, 0, 0, &cap_tex, 0, Some(&src_box));
                                    got_new = true;
                                }
                            }
                        }
                    }
                }
            }
            drop(frame);
        }

        let _ = got_new;
        Ok(self.last_frame.clone().map(|t| (t, self.last_w, self.last_h, false)))
    }

    pub fn close(&mut self) {
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
    }
}

impl Drop for WgcWindowCapture {
    fn drop(&mut self) {
        self.close();
    }
}

unsafe fn compute_capture_crop(
    hwnd: HWND,
    tex_w: u32,
    tex_h: u32,
    client_sub_rect: Option<(i32, i32, u32, u32)>,
    bottom_inset_px: u32,
) -> Option<(u32, u32, u32, u32)> {
    let mut ext = RECT::default();
    let _ = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut ext as *mut _ as *mut core::ffi::c_void,
        std::mem::size_of::<RECT>() as u32,
    );
    let mut pt = POINT { x: 0, y: 0 };
    let _ = ClientToScreen(hwnd, &mut pt);
    let mut cli = RECT::default();
    let _ = GetClientRect(hwnd, &mut cli);

    let cli_w = (cli.right - cli.left).max(0) as u32;
    let cli_h = (cli.bottom - cli.top).max(0) as u32;
    if cli_w == 0 || cli_h == 0 {
        return None;
    }

    let base_x = (pt.x - ext.left).max(0) as u32;
    let base_y = (pt.y - ext.top).max(0) as u32;

    let (sx, sy, sw, sh) = if let Some((rx, ry, rw, rh)) = client_sub_rect {
        (
            base_x.saturating_add(rx.max(0) as u32),
            base_y.saturating_add(ry.max(0) as u32),
            rw,
            rh,
        )
    } else {
        (base_x, base_y, cli_w, cli_h.saturating_sub(bottom_inset_px))
    };

    if sx >= tex_w || sy >= tex_h {
        return None;
    }
    let cw = sw.min(tex_w - sx);
    let ch = sh.min(tex_h - sy);
    if cw < 32 || ch < 32 {
        return None;
    }
    Some((sx, sy, cw, ch))
}
