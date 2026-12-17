//! v1.6.0（④）分離ウィンドウの吸着（ドラッグ中に画面の端・ほかの分離ウィンドウの端へ寄せる）と整列（左右・上下・4 分割）
//! 位置と大きさを変えるだけ（ゲームの中身には触れない）

use std::collections::HashSet;
use std::sync::Mutex;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};

const WM_NCDESTROY: u32 = 0x0082;
const WM_MOVING: u32 = 0x0216;
/// 吸い付く距離（物理 px）
pub const SNAP_PX: i32 = 14;

static HOOKED: Mutex<Option<HashSet<isize>>> = Mutex::new(None);
static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// 吸着を付ける（同じ窓に 2 回付けない）
pub fn install(hwnd: isize) {
    let Ok(mut g) = HOOKED.lock() else { return };
    if g.get_or_insert_with(HashSet::new).insert(hwnd) {
        unsafe {
            let _ = SetWindowSubclass(HWND(hwnd as *mut _), Some(proc_), 0x534E, 0);
        }
    }
}

/// 見える枠（影を除く）と GetWindowRect の差（左, 上, 右, 下）。Windows 10/11 は左右下に約 7px の見えない縁がある
fn invisible_border(hwnd: isize) -> (i32, i32, i32, i32) {
    unsafe {
        let h = HWND(hwnd as *mut _);
        let mut wr = RECT::default();
        let mut vr = RECT::default();
        if GetWindowRect(h, &mut wr).is_err()
            || DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut vr as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_err()
        {
            return (0, 0, 0, 0);
        }
        (vr.left - wr.left, vr.top - wr.top, wr.right - vr.right, wr.bottom - vr.bottom)
    }
}

fn visible_rect(hwnd: isize) -> Option<[i32; 4]> {
    unsafe {
        let mut vr = RECT::default();
        DwmGetWindowAttribute(HWND(hwnd as *mut _), DWMWA_EXTENDED_FRAME_BOUNDS, &mut vr as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).ok()?;
        Some([vr.left, vr.top, vr.right, vr.bottom])
    }
}

/// 見える枠 r（左, 上, 右, 下）を、近い線（縦の線 xs・横の線 ys）へ寄せるずれ（dx, dy）
pub fn snap_offset(r: [i32; 4], xs: &[i32], ys: &[i32], th: i32) -> (i32, i32) {
    let best = |a: i32, b: i32, lines: &[i32]| -> i32 {
        let mut d = 0;
        let mut dist = th + 1;
        for &l in lines {
            for e in [a, b] {
                let k = l - e;
                if k.abs() < dist {
                    dist = k.abs();
                    d = k;
                }
            }
        }
        d
    };
    (best(r[0], r[2], xs), best(r[1], r[3], ys))
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _d: usize) -> LRESULT {
    if msg == WM_NCDESTROY {
        if let Ok(mut g) = HOOKED.lock() {
            if let Some(set) = g.as_mut() {
                set.remove(&(hwnd.0 as isize));
            }
        }
        let _ = RemoveWindowSubclass(hwnd, Some(proc_), 0x534E);
        return DefSubclassProc(hwnd, msg, wp, lp);
    }
    if msg == WM_MOVING && lp.0 != 0 && ENABLED.load(std::sync::atomic::Ordering::Relaxed) {
        let me = hwnd.0 as isize;
        let rc = &mut *(lp.0 as *mut RECT);
        let (bl, bt, br, bb) = invisible_border(me);
        let vis = [rc.left + bl, rc.top + bt, rc.right - br, rc.bottom - bb];
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        let center = ((vis[0] + vis[2]) / 2, (vis[1] + vis[3]) / 2);
        if let Some((l, t, r, b)) = super::work_area_at(center) {
            xs.extend([l, r]);
            ys.extend([t, b]);
        }
        let others: Vec<isize> = crate::winutil::DETACHED_TOPS.lock().map(|g| g.clone()).unwrap_or_default();
        for o in others.into_iter().filter(|o| *o != me) {
            if let Some(v) = visible_rect(o) {
                // 隣に並べる（相手の右端に自分の左端など）と、端をそろえる（上端どうしなど）の両方
                xs.extend([v[0], v[2]]);
                ys.extend([v[1], v[3]]);
            }
        }
        let (dx, dy) = snap_offset(vis, &xs, &ys, SNAP_PX);
        rc.left += dx;
        rc.right += dx;
        rc.top += dy;
        rc.bottom += dy;
        return LRESULT(1);
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

/// 作業領域を n 枚の窓のマス（見える枠：左, 上, 右, 下）に分ける。layout："h"（左右）・"v"（上下）・"4"（2×2）
pub fn grid_cells(work: (i32, i32, i32, i32), n: usize, layout: &str) -> Vec<[i32; 4]> {
    let (l, t, r, b) = work;
    let (cols, rows) = match layout {
        "v" => (1, n.max(1)),
        "4" => (2, n.div_ceil(2).max(1)),
        _ => (n.max(1), 1),
    };
    let cw = (r - l) / cols as i32;
    let ch = (b - t) / rows as i32;
    (0..n)
        .map(|i| {
            let (cx, cy) = ((i % cols) as i32, (i / cols) as i32);
            [l + cx * cw, t + cy * ch, l + (cx + 1) * cw, t + (cy + 1) * ch]
        })
        .collect()
}

/// 分離ウィンドウを並べる（PiP・全画面・最小化中の窓は動かさない）。並べた数を返す
pub fn arrange(layout: &str) -> usize {
    let wins: Vec<super::WinInfo> = super::snapshot().into_iter().filter(|w| w.visible && !w.minimized && !w.fullscreen && w.pip.is_none()).collect();
    if wins.is_empty() {
        return 0;
    }
    // 前面（最後に触った）窓のモニターにまとめる
    let base = super::foreground_win().and_then(|id| wins.iter().find(|w| w.id == id)).unwrap_or(&wins[0]);
    let Some(v) = visible_rect(base.hwnd) else { return 0 };
    let Some(work) = super::work_area_at(((v[0] + v[2]) / 2, (v[1] + v[3]) / 2)) else { return 0 };
    let n = if layout == "4" { wins.len().min(4) } else { wins.len().min(3) };
    let cells = grid_cells(work, n, layout);
    for (w, c) in wins.iter().zip(cells) {
        let (bl, bt, br, bb) = invisible_border(w.hwnd);
        unsafe {
            let _ = SetWindowPos(
                HWND(w.hwnd as *mut _),
                None,
                c[0] - bl,
                c[1] - bt,
                (c[2] - c[0]) + bl + br,
                (c[3] - c[1]) + bt + bb,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snaps_to_nearest_line_within_threshold() {
        // 左端 105 は線 100 に 5px → 寄せる。上端 30 は線 0 から 30px → 寄せない
        assert_eq!(snap_offset([105, 30, 505, 330], &[100, 1920], &[0, 1040], 14), (-5, 0));
        // 右端 1910 は 1920 に寄せる
        assert_eq!(snap_offset([1510, 0, 1910, 300], &[0, 1920], &[0], 14), (10, 0));
        // 遠ければ動かさない
        assert_eq!(snap_offset([500, 500, 900, 800], &[0, 1920], &[0, 1040], 14), (0, 0));
    }

    #[test]
    fn grid_layouts() {
        let w = (0, 0, 1920, 1040);
        assert_eq!(grid_cells(w, 2, "h"), vec![[0, 0, 960, 1040], [960, 0, 1920, 1040]]);
        assert_eq!(grid_cells(w, 2, "v"), vec![[0, 0, 1920, 520], [0, 520, 1920, 1040]]);
        let q = grid_cells(w, 4, "4");
        assert_eq!(q.len(), 4);
        assert_eq!(q[3], [960, 520, 1920, 1040]);
        assert_eq!(grid_cells(w, 3, "4")[2], [0, 520, 960, 1040]);
    }
}
