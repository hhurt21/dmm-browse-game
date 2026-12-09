//! v1.6.0（②）GPU が重いときだけ外部シェーダーを半精度（FP16）にする
//! 見回り（2 秒ごと）で GPU 時間を見て、続けて重ければ FP16 に切り替える。
//! 切り替えのたびにシェーダーを作り直すので、行ったり来たりはしない（戻すのは外部シェーダーを変えたときか、機能を切ったとき）

use std::sync::atomic::{AtomicBool, Ordering};

static ON: AtomicBool = AtomicBool::new(false);

/// 自動で FP16 にしているか
pub fn active() -> bool {
    ON.load(Ordering::Relaxed)
}

pub fn reset() {
    ON.store(false, Ordering::Relaxed);
}

/// 何回続けて重ければ切り替えるか（2 秒ごと × 3 = 6 秒）
const NEED: u32 = 3;
/// 1 フレームの GPU 時間がこれを超えたら重い（60 fps の 1 フレーム 16.7 ms より少し手前）
pub const HEAVY_MS: f32 = 16.0;

#[derive(Default)]
pub struct Adaptive {
    over: u32,
}

impl Adaptive {
    /// 見回り 1 回。FP16 に切り替えたときだけ true
    pub fn tick(&mut self, enabled: bool, gpu_ms: Option<f32>) -> bool {
        if !enabled {
            self.over = 0;
            if active() {
                reset();
            }
            return false;
        }
        if active() {
            return false;
        }
        match gpu_ms {
            Some(ms) if ms > HEAVY_MS => self.over += 1,
            _ => self.over = 0,
        }
        if self.over >= NEED {
            self.over = 0;
            ON.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_after_three_heavy_ticks_and_stays() {
        reset();
        let mut a = Adaptive::default();
        assert!(!a.tick(true, Some(27.0)));
        assert!(!a.tick(true, Some(27.0)));
        assert!(!a.tick(true, Some(10.0))); // 途中で軽くなったら数え直し
        assert!(!a.tick(true, Some(27.0)));
        assert!(!a.tick(true, Some(27.0)));
        assert!(a.tick(true, Some(27.0)));
        assert!(active());
        assert!(!a.tick(true, Some(5.0))); // 軽くなっても戻さない
        assert!(active());
        assert!(!a.tick(false, None)); // 機能を切ると戻る
        assert!(!active());
    }
}
