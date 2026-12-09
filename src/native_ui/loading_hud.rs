//! 通信読み込みの進捗ゲージ＋数値 HUD（クリックで非表示／ホバーで薄く再表示／ドラッグ移動）。
//!
//! ゲーム起動・遷移・データダウンロード中の「40 / 100」のような読み込み進捗と、
//! 通信が止まって固まっている状態（フリーズ見分け）を視覚的に区別する。

use std::any::Any;
use std::time::Instant;

use serde_json::json;
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use super::layout::Rect;
use super::theme;
use super::{Ui, View};
use crate::watch::LoadProgress;

pub const W: f32 = 272.0;
pub const H: f32 = 40.0;

pub const ALPHA_NORMAL: u8 = 232;
pub const ALPHA_PEEK: u8 = 108;
pub const ALPHA_HIDDEN: u8 = 0;

pub struct LoadingHud {
    pub progress: Option<LoadProgress>,
    pulse_at: Instant,
    dismissed: bool,
    wait_leave: bool,
    peeking: bool,
    drag_origin: Option<(i32, i32, i32, i32)>,
    pub(crate) dragging: bool,
    last_drag_dip: Option<(i32, i32)>,
}

impl Default for LoadingHud {
    fn default() -> Self {
        LoadingHud {
            progress: None,
            pulse_at: Instant::now(),
            dismissed: false,
            wait_leave: false,
            peeking: false,
            drag_origin: None,
            dragging: false,
            last_drag_dip: None,
        }
    }
}

impl LoadingHud {
    pub fn reset_dismissed(&mut self) {
        self.dismissed = false;
        self.wait_leave = false;
        self.peeking = false;
    }

    pub fn on_click_toggle(&mut self) {
        if self.dismissed {
            self.reset_dismissed();
        } else {
            self.dismissed = true;
            self.wait_leave = true;
            self.peeking = false;
        }
    }

    /// 非表示状態とマウス位置から `(不透明度, クリック透過するか)` を決める
    pub fn step_visibility(&mut self, in_rect: bool) -> (u8, bool) {
        if !self.dismissed {
            self.peeking = false;
            return (ALPHA_NORMAL, false);
        }
        if self.wait_leave {
            if !in_rect {
                self.wait_leave = false;
            }
            self.peeking = false;
            return (ALPHA_HIDDEN, true);
        }
        if in_rect || self.dragging {
            self.peeking = true;
            (ALPHA_PEEK, false)
        } else {
            self.peeking = false;
            (ALPHA_HIDDEN, true)
        }
    }
}

fn fmt_kb(kb: u32) -> String {
    if kb >= 1024 {
        format!("{:.1} MB", kb as f64 / 1024.0)
    } else {
        format!("{kb} KB")
    }
}

/// 状態ラベル・右側の数値テキスト・進捗割合（`None` はサイズ不明の単一通信＝不確定バー）を返す。
pub fn format_hud(p: &LoadProgress) -> (&'static str, String, Option<f32>) {
    if p.active == 0 {
        let size = if p.loaded_kb >= 256 { format!(" · {}", fmt_kb(p.loaded_kb)) } else { String::new() };
        return ("読込完了", format!("{} / {}{size}", p.done, p.total.max(p.done)), Some(1.0));
    }

    let ratio = if p.total > 1 {
        Some((p.done as f32 / p.total as f32).clamp(0.04, 0.99))
    } else if p.expected_kb >= 64 {
        Some((p.loaded_kb as f32 / p.expected_kb as f32).clamp(0.04, 0.99))
    } else {
        None
    };

    let detail = if p.total > 1 {
        let size = if p.loaded_kb >= 1024 { format!(" · {}", fmt_kb(p.loaded_kb)) } else { String::new() };
        if p.idle_secs >= 6 {
            format!("{} / {} · {}秒", p.done, p.total, p.idle_secs)
        } else {
            format!("{} / {}{size}", p.done, p.total)
        }
    } else if p.expected_kb >= 64 {
        let pct = ((p.loaded_kb as u64 * 100) / p.expected_kb.max(1) as u64).min(99);
        format!("{} / {} ({pct}%)", fmt_kb(p.loaded_kb), fmt_kb(p.expected_kb))
    } else if p.loaded_kb >= 128 {
        format!("{} / {} · {}", p.done, p.total, fmt_kb(p.loaded_kb))
    } else if p.longest_secs >= 1 {
        format!("{} / {} · {}秒", p.done, p.total, p.longest_secs)
    } else {
        format!("{} / {}", p.done, p.total)
    };

    let tag = if p.idle_secs >= 15 {
        "通信停滞 · F5読直"
    } else if p.idle_secs >= 6 {
        "応答待ち"
    } else {
        "読込中"
    };
    (tag, detail, ratio)
}

impl View for LoadingHud {
    fn timer_ms(&self) -> u32 {
        if self.progress.is_some() { 80 } else { 0 }
    }

    fn frame(&mut self, ui: &mut Ui) {
        let Some(p) = self.progress else {
            self.drag_origin = None;
            self.dragging = false;
            self.last_drag_dip = None;
            ui.close = true;
            return;
        };

        let in_rect = crate::native_host::loading_hud_cursor_inside();
        let (alpha, passthrough) = self.step_visibility(in_rect);
        crate::native_host::loading_hud_set_visual(alpha, passthrough);
        if alpha == ALPHA_HIDDEN {
            self.drag_origin = None;
            self.dragging = false;
            return;
        }

        let full = ui.full();
        if ui.hover(full) {
            ui.set_hand();
        }
        ui.tip(full, if self.peeking { "クリックで再表示・ドラッグで移動" } else { "ドラッグで移動・クリックで隠す" });

        if ui.pressed_in(full) {
            let mut pt = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut pt);
            }
            if let Some((wx, wy)) = crate::native_host::loading_hud_window_origin() {
                self.drag_origin = Some((pt.x, pt.y, wx, wy));
                self.dragging = false;
                self.last_drag_dip = None;
            }
        }
        if ui.mouse_down() {
            if let Some((sx, sy, wx, wy)) = self.drag_origin {
                let mut pt = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut pt);
                }
                if !self.dragging && ((pt.x - sx).abs() + (pt.y - sy).abs() > 5) {
                    self.dragging = true;
                }
                if self.dragging {
                    self.last_drag_dip = crate::native_host::loading_hud_drag_to(wx + (pt.x - sx), wy + (pt.y - sy));
                }
            }
        } else if self.drag_origin.take().is_some() && self.dragging {
            self.dragging = false;
            let _ = ui.clicked(full);
            if let Some((dx, dy)) = self.last_drag_dip.take() {
                ui.send(json!({ "t": "loading_hud_pos", "x": dx, "y": dy }));
            }
        }

        if !self.dragging && ui.clicked(full) {
            self.on_click_toggle();
            let (a2, p2) = self.step_visibility(in_rect);
            crate::native_host::loading_hud_set_visual(a2, p2);
            if a2 == ALPHA_HIDDEN {
                return;
            }
        }

        let (bg, border, accent, txt_col) = if p.active == 0 {
            (theme::hex(0x0F221A), theme::hex(0x22C55E), theme::hex(0x22C55E), theme::hex(0xA7F3D0))
        } else if p.idle_secs >= 15 {
            (theme::hex(0x261216), theme::hex(0xEF4444), theme::hex(0xEF4444), theme::hex(0xFECACA))
        } else if p.idle_secs >= 6 {
            (theme::hex(0x241D0F), theme::hex(0xF59E0B), theme::hex(0xF59E0B), theme::hex(0xFDE68A))
        } else {
            (theme::hex(0x0F1724), theme::hex(0x38BDF8), theme::hex(0x38BDF8), theme::TEXT)
        };

        let box_r = full.pad(1.0, 1.0);
        ui.round(box_r, 8.0, bg);
        ui.stroke(box_r, 8.0, border, 1.4);

        let phase = (self.pulse_at.elapsed().as_millis() % 1200) as f32 / 1200.0;
        let pulse_on = p.active == 0 || p.idle_secs >= 15 || phase < 0.65;
        let dot_col = if pulse_on { accent } else { theme::hexa(0x94A3B8, 0.35) };
        ui.round(Rect::new(11.0, 11.0, 8.0, 8.0), 4.0, dot_col);

        let (tag, detail, ratio) = format_hud(&p);
        let tw = (full.w - 30.0).max(40.0);
        ui.text(Rect::new(24.0, 5.0, tw * 0.48, 20.0), tag, theme::FS_SMALL + 0.5, txt_col, true, 0);
        ui.text(Rect::new(24.0, 5.0, tw, 20.0), &detail, theme::FS_SMALL + 0.5, theme::TEXT, true, 2);

        let track = Rect::new(10.0, full.h - 11.0, full.w - 20.0, 5.0);
        ui.round(track, 2.5, theme::hex(0x1E293B));
        match ratio {
            Some(r) => {
                let fw = (track.w * r.clamp(0.0, 1.0)).max(4.0);
                ui.round(Rect::new(track.x, track.y, fw, track.h), 2.5, accent);
                if p.active > 0 && p.idle_secs < 6 && fw > 20.0 {
                    let sx = track.x + (fw - 16.0).max(0.0) * phase;
                    ui.round(Rect::new(sx, track.y, 16.0_f32.min(fw), track.h), 2.5, theme::hexa(0xFFFFFF, 0.45));
                }
            }
            None => {
                let sw = (track.w * 0.28).max(24.0);
                let sx = track.x + (track.w - sw) * phase;
                ui.round(Rect::new(sx, track.y, sw, track.h), 2.5, accent);
            }
        }
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_active_waiting_stalled_and_done() {
        let p = LoadProgress { done: 40, total: 100, active: 12, loaded_kb: 512, ..Default::default() };
        let (tag, detail, ratio) = format_hud(&p);
        assert_eq!(tag, "読込中");
        assert_eq!(detail, "40 / 100");
        assert!(ratio.unwrap() > 0.39 && ratio.unwrap() < 0.41);

        let wait = LoadProgress { done: 40, total: 100, active: 2, idle_secs: 8, ..Default::default() };
        assert_eq!(format_hud(&wait).0, "応答待ち");
        assert!(format_hud(&wait).1.contains("8秒"));

        let stalled = LoadProgress { done: 40, total: 100, active: 1, idle_secs: 16, ..Default::default() };
        assert!(format_hud(&stalled).0.contains("通信停滞"));

        let done = LoadProgress { done: 100, total: 100, active: 0, loaded_kb: 2048, ..Default::default() };
        let (d_tag, d_detail, d_ratio) = format_hud(&done);
        assert_eq!(d_tag, "読込完了");
        assert!(d_detail.starts_with("100 / 100"));
        assert_eq!(d_ratio, Some(1.0));
    }

    #[test]
    fn dismiss_and_hover_peek_transitions() {
        let mut h = LoadingHud::default();
        assert_eq!(h.step_visibility(false), (ALPHA_NORMAL, false));
        h.on_click_toggle();
        assert_eq!(h.step_visibility(true), (ALPHA_HIDDEN, true));
        assert_eq!(h.step_visibility(false), (ALPHA_HIDDEN, true));
        assert_eq!(h.step_visibility(true), (ALPHA_PEEK, false));
        assert_eq!(h.step_visibility(false), (ALPHA_HIDDEN, true));
        assert_eq!(h.step_visibility(true), (ALPHA_PEEK, false));
        h.on_click_toggle();
        assert_eq!(h.step_visibility(true), (ALPHA_NORMAL, false));
    }
}
