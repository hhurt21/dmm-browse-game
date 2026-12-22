//! v1.4.0（A-01）ほかのアプリが全画面で前面にいるときに譲る。
//!
//! 前面の窓が自分のものでなく、モニターをまるごと覆っている（枠なし全画面）か、
//! Windows が「全画面の D3D アプリ・プレゼンテーション中」と言っているとき、
//! DMM のゲームを放置省電力と同じ 15fps＋効率モードにし、（設定すれば）消音し、超解像も止める。
//! 戻ってきたらすぐ元に戻す。録画中は何もしない。

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible};

/// 前面の窓が、ほかのアプリの全画面か。ours＝自分の窓（メイン）。別のモニターの全画面なら譲らない
pub fn other_app_fullscreen(ours: isize) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || !IsWindowVisible(fg).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == std::process::id() || pid == 0 {
            return false;
        }
        let mut buf = [0u16; 64];
        let n = GetClassNameW(fg, &mut buf).max(0) as usize;
        let class = String::from_utf16_lossy(&buf[..n]);
        // デスクトップ・タスクバーは全画面でも「ほかのアプリ」ではない
        if matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
            return false;
        }
        if ours != 0 && MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) != MonitorFromWindow(HWND(ours as *mut _), MONITOR_DEFAULTTONEAREST) {
            return false;
        }
        if covers_monitor(fg) {
            return true;
        }
        matches!(SHQueryUserNotificationState(), Ok(s) if s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE)
    }
}

unsafe fn covers_monitor(h: HWND) -> bool {
    let mut r = RECT::default();
    if GetWindowRect(h, &mut r).is_err() {
        return false;
    }
    let mon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !GetMonitorInfoW(mon, &mut mi).as_bool() {
        return false;
    }
    covers(r, mi.rcMonitor)
}

/// 窓がモニターをまるごと覆っているか（最大化した窓はタスクバーの分だけ足りないので入らない）
pub fn covers(w: RECT, m: RECT) -> bool {
    w.left <= m.left && w.top <= m.top && w.right >= m.right && w.bottom >= m.bottom
}

/// 入る・出るのぶれを抑える（2 回続けて同じなら切り替える）
#[derive(Default)]
pub struct YieldState {
    pub active: bool,
    streak: u8,
}

impl YieldState {
    /// 状態が変わったら Some(新しい状態)
    pub fn update(&mut self, want: bool) -> Option<bool> {
        if want == self.active {
            self.streak = 0;
            return None;
        }
        self.streak += 1;
        if self.streak >= 2 {
            self.streak = 0;
            self.active = want;
            return Some(want);
        }
        None
    }

    /// 自分の窓に戻ったら、続けて 2 回の確かめを待たずに譲るのをやめる。譲っていたときだけ true
    pub fn release(&mut self) -> bool {
        self.streak = 0;
        std::mem::take(&mut self.active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rc(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: r, bottom: b }
    }

    #[test]
    fn fullscreen_vs_maximized() {
        let mon = rc(0, 0, 1920, 1080);
        assert!(covers(rc(0, 0, 1920, 1080), mon));
        // 最大化（タスクバーの分だけ短い・枠の分だけはみ出す）は全画面ではない
        assert!(!covers(rc(-8, -8, 1928, 1048), mon));
        assert!(!covers(rc(100, 100, 800, 600), mon));
    }

    #[test]
    fn needs_two_ticks_to_switch() {
        let mut s = YieldState::default();
        assert_eq!(s.update(true), None);
        assert_eq!(s.update(true), Some(true));
        assert_eq!(s.update(false), None);
        assert_eq!(s.update(true), None); // ぶれたら数え直し
        assert_eq!(s.update(false), None);
        assert_eq!(s.update(false), Some(false));
    }

    #[test]
    fn release_ends_at_once_when_our_window_is_back() {
        let mut s = YieldState::default();
        assert!(!s.release(), "譲っていないときは何もしない");
        s.update(true);
        s.update(true);
        assert!(s.release());
        assert!(!s.active);
        assert_eq!(s.update(false), None, "見回りは二重に知らせない");
    }
}
