//! リロードなしの付け替え。
//!
//! 各ゲームの WebView2 は専用の子 HWND（ChildHost）に入っているので、その子 HWND の親だけを
//! `SetParent` で付け替える。`ICoreWebView2` とレンダラープロセスは作り直さないため、
//! ゲームの進行・通信・ログインは途切れない。付け替え後は WebView2 に親の位置が変わったことを
//! `NotifyParentWindowPositionChanged` で知らせ、描画倍率（DPI 1.0 など）を新しい窓に合わせ直す。

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::SetParent;
use wry::WebViewExtWindows;

use crate::session::{rect_size, Session};

pub fn move_session(s: &Session, new_parent_hwnd: isize, w: u32, h: u32) -> bool {
    if s.host.0 == 0 || new_parent_hwnd == 0 {
        return false;
    }
    let ok = unsafe { SetParent(HWND(s.host.0 as *mut _), Some(HWND(new_parent_hwnd as *mut _))).is_ok() };
    if !ok {
        return false;
    }
    s.host.show_active(w, h);
    let _ = s.webview.set_bounds(rect_size(w, h));
    let _ = s.webview.set_visible(true);
    unsafe {
        let _ = s.webview.controller().NotifyParentWindowPositionChanged();
    }
    // 新しい窓の拡大率で描画倍率を当て直させる（sync_rasterization が必ず再適用する値にする）
    s.raster_key.set(-1);
    s.last_applied_perf.borrow_mut().clear();
    true
}
