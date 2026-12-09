//! Phase 1：音量ミキサー（独立ポップアップ・外側クリック／Esc で閉じる）。
//! 全ゲームの音は 1 つの音声プロセスにまとまるため、ゲーム別の音量は既存の「ゲーム別音量」（ページの音量ノード）を、
//! 全体はアプリ全体の音量を動かす。音量差の自動補正（下げるだけ）の ON/OFF と、今の補正量も出す。

use std::any::Any;

use serde_json::{json, Value};

use super::layout::Rect;
use super::theme;
use super::widgets::Btn;
use super::{Action, Ui, View};

#[derive(Default)]
pub struct Mixer {
    /// { volume, muted, mute_inactive_games, normalizer, games:[{sid,name,volume,muted,gain}] }
    pub data: Value,
}

pub const W: f32 = 320.0;

impl Mixer {
    pub fn height_for(&self) -> f32 {
        let n = self.data["games"].as_array().map(|a| a.len()).unwrap_or(0) as f32;
        200.0 + n * 58.0
    }
}

impl View for Mixer {
    fn hide_on_deactivate(&self) -> bool {
        true
    }

    fn on_close(&mut self, _out: &mut Vec<Action>) -> bool {
        true
    }

    fn frame(&mut self, ui: &mut Ui) {
        let full = ui.full();
        ui.panel(full);
        let d = self.data.clone();
        let mut y = 10.0;
        let x = 14.0;
        let w = full.w - 28.0;
        ui.text(Rect::new(x, y, w, 22.0), "🔊 音量ミキサー", theme::FS_MID, theme::TEXT, true, 0);
        y += 28.0;
        let vol = d["volume"].as_f64().unwrap_or(100.0);
        ui.text(Rect::new(x, y, 120.0, 22.0), &format!("全体 {:.0}%", vol), theme::FS, theme::SUB, true, 0);
        let muted = d["muted"].as_bool() == Some(true);
        if ui.button(Rect::new(x + w - 96.0, y, 96.0, 24.0), if muted { "🔇 消音中" } else { "🔊 音あり" }, if muted { Btn::Danger } else { Btn::Normal }) {
            ui.send_kv("display", "muted", json!(!muted));
        }
        y += 28.0;
        let s = ui.slider(0x4D49_0001, Rect::new(x, y, w, 22.0), vol, 0.0, 100.0, 5.0);
        if let Some(v) = s.committed {
            ui.send_kv("display", "volume", json!(v as u64));
        }
        y += 30.0;
        let only = d["mute_inactive_games"].as_bool() == Some(true);
        let (c, h) = ui.check(x, y, w, "選んでいるゲームの音だけ鳴らす", only, None);
        if c {
            ui.send_kv("display", "mute_inactive_games", json!(!only));
        }
        y += h + 2.0;
        let norm = d["normalizer"].as_bool() == Some(true);
        let (c, h) = ui.check(x, y, w, "音量差を自動で補正（うるさいゲームだけ下げる）", norm, None);
        if c {
            ui.send_kv("v08_set", "audio_normalizer_enabled", json!(!norm));
        }
        y += h + 6.0;
        ui.hline(x, y, w, theme::BORDER);
        y += 8.0;
        let games = d["games"].as_array().cloned().unwrap_or_default();
        if games.is_empty() {
            ui.text(Rect::new(x, y, w, 22.0), "起動中のゲームはありません", theme::FS, theme::SUB, false, 0);
        }
        for g in games {
            let sid = g["sid"].as_u64().unwrap_or(0);
            let name = g["name"].as_str().unwrap_or("");
            let gv = g["volume"].as_f64().unwrap_or(100.0);
            let gm = g["muted"].as_bool() == Some(true);
            let gain = g["gain"].as_f64().unwrap_or(1.0);
            let extra = if norm && gain < 0.99 { format!("（自動補正 {:.0}%）", gain * 100.0) } else { String::new() };
            ui.text(Rect::new(x, y, w - 80.0, 20.0), &format!("{name} {:.0}%{extra}", gv), theme::FS, theme::TEXT, false, 0);
            if ui.button_sz(Rect::new(x + w - 74.0, y - 1.0, 74.0, 22.0), if gm { "🔇 消音" } else { "🔊 音" }, if gm { Btn::Danger } else { Btn::Normal }, theme::FS_SMALL) {
                ui.send_kv("mv_toggle_session_mute", "sid", json!(sid));
            }
            y += 24.0;
            let s = ui.slider(0x4D49_1000 + sid, Rect::new(x, y, w, 22.0), gv, 0.0, 100.0, 5.0);
            if let Some(v) = s.committed {
                ui.send(json!({ "t": "mv_session_volume", "sid": sid, "volume": v as u64 }));
            }
            y += 34.0;
        }
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}
