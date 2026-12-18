//! #8 半透明の攻略メモ・チェックリストオーバーレイ（クリック透過・ゲームの窓の右上に追従）

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, DrawTextW, FillRect, FrameRect, GetDC, ReleaseDC, SetBkMode, SetTextColor, DT_LEFT, DT_WORDBREAK, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, PeekMessageW, RegisterClassW, SetLayeredWindowAttributes,
    SetWindowPos, ShowWindow, HWND_TOPMOST, LWA_ALPHA, MSG, PM_REMOVE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WINDOW_EX_STYLE, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

#[derive(Clone, Default)]
struct State {
    memo: String,
    memo_on: bool,
    anchor: isize,
}

static ST: Mutex<Option<State>> = Mutex::new(None);
static RUNNING: AtomicBool = AtomicBool::new(false);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = ST.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(State::default))
}

fn ensure_thread() {
    if !RUNNING.swap(true, Ordering::AcqRel) {
        std::thread::spawn(|| loop {
            unsafe { run() };
            RUNNING.store(false, Ordering::Release);
            let retry = with(|s| s.memo_on && s.anchor != 0);
            if retry && !RUNNING.swap(true, Ordering::AcqRel) {
                continue;
            }
            break;
        });
    }
}

/// メモオーバーレイを更新・表示／非表示
pub fn set_memo(anchor: isize, text: &str, on: bool) {
    with(|s| {
        s.anchor = anchor;
        s.memo = text.to_string();
        s.memo_on = on && !text.trim().is_empty();
    });
    ensure_thread();
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

unsafe fn make(cls: windows::core::PCWSTR, alpha: u8) -> Option<HWND> {
    let hinst = GetModuleHandleW(None).ok()?;
    let ex = WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0 | WS_EX_NOACTIVATE.0);
    let h = CreateWindowExW(ex, cls, w!(""), WS_POPUP, 0, 0, 10, 10, None, None, Some(hinst.into()), None).ok()?;
    let _ = SetLayeredWindowAttributes(h, COLORREF(0), alpha, LWA_ALPHA);
    Some(h)
}

unsafe fn paint_text(h: HWND, text: &str, bg: u32, fg: u32, border: u32) {
    let dc = GetDC(Some(h));
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let b = CreateSolidBrush(COLORREF(bg));
    FillRect(dc, &rc, b);
    let fr = CreateSolidBrush(COLORREF(border));
    FrameRect(dc, &rc, fr);
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, COLORREF(fg));
    let mut tr = RECT { left: rc.left + 8, top: rc.top + 6, right: rc.right - 8, bottom: rc.bottom - 6 };
    let mut wide: Vec<u16> = crate::i18n::tr(text).encode_utf16().collect();
    DrawTextW(dc, &mut wide, &mut tr, DT_LEFT | DT_WORDBREAK);
    let _ = DeleteObject(b.into());
    let _ = DeleteObject(fr.into());
    ReleaseDC(Some(h), dc);
}

unsafe fn run() {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let cls = w!("DfpOverlay");
    let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: cls, ..Default::default() };
    let _ = RegisterClassW(&wc);
    let Some(memo_w) = make(cls, 200) else { return };
    let mut memo_shown = false;
    let mut last_memo: Option<(i32, i32, String)> = None;
    let mut idle = 0u32;
    loop {
        let s = with(|s| s.clone());
        if s.memo_on && s.anchor != 0 {
            let mut wr = RECT::default();
            if windows::Win32::UI::WindowsAndMessaging::GetWindowRect(HWND(s.anchor as *mut _), &mut wr).is_ok() {
                let changed = !memo_shown
                    || last_memo
                        .as_ref()
                        .map(|(rx, ry, t)| *rx != wr.right || *ry != wr.top || t != &s.memo)
                        .unwrap_or(true);
                if changed {
                    let lines = s.memo.lines().count().clamp(1, 14) as i32;
                    let (mw, mh) = (310, 16 + lines * 20);
                    let _ = SetWindowPos(memo_w, Some(HWND_TOPMOST), wr.right - mw - 16, wr.top + 40, mw, mh, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    paint_text(memo_w, &s.memo, 0x00201810, 0x00F0F0F0, 0x00FFC66B);
                    last_memo = Some((wr.right, wr.top, s.memo.clone()));
                }
                memo_shown = true;
            }
        } else if memo_shown {
            let _ = ShowWindow(memo_w, SW_HIDE);
            memo_shown = false;
            last_memo = None;
        }
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&msg);
        }
        if !memo_shown {
            idle += 1;
            if idle > 40 {
                break;
            }
        } else {
            idle = 0;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let _ = DestroyWindow(memo_w);
}
