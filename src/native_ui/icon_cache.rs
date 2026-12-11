//! 公式アイコン PNG・スクショ・GIF・動画のサムネイルを、別スレッドで WIC / シェルのサムネイルから
//! 最大 256px の BGRA（乗算済みアルファ）にして、描く窓へ知らせる。結果は最大 400 件まで覚える。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};

use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{GENERIC_READ, HWND, LPARAM, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, SIIGBF_THUMBNAILONLY};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub type Pixels = (u32, u32, Vec<u8>);

const MAX_SIDE: u32 = 256;
const MAX_ENTRIES: usize = 400;

struct Store {
    done: HashMap<String, Option<Pixels>>,
    order: VecDeque<String>,
    pending: HashSet<String>,
}

fn store() -> &'static Mutex<Store> {
    static S: OnceLock<Mutex<Store>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Store { done: HashMap::new(), order: VecDeque::new(), pending: HashSet::new() }))
}

fn worker() -> &'static Mutex<Sender<(String, isize)>> {
    static TX: OnceLock<Mutex<Sender<(String, isize)>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<(String, isize)>();
        let _ = std::thread::Builder::new().name("ui-images".into()).spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let factory: Option<IWICImagingFactory> = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok() };
            for (key, hwnd) in rx {
                let px = load(factory.as_ref(), &key);
                if let Ok(mut s) = store().lock() {
                    s.pending.remove(&key);
                    s.done.insert(key.clone(), px);
                    s.order.push_back(key);
                    while s.order.len() > MAX_ENTRIES {
                        if let Some(old) = s.order.pop_front() {
                            s.done.remove(&old);
                        }
                    }
                }
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as *mut _)), super::WM_APP_REFRESH, WPARAM(0), LPARAM(0));
                }
            }
        });
        Mutex::new(tx)
    })
}

/// 読み込みを頼む（すでに頼んでいる・読み込み済みなら何もしない）
pub fn request(key: &str, hwnd: isize) {
    if let Ok(mut s) = store().lock() {
        if s.done.contains_key(key) || !s.pending.insert(key.to_string()) {
            return;
        }
    }
    if let Ok(tx) = worker().lock() {
        let _ = tx.send((key.to_string(), hwnd));
    }
}

/// 結果。None = まだ、Some(None) = 読めなかった
pub fn take(key: &str) -> Option<Option<Pixels>> {
    store().lock().ok().and_then(|s| s.done.get(key).cloned())
}

/// 画像を描き直したいとき（アイコンを取り直した等）に覚えを消す
pub fn forget(key: &str) {
    if let Ok(mut s) = store().lock() {
        s.done.remove(key);
        s.order.retain(|k| k != key);
    }
}

fn load(f: Option<&IWICImagingFactory>, path: &str) -> Option<Pixels> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".mp4") {
        return shell_thumb(path, SIIGBF_THUMBNAILONLY);
    }
    if lower.ends_with(".exe") {
        // exe はアイコンを直接取り出す（192px だけ等、決まった大きさを持たない exe ではシェルが小さな代わりの絵を返す）
        if let Some(px) = exe_icon(path) {
            return Some(px);
        }
    }
    if lower.ends_with(".exe") || lower.ends_with(".lnk") {
        return shell_thumb(path, SIIGBF_ICONONLY);
    }
    let f = f?;
    // https の画像はメモリから読む。読み終わるまで（この関数の終わりまで）バイト列を残す
    let keep: Vec<u8>;
    unsafe {
        let dec = if lower.starts_with("https://") {
            // カタログの公式アイコン（2 MB まで）
            keep = crate::icon_fetch::http_get_bytes(path, None, 2 * 1024 * 1024)?;
            let st = f.CreateStream().ok()?;
            st.InitializeFromMemory(&keep).ok()?;
            f.CreateDecoderFromStream(&st, core::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?
        } else {
            let w: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
            f.CreateDecoderFromFilename(PCWSTR(w.as_ptr()), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?
        };
        let frame = dec.GetFrame(0).ok()?;
        let (mut iw, mut ih) = (0u32, 0u32);
        frame.GetSize(&mut iw, &mut ih).ok()?;
        if iw == 0 || ih == 0 {
            return None;
        }
        let s = (MAX_SIDE as f32 / iw.max(ih) as f32).min(1.0);
        let (nw, nh) = (((iw as f32) * s).round().max(1.0) as u32, ((ih as f32) * s).round().max(1.0) as u32);
        let scaler = f.CreateBitmapScaler().ok()?;
        scaler.Initialize(&frame, nw, nh, WICBitmapInterpolationModeFant).ok()?;
        let conv = f.CreateFormatConverter().ok()?;
        conv.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let mut buf = vec![0u8; (nw * nh * 4) as usize];
        conv.CopyPixels(core::ptr::null(), nw * 4, &mut buf).ok()?;
        Some((nw, nh, buf))
    }
}

/// exe の中のいちばん大きいアイコンを MAX_SIDE 四方で取り出す（乗算済みアルファ）
fn exe_icon(path: &str) -> Option<Pixels> {
    use windows::Win32::Graphics::Gdi::{CreateCompatibleDC, CreateDIBSection, DeleteDC, SelectObject};
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, DrawIconEx, PrivateExtractIconsW, DI_NORMAL, HICON};
    let w: Vec<u16> = path.encode_utf16().collect();
    if w.len() >= 260 {
        return None;
    }
    let mut name = [0u16; 260];
    name[..w.len()].copy_from_slice(&w);
    let side = MAX_SIDE as i32;
    unsafe {
        let mut icons = [HICON::default()];
        let mut id = 0u32;
        let n = PrivateExtractIconsW(&name, 0, side, side, Some(&mut icons), Some(&mut id), 0);
        if n == 0 || n == u32::MAX || icons[0].is_invalid() {
            return None;
        }
        let icon = icons[0];
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            biHeight: -side,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let dc = CreateCompatibleDC(None);
        let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
        let out = match CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bmp) if !bits.is_null() => {
                let old = SelectObject(dc, HGDIOBJ(bmp.0));
                let drawn = DrawIconEx(dc, 0, 0, icon, side, side, 0, None, DI_NORMAL).is_ok();
                let len = (MAX_SIDE * MAX_SIDE * 4) as usize;
                let mut buf = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
                SelectObject(dc, old);
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                if drawn {
                    // アルファを持たない古いアイコンは不透明にする（DrawIconEx が書いた色はそのまま乗算済み）
                    if buf.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
                        for p in buf.as_chunks_mut::<4>().0 {
                            p[3] = 255;
                        }
                    }
                    Some(trim_transparent(MAX_SIDE, MAX_SIDE, buf))
                } else {
                    None
                }
            }
            _ => None,
        };
        let _ = DeleteDC(dc);
        let _ = DestroyIcon(icon);
        out
    }
}

/// 透明な余白を切り落とす。小さいアイコンしか持たない exe は、大きな透明の画像の真ん中に
/// 小さく描かれて返るので、そのままだとカードの枠の中で豆粒のように小さく見えていた
fn trim_transparent(bw: u32, bh: u32, buf: Vec<u8>) -> Pixels {
    if bw == 0 || bh == 0 {
        return (bw, bh, buf);
    }
    let bg = [buf[0], buf[1], buf[2], buf[3]];
    let (mut x0, mut y0, mut x1, mut y1) = (bw, bh, 0u32, 0u32);
    for y in 0..bh {
        for x in 0..bw {
            let i = ((y * bw + x) * 4) as usize;
            // 透明でも、四隅と同じ色の地（黒く塗られて返る場合）でもない点だけを中身とみなす
            let differs = buf[i..i + 3].iter().zip(&bg[..3]).any(|(a, b)| a.abs_diff(*b) > 24);
            if buf[i + 3] > 8 && (bg[3] <= 8 || differs) {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    if x1 <= x0 || y1 <= y0 {
        return (bw, bh, buf);
    }
    // 正方形のまま切り出す（縦横比を崩さない）
    let side = (x1 - x0).max(y1 - y0);
    if side * 10 >= bw.min(bh) * 9 {
        return (bw, bh, buf);
    }
    let cx = (x0 + x1) / 2;
    let cy = (y0 + y1) / 2;
    let sx = cx.saturating_sub(side / 2).min(bw - side);
    let sy = cy.saturating_sub(side / 2).min(bh - side);
    let mut out = Vec::with_capacity((side * side * 4) as usize);
    for y in sy..sy + side {
        let a = ((y * bw + sx) * 4) as usize;
        out.extend_from_slice(&buf[a..a + (side * 4) as usize]);
    }
    (side, side, out)
}

/// 動画・実行ファイルのシェル画像／アイコンを取得（乗算済みアルファへ変換）
fn shell_thumb(path: &str, mode_flag: windows::Win32::UI::Shell::SIIGBF) -> Option<Pixels> {
    unsafe {
        let w: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        let hbm = item.GetImage(SIZE { cx: MAX_SIDE as i32, cy: MAX_SIDE as i32 }, mode_flag | SIIGBF_BIGGERSIZEOK).ok()?;
        let mut bm = BITMAP::default();
        let got = GetObjectW(HGDIOBJ(hbm.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _));
        let r = (|| {
            if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
                return None;
            }
            let (bw, bh) = (bm.bmWidth as u32, bm.bmHeight as u32);
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: bw as i32,
                biHeight: -(bh as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let mut buf = vec![0u8; (bw * bh * 4) as usize];
            let dc = windows::Win32::Graphics::Gdi::GetDC(None);
            let lines = GetDIBits(dc, hbm, 0, bh, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
            windows::Win32::Graphics::Gdi::ReleaseDC(None, dc);
            if lines == 0 {
                return None;
            }
            let has_alpha = buf.as_chunks_mut::<4>().0.iter().any(|p| p[3] != 0);
            if has_alpha {
                for p in buf.as_chunks_mut::<4>().0 {
                    let a = p[3] as u16;
                    p[0] = ((p[0] as u16 * a) / 255) as u8;
                    p[1] = ((p[1] as u16 * a) / 255) as u8;
                    p[2] = ((p[2] as u16 * a) / 255) as u8;
                }
            } else {
                // サムネイルの多くはアルファ 0 で返るので不透明にする
                for p in buf.as_chunks_mut::<4>().0 {
                    p[3] = 255;
                }
            }
            if mode_flag == SIIGBF_ICONONLY {
                return Some(trim_transparent(bw, bh, buf));
            }
            Some((bw, bh, buf))
        })();
        let _ = DeleteObject(HGDIOBJ(hbm.0));
        r
    }
}

#[allow(dead_code)]
fn _iface(x: &IShellItemImageFactory) -> bool {
    x.cast::<IShellItemImageFactory>().is_ok()
}

#[cfg(test)]
mod trim_tests {
    use super::trim_transparent;

    #[test]
    fn small_icon_in_big_transparent_image_is_cut_out() {
        let (w, h) = (256u32, 256u32);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        for y in 112..144 {
            for x in 112..144 {
                buf[((y * w + x) * 4 + 3) as usize] = 255;
            }
        }
        let (nw, nh, out) = trim_transparent(w, h, buf);
        assert_eq!((nw, nh), (32, 32));
        assert!(out.chunks(4).all(|p| p[3] == 255));
    }

    #[test]
    fn small_icon_on_opaque_black_is_cut_out() {
        let (w, h) = (256u32, 256u32);
        let mut buf: Vec<u8> = [0u8, 0, 0, 255].repeat((w * h) as usize);
        for y in 120..136 {
            for x in 100..140 {
                let i = ((y * w + x) * 4) as usize;
                buf[i..i + 3].copy_from_slice(&[200, 100, 50]);
            }
        }
        let (nw, nh, _) = trim_transparent(w, h, buf);
        assert_eq!((nw, nh), (40, 40));
    }

    #[test]
    fn full_size_icon_is_kept() {
        let (w, h) = (64u32, 64u32);
        let buf = vec![255u8; (w * h * 4) as usize];
        assert_eq!(trim_transparent(w, h, buf).0, 64);
    }
}
