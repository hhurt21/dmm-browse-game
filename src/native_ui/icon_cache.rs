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
