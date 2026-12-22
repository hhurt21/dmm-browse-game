//! Phase 1：音量ミキサー（独立ポップアップ・外側クリック／Esc で閉じる）。
//! 全ゲームの音は 1 つの音声プロセスにまとまるため、ゲーム別の音量は既存の「ゲーム別音量」（ページの音量ノード）を、
//! 全体はアプリ全体の音量を動かす。音量差の自動補正（下げるだけ）の ON/OFF と、今の補正量も出す。

use std::any::Any;

use serde_json::Value;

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

#[cfg(test)]
mod tests {
    use super::*;

    /// 音量のつまみ：押す→動かす→離す、で新しい音量が 1 回だけ送られる（窓は画面の外・前に出さない）
    #[test]
    fn dragging_the_slider_sends_the_new_volume() {
        use crate::native_ui::{create_owned, set_bounds_px, set_sink, with_view};
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::Graphics::Gdi::UpdateWindow;
        use windows::Win32::UI::WindowsAndMessaging::{DestroyWindow, SendMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP};
        let got = std::rc::Rc::new(std::cell::RefCell::new(Vec::<Value>::new()));
        let g = got.clone();
        set_sink(move |a| g.borrow_mut().push(a.msg));
        let h = create_owned(0, WS_POPUP, WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, (0, 0, 10, 10), "volume-test", Box::new(Mixer::default()));
        assert_ne!(h, 0);
        set_bounds_px(h, -9000, 0, 600, 400, true);
        with_view::<Mixer, _>(h, |m| m.data = json!({ "volume": 100, "muted": false }));
        let hw = HWND(h as *mut _);
        let sc = (unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hw) } as f32 / 96.0).max(0.5);
        let at = |x: f32| LPARAM((((77.0 * sc) as isize) << 16) | (x * sc) as isize);
        let w = 600.0 / sc - 28.0;
        unsafe {
            let _ = UpdateWindow(hw);
            for (m, x) in [(WM_MOUSEMOVE, 14.0 + w), (WM_LBUTTONDOWN, 14.0 + w - 2.0), (WM_MOUSEMOVE, 14.0 + w * 0.7), (WM_MOUSEMOVE, 14.0 + w * 0.3), (WM_LBUTTONUP, 14.0 + w * 0.3)] {
                SendMessageW(hw, m, Some(WPARAM(0)), Some(at(x)));
                let _ = UpdateWindow(hw);
            }
            let _ = DestroyWindow(hw);
        }
        assert_eq!(*got.borrow(), vec![json!({ "t": "display", "volume": 30 })]);
    }
}
