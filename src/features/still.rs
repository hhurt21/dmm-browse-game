//! v1.6.0（③）全体管理ビューのタイルの「静止」と「大きな変化」を枠で知らせる
//! 6 秒ごとにゲーム画面全体の平均色を測り（音・中身には触れない）、
//! ほぼ変わらないまま 30 秒続いたら「静止」（黄色の枠）、静止のあと大きく変わったら「変化」（赤い枠を 3 秒）

use std::collections::HashSet;
use std::sync::Mutex;

/// 測るときの印（アラートのルール番号の代わりに使う）
pub const PROBE_RULE: usize = usize::MAX;
/// これより小さい色の差は「変わっていない」
const SAME: f32 = 0.004;
/// 静止のあと、これより大きい差なら「大きく変わった」
const BIG: f32 = 0.06;
/// 何回続けて変わらなければ静止か（6 秒 × 5 = 30 秒）
const STILL_N: u32 = 5;

static STILL: Mutex<Option<HashSet<usize>>> = Mutex::new(None);

pub fn is_still(sid: usize) -> bool {
    STILL.lock().ok().and_then(|g| g.as_ref().map(|s| s.contains(&sid))).unwrap_or(false)
}

fn set_still(sid: usize, on: bool) {
    if let Ok(mut g) = STILL.lock() {
        let s = g.get_or_insert_with(HashSet::new);
        if on {
            s.insert(sid);
        } else {
            s.remove(&sid);
        }
    }
}

pub fn clear(sid: usize) {
    set_still(sid, false);
}

#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    None,
    /// 静止になった
    Still,
    /// 静止のあと大きく変わった
    Moved,
    /// 静止のあと少し動いた（枠を戻すだけ）
    Resumed,
}

#[derive(Debug, Default, Clone)]
pub struct StillWatch {
    last: Option<[f32; 3]>,
    same_n: u32,
    still: bool,
}

impl StillWatch {
    pub fn feed(&mut self, rgb: [f32; 3]) -> Change {
        let d = self.last.map(|l| super::alerts::color_distance(l, rgb));
        self.last = Some(rgb);
        let Some(d) = d else { return Change::None };
        if d < SAME {
            self.same_n += 1;
            if !self.still && self.same_n >= STILL_N {
                self.still = true;
                return Change::Still;
            }
            return Change::None;
        }
        self.same_n = 0;
        if self.still {
            self.still = false;
            return if d > BIG { Change::Moved } else { Change::Resumed };
        }
        Change::None
    }

    pub fn is_still(&self) -> bool {
        self.still
    }
}

/// 測った色を入れて、静止の表を直す。枠を描き直す必要があれば Change を返す
pub fn feed(w: &mut StillWatch, sid: usize, rgb: [f32; 3]) -> Change {
    let c = w.feed(rgb);
    set_still(sid, w.is_still());
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn still_after_30s_then_big_change() {
        let mut w = StillWatch::default();
        let a = [0.3, 0.3, 0.3];
        assert_eq!(w.feed(a), Change::None);
        for _ in 0..4 {
            assert_eq!(w.feed(a), Change::None);
        }
        assert_eq!(w.feed(a), Change::Still);
        assert_eq!(w.feed(a), Change::None);
        assert_eq!(w.feed([0.8, 0.8, 0.8]), Change::Moved);
        assert!(!w.is_still());
    }

    #[test]
    fn small_motion_resets() {
        let mut w = StillWatch::default();
        let a = [0.3, 0.3, 0.3];
        w.feed(a);
        for _ in 0..5 {
            w.feed(a);
        }
        assert!(w.is_still());
        assert_eq!(w.feed([0.31, 0.3, 0.3]), Change::Resumed);
        // 動いているあいだは静止にならない
        let mut x = 0.3;
        for _ in 0..10 {
            x += 0.02;
            assert_eq!(w.feed([x, 0.3, 0.3]), Change::None);
        }
    }
}
