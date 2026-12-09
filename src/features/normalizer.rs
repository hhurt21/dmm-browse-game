//! #8 タイトル間の音量差の自動補正（オートノーマライザー）。
//!
//! 音声はすべてのゲームで 1 つの音声プロセスにまとまるため、Windows（WASAPI）の音量メーターではゲームを
//! 見分けられない。そこで既存の「ゲーム別音量」の仕組み（各ページの AudioContext に入れている音量ノード）に
//! 読むだけの音量計（AnalyserNode）を付け、ゲームごとの音の大きさ（RMS）を受け取る。
//! うるさいゲームだけを少しずつ下げる（上げはしない＝ユーザーの音量設定を超えない）。

use std::collections::HashMap;

/// 目安の音量（RMS）。これより大きいゲームを下げる
pub const TARGET_RMS: f32 = 0.08;
/// これより小さい音は「無音」として平均に入れない
pub const SILENCE_RMS: f32 = 0.004;
pub const MIN_GAIN: f32 = 0.25;
/// 1 回（約 1 秒）で動かす最大量。急に音量が変わらないように
pub const MAX_STEP: f32 = 0.04;

#[derive(Debug, Default)]
pub struct Normalizer {
    ema: HashMap<usize, f32>,
    gain: HashMap<usize, f32>,
}

impl Normalizer {
    /// ページから届いた音の大きさ（自動補正をかける前の値）を足し込み、新しい補正値を返す
    pub fn feed(&mut self, sid: usize, raw_rms: f32) -> f32 {
        if raw_rms.is_finite() && raw_rms > SILENCE_RMS {
            let e = self.ema.entry(sid).or_insert(raw_rms);
            *e = *e * 0.85 + raw_rms * 0.15;
        }
        let want = match self.ema.get(&sid) {
            Some(e) if *e > 0.0 => (TARGET_RMS / e).clamp(MIN_GAIN, 1.0),
            _ => 1.0,
        };
        let g = self.gain.entry(sid).or_insert(1.0);
        let diff = (want - *g).clamp(-MAX_STEP, MAX_STEP);
        *g += diff;
        *g
    }

    pub fn gain(&self, sid: usize) -> f32 {
        self.gain.get(&sid).copied().unwrap_or(1.0)
    }

    pub fn forget(&mut self, live: &[usize]) {
        self.ema.retain(|k, _| live.contains(k));
        self.gain.retain(|k, _| live.contains(k));
    }

    pub fn reset(&mut self) {
        self.ema.clear();
        self.gain.clear();
    }
}

thread_local! {
    static SHARED: std::cell::RefCell<Normalizer> = std::cell::RefCell::new(Normalizer::default());
}

/// UI スレッド共有の補正器（ページからの音量報告を足し込み、補正値を返す）
pub fn feed_shared(sid: usize, raw_rms: f32) -> f32 {
    SHARED.with(|n| n.borrow_mut().feed(sid, raw_rms))
}

/// 画面同期で使う、そのゲームの補正値（OFF のときは常に 1.0）
pub fn shared_gain(sid: usize, enabled: bool) -> f32 {
    if !enabled {
        return 1.0;
    }
    SHARED.with(|n| n.borrow().gain(sid))
}

pub fn shared_forget(live: &[usize]) {
    SHARED.with(|n| n.borrow_mut().forget(live));
}

pub fn shared_reset() {
    SHARED.with(|n| n.borrow_mut().reset());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loud_game_is_lowered_slowly_quiet_game_untouched() {
        let mut n = Normalizer::default();
        let first = n.feed(1, 0.32);
        assert!((1.0 - MAX_STEP - 1e-6..1.0).contains(&first), "急に下げない");
        let mut g = first;
        for _ in 0..100 {
            g = n.feed(1, 0.32);
        }
        assert!((g - 0.25).abs() < 0.02, "4 倍うるさいゲームは約 1/4 へ: {g}");
        for _ in 0..50 {
            n.feed(2, 0.05);
        }
        assert_eq!(n.gain(2), 1.0, "小さいゲームは上げない");
        n.feed(3, 0.0);
        assert_eq!(n.gain(3), 1.0, "無音は平均に入れない");
    }

    #[test]
    fn forget_drops_closed_sessions() {
        let mut n = Normalizer::default();
        n.feed(1, 0.3);
        n.feed(2, 0.3);
        n.forget(&[2]);
        assert_eq!(n.gain(1), 1.0);
        assert!(n.gain(2) < 1.0);
    }
}
