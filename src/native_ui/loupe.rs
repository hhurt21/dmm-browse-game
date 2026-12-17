//! v1.6.0（⑨）Alt を長押ししている間だけ、カーソルのまわりを拡大して見せるルーペ
//! 画面（デスクトップ）の絵を写して拡大するだけ。ゲームの中身・入力には触れない（クリックは下へ通す）

use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FrameRect, GetDC, ReleaseDC, SetStretchBltMode, StretchBlt, HALFTONE, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, PeekMessageW, RegisterClassW, SetLayeredWindowAttributes,
    SetWindowDisplayAffinity, SetWindowPos, HWND_TOPMOST, LWA_ALPHA, MSG, PM_REMOVE, SWP_NOACTIVATE, SWP_SHOWWINDOW, WDA_EXCLUDEFROMCAPTURE,
    WINDOW_EX_STYLE, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

static ON: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);

/// 拡大率と窓の大きさ（物理 px）
const ZOOM: i32 = 3;
const W: i32 = 360;
const H: i32 = 240;

/// 窓の置き場所：カーソルの右下（画面の端では反対側）
pub fn place(cur: (i32, i32), work: (i32, i32, i32, i32)) -> (i32, i32) {
    let (l, t, r, b) = work;
    let mut x = cur.0 + 28;
    let mut y = cur.1 + 28;
    if x + W > r {
        x = cur.0 - 28 - W;
    }
    if y + H > b {
        y = cur.1 - 28 - H;
    }
    (x.max(l), y.max(t))
}

pub fn show() {
    ON.store(true, Ordering::Release);
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(|| loop {
        unsafe { run() };
        RUNNING.store(false, Ordering::Release);
        if ON.load(Ordering::Acquire) && !RUNNING.swap(true, Ordering::AcqRel) {
            continue;
        }
        break;
    });
}

pub fn hide() {
    ON.store(false, Ordering::Relaxed);
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: windows::Win32::Foundation::WPARAM, l: windows::Win32::Foundation::LPARAM) -> windows::Win32::Foundation::LRESULT {
    DefWindowProcW(h, m, w, l)
}

unsafe fn run() {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let cls = w!("DfpLoupe");
    let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: cls, ..Default::default() };
    let _ = RegisterClassW(&wc);
    let ex = WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0 | WS_EX_NOACTIVATE.0);
    let Ok(h) = CreateWindowExW(ex, cls, w!(""), WS_POPUP, 0, 0, W, H, None, None, Some(hinst.into()), None) else { return };
    let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
    // 自分の窓は写さない（写した絵の中にルーペが入り込まないように）
    let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
    let border = CreateSolidBrush(COLORREF(0x0042D1F5));
    let (sw, sh) = (W / ZOOM, H / ZOOM);
    while ON.load(Ordering::Relaxed) {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            let work = crate::window_detach::work_area_at((pt.x, pt.y)).unwrap_or((0, 0, 1920, 1080));
            let (x, y) = place((pt.x, pt.y), work);
            let _ = SetWindowPos(h, Some(HWND_TOPMOST), x, y, W, H, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            let src = GetDC(None);
            let dst = GetDC(Some(h));
            SetStretchBltMode(dst, HALFTONE);
            let _ = StretchBlt(dst, 0, 0, W, H, Some(src), pt.x - sw / 2, pt.y - sh / 2, sw, sh, SRCCOPY);
            let rc = RECT { left: 0, top: 0, right: W, bottom: H };
            FrameRect(dst, &rc, border);
            ReleaseDC(Some(h), dst);
            ReleaseDC(None, src);
        }
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&msg);
        }
        std::thread::sleep(std::time::Duration::from_millis(33));
    }
    let _ = DeleteObject(border.into());
    let _ = DestroyWindow(h);
    let _: HWND = h;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_on_screen() {
        let work = (0, 0, 1920, 1040);
        assert_eq!(place((100, 100), work), (128, 128));
        // 右下の隅では左上へ
        assert_eq!(place((1900, 1030), work), (1900 - 28 - W, 1030 - 28 - H));
    }
}
