//! v1.5.0（C-05）戦果まとめカード：ゲーム名・日付・周回とドロップの集計・いちばん新しいスクショを 1 枚の画像にする。
//! Direct2D で WIC のビットマップに描き、RGB で返す（PNG にするのは呼び出し側）

use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{
    ID2D1RenderTarget, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapCacheOnLoad};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

use super::theme;

fn col(c: theme::Rgba) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c.0, g: c.1, b: c.2, a: c.3 }
}

/// カードを描いて (幅, 高さ, RGB) を返す
pub fn render(title: &str, sub: &str, lines: &[String], shot: Option<(u32, u32, Vec<u8>)>) -> Option<(u32, u32, Vec<u8>)> {
    let g = super::gfx()?;
    const W: u32 = 1200;
    let pad = 28.0f32;
    let img = shot.filter(|s| s.0 > 0 && s.1 > 0 && s.2.len() >= (s.0 * s.1 * 3) as usize);
    let img_h = img.as_ref().map(|s| (((W as f32 - pad * 2.0) * s.1 as f32 / s.0 as f32).min(700.0)) as u32).unwrap_or(0);
    let text_h = 120.0 + lines.len() as f32 * 38.0;
    let h = (text_h + img_h as f32 + pad * 2.0 + 30.0) as u32;
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let bmp = wic.CreateBitmap(W, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad).ok()?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let rt: ID2D1RenderTarget = g.d2d.CreateWicBitmapRenderTarget(&bmp, &props).ok()?;
        let brush = |c: theme::Rgba| rt.CreateSolidColorBrush(&col(c), None).ok();
        rt.BeginDraw();
        rt.Clear(Some(&col(theme::hex(0x0E1420))));
        // 見出しの帯
        if let Some(b) = brush(theme::hex(0x1B2A4A)) {
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: pad, top: pad, right: W as f32 - pad, bottom: pad + 96.0 }, radiusX: 14.0, radiusY: 14.0 }, &b);
        }
        let text = |s: &str, size: f32, bold: bool, c: theme::Rgba, r: D2D_RECT_F| {
            if let (Some(f), Some(b)) = (g.format(size, bold, 0), brush(c)) {
                let w: Vec<u16> = crate::i18n::tr(s).encode_utf16().collect();
                rt.DrawText(&w, &f, &r, &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        };
        text(title, 34.0, true, theme::hex(0xFFD166), D2D_RECT_F { left: pad + 22.0, top: pad + 10.0, right: W as f32 - pad, bottom: pad + 56.0 });
        text(sub, 18.0, false, theme::hex(0xB8C7E6), D2D_RECT_F { left: pad + 24.0, top: pad + 58.0, right: W as f32 - pad, bottom: pad + 90.0 });
        let mut y = pad + 120.0;
        for l in lines {
            text(l, 24.0, false, theme::TEXT, D2D_RECT_F { left: pad + 8.0, top: y, right: W as f32 - pad, bottom: y + 36.0 });
            y += 38.0;
        }
        if let Some((sw, sh, rgb)) = img.as_ref() {
            let mut bgra = Vec::with_capacity((*sw * *sh * 4) as usize);
            for px in rgb.as_chunks::<3>().0.iter().take((*sw * *sh) as usize) {
                bgra.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
            let bp = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            if let Ok(b) = rt.CreateBitmap(D2D_SIZE_U { width: *sw, height: *sh }, Some(bgra.as_ptr() as *const _), sw * 4, &bp) {
                let iw = W as f32 - pad * 2.0;
                let ih = img_h as f32;
                let scale = (iw / *sw as f32).min(ih / *sh as f32);
                let dw = *sw as f32 * scale;
                let dx = pad + (iw - dw) / 2.0;
                rt.DrawBitmap(&b, Some(&D2D_RECT_F { left: dx, top: y + 10.0, right: dx + dw, bottom: y + 10.0 + *sh as f32 * scale }), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            }
        }
        text("PlayCockpit", 15.0, false, theme::hex(0x6B7A99), D2D_RECT_F { left: W as f32 - 220.0, top: h as f32 - 30.0, right: W as f32 - pad, bottom: h as f32 - 6.0 });
        rt.EndDraw(None, None).ok()?;
        drop(rt);
        let mut buf = vec![0u8; (W * h * 4) as usize];
        bmp.CopyPixels(std::ptr::null(), W * 4, &mut buf).ok()?;
        let _ = bmp.cast::<windows::core::IUnknown>();
        let mut rgb = Vec::with_capacity((W * h * 3) as usize);
        for p in buf.as_chunks::<4>().0 {
            rgb.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        Some((W, h, rgb))
    }
}
