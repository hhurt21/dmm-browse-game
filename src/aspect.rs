//! v1.3.0 #10：窓の縦横比をゲームに合わせて固定する（枠をドラッグしている間の WM_SIZING で直すだけ）。
//! 黒い帯を出さずに好きな大きさへ縮められる。メイン（単体表示のとき）と分離ウィンドウに使う

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect};

/// 窓 → (ゲームの幅, 高さ, 下のキーバーの高さ px)
static MAP: Mutex<Option<(HashMap<isize, (u32, u32, i32)>, HashSet<isize>)>> = Mutex::new(None);

const WM_NCDESTROY: u32 = 0x0082;
const WM_SIZING: u32 = 0x0214;

/// 縦横比を決める（None で外す）。初めての窓にはサブクラスを付ける
pub fn set(hwnd: isize, ratio: Option<(u32, u32, i32)>) {
    let Ok(mut g) = MAP.lock() else { return };
    let (map, hooked) = g.get_or_insert_with(Default::default);
    match ratio.filter(|r| r.0 >= 100 && r.1 >= 100) {
        Some(r) => {
            map.insert(hwnd, r);
            if hooked.insert(hwnd) {
                unsafe {
                    let _ = SetWindowSubclass(HWND(hwnd as *mut _), Some(proc_), 0x4153, 0);
                }
            }
        }
        None => {
            map.remove(&hwnd);
        }
    }
}

/// 枠の大きさを、縦横比に合わせて直す（どの辺をつかんでいるかで、合わせる向きを変える）
pub fn fit(r: &mut RECT, edge: u32, frame: (i32, i32), ratio: (u32, u32, i32)) {
    let (gw, gh, extra) = (ratio.0 as i64, ratio.1 as i64, ratio.2 as i64);
    if gw <= 0 || gh <= 0 {
        return;
    }
    let (fw, fh) = (frame.0 as i64, frame.1 as i64);
    match edge {
        // 上下の辺：高さに合わせて幅を変える
        3 | 6 => {
            let ch = ((r.bottom - r.top) as i64 - fh - extra).max(60);
            let cw = ch * gw / gh;
            r.right = r.left + (cw + fw) as i32;
        }
        _ => {
            let cw = ((r.right - r.left) as i64 - fw).max(100);
            let h = (cw * gh / gw + extra + fh) as i32;
            if matches!(edge, 3..=5) {
                r.top = r.bottom - h;
            } else {
                r.bottom = r.top + h;
            }
        }
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _d: usize) -> LRESULT {
    if msg == WM_NCDESTROY {
        if let Ok(mut g) = MAP.lock() {
            if let Some((map, hooked)) = g.as_mut() {
                let id = hwnd.0 as isize;
                map.remove(&id);
                hooked.remove(&id);
            }
        }
        let _ = RemoveWindowSubclass(hwnd, Some(proc_), 0x4153);
        return DefSubclassProc(hwnd, msg, wp, lp);
    }
    if msg == WM_SIZING && lp.0 != 0 {
        let ratio = MAP.lock().ok().and_then(|g| g.as_ref().and_then(|(m, _)| m.get(&(hwnd.0 as isize)).copied()));
        if let Some(ratio) = ratio {
            let (mut wr, mut cr) = (RECT::default(), RECT::default());
            if GetWindowRect(hwnd, &mut wr).is_ok() && GetClientRect(hwnd, &mut cr).is_ok() {
                let frame = ((wr.right - wr.left) - cr.right, (wr.bottom - wr.top) - cr.bottom);
                fit(&mut *(lp.0 as *mut RECT), wp.0 as u32, frame, ratio);
                return LRESULT(1);
            }
        }
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_game_ratio_plus_bar() {
        // 1280x720 のゲーム・キーバー 36px・枠 16x39
        let mut r = RECT { left: 0, top: 0, right: 960 + 16, bottom: 900 };
        fit(&mut r, 2, (16, 39), (1280, 720, 36));
        assert_eq!(r.bottom - r.top, 540 + 36 + 39);
        // 下の辺をつかんだら幅が変わる
        let mut r = RECT { left: 10, top: 0, right: 500, bottom: 360 + 36 + 39 };
        fit(&mut r, 6, (16, 39), (1280, 720, 36));
        assert_eq!(r.right - r.left, 640 + 16);
        // 上の辺は下を止めて上を動かす
        let mut r = RECT { left: 0, top: 100, right: 640 + 16, bottom: 1000 };
        fit(&mut r, 4, (16, 39), (1280, 720, 36));
        assert_eq!(r.bottom, 1000);
        assert_eq!(r.bottom - r.top, 360 + 36 + 39);
    }

    #[test]
    fn zero_aspect_ratio_is_noop() {
        let orig = RECT { left: 10, top: 20, right: 650, bottom: 500 };
        let mut r = orig;
        fit(&mut r, 2, (16, 39), (0, 720, 0));
        fit(&mut r, 6, (16, 39), (1280, 0, 0));
        assert_eq!((r.left, r.top, r.right, r.bottom), (orig.left, orig.top, orig.right, orig.bottom));
    }
}
