//! ドラッグ＆ドロップの行き先判定。
//!
//! HTML のドラッグはウィンドウの外ではカーソル座標が取れないため、
//! ドラッグ中は Rust 側で `GetCursorPos` を見回り、離した位置で
//! 「メインウィンドウ（並び替え・戻す）」「別の分離ウィンドウ（タブとして合体）」「どこでもない（新しい窓へ分離）」を決める。

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use tao::event_loop::EventLoopProxy;
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use crate::session::UserEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropTarget {
    /// メインウィンドウの内側（外縁から threshold 以内も含む）
    MainWindow,
    /// 既存の分離ウィンドウ（番号）
    Detached(usize),
    /// どのウィンドウにも乗っていない → 新しい分離ウィンドウ
    NewWindow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    pub fn inflate(&self, d: i32) -> Rect {
        Rect { left: self.left - d, top: self.top - d, right: self.right + d, bottom: self.bottom + d }
    }

    pub fn from_win(r: RECT) -> Rect {
        Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
    }
}

/// 離した位置からドロップ先を決める。分離ウィンドウが重なっていれば前（一覧の先頭）を優先する
pub fn classify(cursor: (i32, i32), main: Rect, detached: &[(usize, Rect)], threshold_px: i32) -> DropTarget {
    let (x, y) = cursor;
    for (id, r) in detached {
        if r.contains(x, y) {
            return DropTarget::Detached(*id);
        }
    }
    if main.inflate(threshold_px.max(0)).contains(x, y) {
        return DropTarget::MainWindow;
    }
    DropTarget::NewWindow
}

pub fn cursor_pos() -> Option<(i32, i32)> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p).ok()? };
    Some((p.x, p.y))
}

static DRAGGING: AtomicBool = AtomicBool::new(false);
static THREAD_RUNNING: AtomicBool = AtomicBool::new(false);
static DRAG_GEN: AtomicU64 = AtomicU64::new(0);
static DRAG_SID: AtomicUsize = AtomicUsize::new(0);

/// ドラッグ開始。終わるまで 80ms ごとに `UserEvent::DragPoll` を送る（ゴースト表示の更新用）
pub fn start(sid: usize, proxy: EventLoopProxy<UserEvent>) {
    let gen = DRAG_GEN.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    DRAG_SID.store(sid, Ordering::Relaxed);
    DRAGGING.store(true, Ordering::Release);
    if THREAD_RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        let mut cur_gen = gen;
        'drag: loop {
            let mut timed_out = true;
            for _ in 0..750 {
                if !DRAGGING.load(Ordering::Acquire) {
                    timed_out = false;
                    break;
                }
                let latest = DRAG_GEN.load(Ordering::Acquire);
                if latest != cur_gen {
                    // 次のドラッグが始まっていた：時間切れ扱いにせず、そちらを数え直す
                    cur_gen = latest;
                    continue 'drag;
                }
                if proxy.send_event(UserEvent::DragPoll).is_err() {
                    timed_out = false;
                    break;
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            if timed_out && DRAG_GEN.load(Ordering::Acquire) == cur_gen {
                DRAGGING.store(false, Ordering::Release);
            } else if DRAG_GEN.load(Ordering::Acquire) != cur_gen && DRAGGING.load(Ordering::Acquire) {
                continue;
            }
            THREAD_RUNNING.store(false, Ordering::Release);
            if DRAGGING.load(Ordering::Acquire) && !THREAD_RUNNING.swap(true, Ordering::AcqRel) {
                cur_gen = DRAG_GEN.load(Ordering::Acquire);
                continue;
            }
            break;
        }
    });
}

/// ドラッグ終了。ドラッグしていた sid を返す
pub fn stop() -> Option<usize> {
    let was = DRAGGING.swap(false, Ordering::AcqRel);
    let sid = DRAG_SID.swap(0, Ordering::Relaxed);
    (was || sid != 0).then_some(sid).filter(|s| *s != 0)
}

pub fn dragging_sid() -> Option<usize> {
    DRAGGING.load(Ordering::Acquire).then(|| DRAG_SID.load(Ordering::Relaxed)).filter(|s| *s != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(l: i32, t: i32, rr: i32, b: i32) -> Rect {
        Rect { left: l, top: t, right: rr, bottom: b }
    }

    #[test]
    fn inside_main_or_near_edge_is_reorder() {
        let main = r(100, 100, 1100, 800);
        assert_eq!(classify((500, 500), main, &[], 24), DropTarget::MainWindow);
        assert_eq!(classify((90, 500), main, &[], 24), DropTarget::MainWindow, "外縁から 24px 以内は並び替え扱い");
        assert_eq!(classify((70, 500), main, &[], 24), DropTarget::NewWindow);
        assert_eq!(classify((1200, 900), main, &[], 24), DropTarget::NewWindow);
    }

    #[test]
    fn detached_window_wins_over_main() {
        let main = r(0, 0, 1000, 800);
        let wins = [(3, r(900, 100, 1400, 600)), (5, r(1500, 0, 1900, 400))];
        assert_eq!(classify((950, 200), main, &wins, 24), DropTarget::Detached(3));
        assert_eq!(classify((1600, 100), main, &wins, 24), DropTarget::Detached(5));
        assert_eq!(classify((1450, 700), main, &wins, 24), DropTarget::NewWindow);
    }
}
