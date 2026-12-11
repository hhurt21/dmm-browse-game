//! #3 録画・スクショ用プライバシーマスク。
//!
//! ゲームごとに「隠したい範囲」（プレイヤー名・ID・石の数など）を、ゲーム画面に対する割合（0〜1）で覚え、
//! スクショ・GIF・動画にだけモザイクを掛ける。プレイ画面そのものには出さない。
//! 動画は録画の色変換シェーダー（bgra_to_nv12.hlsl）でモザイクを掛ける。

use std::sync::Mutex;

use serde_json::{json, Value};

pub const MAX_MASKS_PER_GAME: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct PrivacyMask {
    /// GameEntry::key()（"host:id"）
    pub game_key: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub label: String,
}

impl PrivacyMask {
    pub fn from_json(v: &Value) -> Option<Self> {
        let key = v["game_key"].as_str()?.trim().to_string();
        if key.is_empty() {
            return None;
        }
        let f = |k: &str| v[k].as_f64().map(|n| n as f32);
        let (x, y, w, h) = (f("x")?, f("y")?, f("w")?, f("h")?);
        let m = PrivacyMask {
            game_key: key,
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
            w: w.clamp(0.0, 1.0),
            h: h.clamp(0.0, 1.0),
            label: v["label"].as_str().unwrap_or("").chars().take(40).collect(),
        };
        (m.w >= 0.005 && m.h >= 0.005).then_some(m)
    }

    pub fn to_value(&self) -> Value {
        json!({ "game_key": self.game_key, "x": self.x, "y": self.y, "w": self.w, "h": self.h, "label": self.label })
    }

    pub fn rect(&self) -> [f32; 4] {
        [self.x, self.y, (self.x + self.w).min(1.0), (self.y + self.h).min(1.0)]
    }
}

pub fn masks_for(all: &[PrivacyMask], game_key: &str) -> Vec<[f32; 4]> {
    all.iter().filter(|m| m.game_key == game_key).take(MAX_MASKS_PER_GAME).map(|m| m.rect()).collect()
}

/// RGB（幅×高さ×3）の指定範囲をモザイクにする。ブロックは短辺の 1/40（最小 8px）
pub fn apply_rgb(w: u32, h: u32, rgb: &mut [u8], rects: &[[f32; 4]]) {
    if rects.is_empty() || w == 0 || h == 0 || rgb.len() < (w * h * 3) as usize {
        return;
    }
    let block = (w.min(h) / 40).max(8);
    for r in rects {
        let x0 = ((r[0] * w as f32).floor() as u32).min(w);
        let y0 = ((r[1] * h as f32).floor() as u32).min(h);
        let x1 = ((r[2] * w as f32).ceil() as u32).min(w);
        let y1 = ((r[3] * h as f32).ceil() as u32).min(h);
        let mut by = y0;
        while by < y1 {
            let bh = block.min(y1 - by);
            let mut bx = x0;
            while bx < x1 {
                let bw = block.min(x1 - bx);
                let mut sum = [0u64; 3];
                for yy in by..by + bh {
                    for xx in bx..bx + bw {
                        let i = ((yy * w + xx) * 3) as usize;
                        sum[0] += rgb[i] as u64;
                        sum[1] += rgb[i + 1] as u64;
                        sum[2] += rgb[i + 2] as u64;
                    }
                }
                let n = (bw * bh) as u64;
                if n == 0 {
                    bx += bw;
                    continue;
                }
                let avg = [(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8];
                for yy in by..by + bh {
                    for xx in bx..bx + bw {
                        let i = ((yy * w + xx) * 3) as usize;
                        rgb[i..i + 3].copy_from_slice(&avg);
                    }
                }
                bx += bw;
            }
            by += bh;
        }
    }
}

/// 録画中のゲームのマスク（録画スレッドが毎フレーム読む）
static RECORDING_MASKS: Mutex<Vec<[f32; 4]>> = Mutex::new(Vec::new());

pub fn set_recording_masks(rects: Vec<[f32; 4]>) {
    if let Ok(mut g) = RECORDING_MASKS.lock() {
        *g = rects;
    }
}

pub fn recording_masks() -> Vec<[f32; 4]> {
    RECORDING_MASKS.lock().map(|g| g.clone()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_json_is_clamped_and_filtered() {
        let m = PrivacyMask::from_json(&json!({"game_key":"h:aigis","x":-1,"y":0.1,"w":0.3,"h":2,"label":"ID"})).unwrap();
        assert_eq!((m.x, m.h), (0.0, 1.0));
        assert!(PrivacyMask::from_json(&json!({"game_key":"","x":0,"y":0,"w":0.1,"h":0.1})).is_none());
        assert!(PrivacyMask::from_json(&json!({"game_key":"k","x":0,"y":0,"w":0.001,"h":0.1})).is_none());
        assert_eq!(PrivacyMask::from_json(&m.to_value()), Some(m));
    }

    #[test]
    fn mosaic_changes_only_inside_rect() {
        let (w, h) = (64u32, 64u32);
        let mut rgb: Vec<u8> = (0..w * h * 3).map(|i| (i % 251) as u8).collect();
        let orig = rgb.clone();
        apply_rgb(w, h, &mut rgb, &[[0.0, 0.0, 0.5, 0.5]]);
        // 範囲の外（右下）はそのまま
        let i = ((60 * w + 60) * 3) as usize;
        assert_eq!(rgb[i..i + 3], orig[i..i + 3]);
        // 範囲の中は 8px ブロックで同じ色になる
        let a = ((w + 1) * 3) as usize;
        let b = ((6 * w + 6) * 3) as usize;
        assert_eq!(rgb[a..a + 3], rgb[b..b + 3]);
        assert_ne!(rgb[..((w * 3) as usize)], orig[..((w * 3) as usize)]);
    }

    #[test]
    fn per_game_limit() {
        let all: Vec<PrivacyMask> = (0..12)
            .map(|i| PrivacyMask { game_key: "k".into(), x: 0.0, y: i as f32 * 0.05, w: 0.1, h: 0.04, label: String::new() })
            .collect();
        assert_eq!(masks_for(&all, "k").len(), MAX_MASKS_PER_GAME);
        assert!(masks_for(&all, "other").is_empty());
    }
}
