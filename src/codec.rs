//! Windows 標準 API（cabinet.dll LZMS 展開 + WIC PNG 読み書き）と軽量 Base64。
//! 外部の `png` / `flate2` / `miniz_oxide` / `base64` クレートを排除し、バイナリ容量を大幅に削減する。

use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat24bppBGR,
    GUID_WICPixelFormat24bppRGB, IWICBitmapFrameEncode, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::Storage::Compression::{
    CloseDecompressor, CreateDecompressor, Decompress, COMPRESS_ALGORITHM_LZMS,
    DECOMPRESSOR_HANDLE,
};
use windows::Win32::System::Com::StructuredStorage::{
    CreateStreamOnHGlobal, GetHGlobalFromStream, IPropertyBag2,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, STATFLAG_NONAME,
    STATSTG,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};

/// Windows 標準の cabinet.dll（LZMS）で圧縮済みアセットを展開する
pub fn lzms_decompress(compressed: &[u8]) -> Vec<u8> {
    if compressed.is_empty() {
        return Vec::new();
    }
    unsafe {
        let mut handle = DECOMPRESSOR_HANDLE::default();
        if CreateDecompressor(COMPRESS_ALGORITHM_LZMS, None, &mut handle).is_err() {
            return Vec::new();
        }
        let mut need = 0usize;
        let _ = Decompress(
            handle,
            Some(compressed.as_ptr() as *const core::ffi::c_void),
            compressed.len(),
            None,
            0,
            Some(&mut need),
        );
        let mut out = vec![0u8; need];
        let mut got = 0usize;
        let ok = need > 0
            && Decompress(
                handle,
                Some(compressed.as_ptr() as *const core::ffi::c_void),
                compressed.len(),
                Some(out.as_mut_ptr() as *mut core::ffi::c_void),
                out.len(),
                Some(&mut got),
            )
            .is_ok();
        let _ = CloseDecompressor(handle);
        if ok {
            out.truncate(got);
            out
        } else {
            Vec::new()
        }
    }
}

pub const ASSET_GAME_ONLY_JS: usize = 0;
pub const ASSET_SHADER_HLSL: usize = 1;
pub const ASSET_ANIME4K_CNN_HLSL: usize = 2;
pub const ASSET_BGRA_TO_NV12_HLSL: usize = 3;
pub const ASSET_SHADER_PRELUDE_HLSL: usize = 4;
pub const ASSET_PRESET_CATALOG_TSV: usize = 5;
/// 改善案：F9 の検索の索引（build.rs の f9_index）
pub const ASSET_F9_INDEX: usize = 6;
/// 改善案：更新したあとに出す変更点（src/whats_new.txt）
pub const ASSET_WHATS_NEW: usize = 7;
/// 英語の画面の表（src/i18n_en.txt）
pub const ASSET_I18N_EN: usize = 8;

/// その版の変更点（無ければ空）
pub fn whats_new(ver: &str) -> Vec<String> {
    asset_slice(ASSET_WHATS_NEW)
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .filter(|(v, _)| v.trim() == ver)
        .map(|(_, t)| t.trim().to_string())
        .take(8)
        .collect()
}

const ASSETS_PACK_LZMS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/assets_pack.lzms"));

/// 展開済みアセットパックからゼロコピーで `&'static str` を返す
pub fn asset_slice(idx: usize) -> &'static str {
    static PACK: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let blob = PACK.get_or_init(|| lzms_decompress(ASSETS_PACK_LZMS));
    let mut pos = 0usize;
    let mut cur = 0usize;
    while pos + 4 <= blob.len() {
        let len = u32::from_le_bytes([blob[pos], blob[pos + 1], blob[pos + 2], blob[pos + 3]]) as usize;
        pos += 4;
        let Some(end) = pos.checked_add(len) else {
            break;
        };
        if end > blob.len() {
            break;
        }
        if cur == idx {
            return core::str::from_utf8(&blob[pos..end]).unwrap_or("");
        }
        pos = end;
        cur += 1;
    }
    ""
}

pub fn asset_str(idx: usize) -> String {
    asset_slice(idx).to_owned()
}

pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((s.len() * 3) / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for &b in s.as_bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\r' | b'\n' | b'\t' => continue,
            _ => return None,
        };
        buf = (buf << 6) | (v as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

pub fn base64_encode(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { T[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn wic_factory() -> Option<IWICImagingFactory> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()
    }
}

/// Windows 標準 WIC で PNG バイト列を 24-bit RGB (w, h, data) にデコードする
pub fn decode_png_rgb(png_bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if png_bytes.is_empty() {
        return None;
    }
    let factory = wic_factory()?;
    unsafe {
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(png_bytes).ok()?;
        let dec = factory
            .CreateDecoderFromStream(&stream, core::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let conv = factory.CreateFormatConverter().ok()?;
        conv.Initialize(
            &frame,
            &GUID_WICPixelFormat24bppRGB,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
        let stride = w.checked_mul(3)?;
        let len = (stride as usize).checked_mul(h as usize)?;
        let mut rgb = vec![0u8; len];
        conv.CopyPixels(core::ptr::null(), stride, &mut rgb).ok()?;
        Some((w, h, rgb))
    }
}

/// Windows 標準 WIC で 24-bit RGB を PNG バイト列へエンコードする
pub fn encode_png_rgb(w: u32, h: u32, rgb: &[u8]) -> Option<Vec<u8>> {
    let req = (w as usize).checked_mul(h as usize)?.checked_mul(3)?;
    if w == 0 || h == 0 || rgb.len() < req {
        return None;
    }
    let factory = wic_factory()?;
    unsafe {
        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).ok()?;
        let enc = factory.CreateEncoder(&GUID_ContainerFormatPng, core::ptr::null()).ok()?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache).ok()?;
        let mut frame_opt: Option<IWICBitmapFrameEncode> = None;
        let mut props_opt: Option<IPropertyBag2> = None;
        enc.CreateNewFrame(&mut frame_opt, &mut props_opt).ok()?;
        let frame = frame_opt?;
        frame.Initialize(props_opt.as_ref()).ok()?;
        frame.SetSize(w, h).ok()?;
        let mut fmt = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut fmt).ok()?;
        let stride = w.checked_mul(3)?;
        let pixels = if fmt == GUID_WICPixelFormat24bppBGR {
            let mut bgr = Vec::with_capacity((stride as usize) * (h as usize));
            for px in rgb[..(stride as usize) * (h as usize)].as_chunks::<3>().0 {
                bgr.push(px[2]);
                bgr.push(px[1]);
                bgr.push(px[0]);
            }
            bgr
        } else {
            rgb[..(stride as usize) * (h as usize)].to_vec()
        };
        frame.WritePixels(h, stride, &pixels).ok()?;
        frame.Commit().ok()?;
        enc.Commit().ok()?;

        let mut stat = STATSTG::default();
        stream.Stat(&mut stat, STATFLAG_NONAME).ok()?;
        let len = stat.cbSize as usize;
        let hg = GetHGlobalFromStream(&stream).ok()?;
        let ptr = GlobalLock(hg) as *const u8;
        if ptr.is_null() {
            return None;
        }
        let out = core::slice::from_raw_parts(ptr, len).to_vec();
        let _ = GlobalUnlock(hg);
        Some(out)
    }
}

/// 24-bit RGB フレームをアスペクト比維持のまま max_w 以下へバイリニア縮小する
pub fn downscale_rgb_bilinear(w: u32, h: u32, rgb: &[u8], max_w: u32) -> (u32, u32, Vec<u8>) {
    let Some(req) = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(3)) else {
        return (w, h, rgb.to_vec());
    };
    if w == 0 || h == 0 || w <= max_w || max_w == 0 || rgb.len() < req {
        return (w, h, rgb.to_vec());
    }
    let nw = max_w.max(2);
    let nh = (((h as u64) * (nw as u64)) / (w as u64)).max(2) as u32;
    let Some(out_cap) = (nw as usize).checked_mul(nh as usize).and_then(|n| n.checked_mul(3)) else {
        return (w, h, rgb.to_vec());
    };
    let mut out = Vec::with_capacity(out_cap);
    let sx = (w as f32) / (nw as f32);
    let sy = (h as f32) / (nh as f32);
    for ny in 0..nh {
        let fy = ((ny as f32 + 0.5) * sy - 0.5).clamp(0.0, (h - 1) as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min((h - 1) as usize);
        let wy = fy - y0 as f32;
        for nx in 0..nw {
            let fx = ((nx as f32 + 0.5) * sx - 0.5).clamp(0.0, (w - 1) as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min((w - 1) as usize);
            let wx = fx - x0 as f32;
            let i00 = (y0 * w as usize + x0) * 3;
            let i10 = (y0 * w as usize + x1) * 3;
            let i01 = (y1 * w as usize + x0) * 3;
            let i11 = (y1 * w as usize + x1) * 3;
            for c in 0..3 {
                let top = rgb[i00 + c] as f32 * (1.0 - wx) + rgb[i10 + c] as f32 * wx;
                let bot = rgb[i01 + c] as f32 * (1.0 - wx) + rgb[i11 + c] as f32 * wx;
                out.push((top * (1.0 - wy) + bot * wy).round().clamp(0.0, 255.0) as u8);
            }
        }
    }
    (nw, nh, out)
}

#[inline]
fn rgb_to_gif_idx(r: u8, g: u8, b: u8) -> u8 {
    let mn = r.min(g).min(b);
    let mx = r.max(g).max(b);
    if mx - mn < 12 {
        let avg = (r as u16 + g as u16 + b as u16) / 3;
        let gi = ((avg * 39 + 127) / 255).min(39) as u8;
        return 216 + gi;
    }
    let ri = ((r as u16 * 5 + 127) / 255).min(5) as u8;
    let gi = ((g as u16 * 5 + 127) / 255).min(5) as u8;
    let bi = ((b as u16 * 5 + 127) / 255).min(5) as u8;
    ri * 36 + gi * 6 + bi
}

const LZW_HT_SIZE: usize = 8192;

fn lzw_compress_gif_into(
    indices: &[u8],
    ht_keys: &mut [u32],
    ht_vals: &mut [u16],
    block: &mut Vec<u8>,
    out: &mut Vec<u8>,
) {
    const CLEAR: u16 = 256;
    const EOI: u16 = 257;
    const MAX_CODE: u16 = 4096;

    out.push(8u8); // LZW minimum code size
    ht_keys.fill(u32::MAX);
    block.clear();

    let mut bits: u32 = 0;
    let mut bit_cnt: u8 = 0;
    let flush_block = |blk: &mut Vec<u8>, dst: &mut Vec<u8>| {
        if !blk.is_empty() {
            dst.push(blk.len() as u8);
            dst.extend_from_slice(blk);
            blk.clear();
        }
    };
    let mut emit = |code: u16, width: u8| {
        bits |= (code as u32) << bit_cnt;
        bit_cnt += width;
        while bit_cnt >= 8 {
            block.push((bits & 0xFF) as u8);
            bits >>= 8;
            bit_cnt -= 8;
            if block.len() == 255 {
                flush_block(block, out);
            }
        }
    };

    let mut next_code = EOI + 1;
    let mut code_width = 9u8;

    emit(CLEAR, code_width);
    if !indices.is_empty() {
        let mut prefix = indices[0] as u16;
        for &px in &indices[1..] {
            let k = ((prefix as u32) << 8) | (px as u32);
            let mut slot = ((k.wrapping_mul(2654435761)) >> 19) as usize & (LZW_HT_SIZE - 1);
            let mut found = None;
            while ht_keys[slot] != u32::MAX {
                if ht_keys[slot] == k {
                    found = Some(ht_vals[slot]);
                    break;
                }
                slot = (slot + 1) & (LZW_HT_SIZE - 1);
            }
            if let Some(c) = found {
                prefix = c;
            } else {
                emit(prefix, code_width);
                if next_code < MAX_CODE {
                    ht_keys[slot] = k;
                    ht_vals[slot] = next_code;
                    next_code += 1;
                    if next_code > (1u16 << code_width) && code_width < 12 {
                        code_width += 1;
                    }
                } else {
                    emit(CLEAR, code_width);
                    ht_keys.fill(u32::MAX);
                    next_code = EOI + 1;
                    code_width = 9;
                }
                prefix = px as u16;
            }
        }
        emit(prefix, code_width);
    }
    emit(EOI, code_width);
    if bit_cnt > 0 {
        block.push((bits & 0xFF) as u8);
        if block.len() == 255 {
            flush_block(block, out);
        }
    }
    flush_block(block, out);
    out.push(0u8); // block terminator
}

/// 純 Rust・外部依存なしの軽量アニメーション GIF89a エンコーダ（24-bit RGB フレーム列 → GIF バイト列）
pub fn encode_gif_rgb(w: u32, h: u32, frames: &[Vec<u8>], delay_cs: u16) -> Option<Vec<u8>> {
    let w16 = u16::try_from(w).ok()?;
    let h16 = u16::try_from(h).ok()?;
    let px_count = (w as usize).checked_mul(h as usize)?;
    let frame_bytes = px_count.checked_mul(3)?;
    if w16 == 0 || h16 == 0 || frames.is_empty() || frames.iter().any(|f| f.len() < frame_bytes) {
        return None;
    }

    let mut out = Vec::with_capacity(frames.len() * px_count / 3 + 1024);
    out.extend_from_slice(b"GIF89a");
    out.extend_from_slice(&w16.to_le_bytes());
    out.extend_from_slice(&h16.to_le_bytes());
    out.push(0xF7); // Global Color Table=1, 8-bit, sorted=0, size=7 (256 colors)
    out.push(0);    // background color index
    out.push(0);    // pixel aspect ratio

    // 固定 256 色パレット（216 色 6x6x6 RGB キューブ + 40 階調グレースケール）
    for r in 0..6u8 {
        for g in 0..6u8 {
            for b in 0..6u8 {
                out.push(r * 51);
                out.push(g * 51);
                out.push(b * 51);
            }
        }
    }
    for i in 0..40u16 {
        let v = ((i * 255 + 19) / 39).min(255) as u8;
        out.push(v);
        out.push(v);
        out.push(v);
    }

    // Netscape 2.0 無限ループ拡張
    out.extend_from_slice(&[
        0x21, 0xFF, 0x0B,
        b'N', b'E', b'T', b'S', b'C', b'A', b'P', b'E', b'2', b'.', b'0',
        0x03, 0x01, 0x00, 0x00, 0x00,
    ]);

    let mut idx_buf = vec![0u8; px_count];
    let mut ht_keys = vec![u32::MAX; LZW_HT_SIZE];
    let mut ht_vals = vec![0u16; LZW_HT_SIZE];
    let mut block = Vec::with_capacity(255);
    for frame in frames {
        out.extend_from_slice(&[0x21, 0xF9, 0x04, 0x04]);
        out.extend_from_slice(&delay_cs.to_le_bytes());
        out.extend_from_slice(&[0x00, 0x00]);
        out.push(0x2C);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&w16.to_le_bytes());
        out.extend_from_slice(&h16.to_le_bytes());
        out.push(0x00);

        for (dst, px) in idx_buf.iter_mut().zip(frame[..frame_bytes].as_chunks::<3>().0) {
            *dst = rgb_to_gif_idx(px[0], px[1], px[2]);
        }
        lzw_compress_gif_into(&idx_buf, &mut ht_keys, &mut ht_vals, &mut block, &mut out);
    }
    out.push(0x3B);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_and_wic_png_roundtrip() {
        let raw = b"hello DMM/Aigis fast player 12345!";
        let enc = base64_encode(raw);
        assert_eq!(base64_decode(&enc).as_deref(), Some(raw.as_slice()));

        let rgb = vec![
            255, 0, 0, 0, 255, 0,
            0, 0, 255, 12, 34, 56,
        ];
        let png = encode_png_rgb(2, 2, &rgb).expect("WIC PNG encode");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let (w, h, dec) = decode_png_rgb(&png).expect("WIC PNG decode");
        assert_eq!((w, h), (2, 2));
        assert_eq!(dec, rgb);
    }

    #[test]
    fn gif_clip_downscale_and_encode_works() {
        let f1 = vec![240u8; 8 * 4 * 3];
        let f2 = vec![30u8; 8 * 4 * 3];
        let (dw, dh, scaled) = downscale_rgb_bilinear(8, 4, &f1, 4);
        assert_eq!((dw, dh), (4, 2));
        assert_eq!(scaled.len(), 4 * 2 * 3);

        let (_, _, scaled2) = downscale_rgb_bilinear(8, 4, &f2, 4);
        let gif = encode_gif_rgb(4, 2, &[scaled, scaled2], 20).expect("GIF encode");
        assert!(gif.starts_with(b"GIF89a"));
        assert!(gif.windows(11).any(|w| w == b"NETSCAPE2.0"));
        assert_eq!(*gif.last().unwrap(), 0x3B);
    }
}
