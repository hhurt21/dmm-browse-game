//! Phase 1：トースト通知（右上に最大 3 件・フォーカスを奪わない）と、ドラッグ中の画面上部の案内バナー。

use std::any::Any;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::layout::Rect;
use super::theme;
use super::widgets::Btn;
use super::{Ui, View};

pub struct Item {
    pub text: String,
    pub actions: Vec<(String, Value)>,
    pub until: Instant,
    pub warn: bool,
}

#[derive(Default)]
pub struct Toasts {
    pub items: Vec<Item>,
}

pub const W: f32 = 380.0;

impl Toasts {
    #[cfg(test)]
    pub fn push(&mut self, text: &str, action: Option<(String, Value)>, ms: u64, warn: bool) {
        self.push_multi(text, action.into_iter().collect(), ms, warn);
    }


    pub fn push_multi(&mut self, text: &str, actions: Vec<(String, Value)>, ms: u64, warn: bool) {
        self.items.retain(|i| i.text != text);
        self.items.push(Item { text: text.to_string(), actions, until: Instant::now() + Duration::from_millis(ms.max(1500)), warn });
        while self.items.len() > 3 {
            self.items.remove(0);
        }
    }

    /// 1 件あたりの高さ（文字幅から）。窓の大きさを決めるのに使う
    pub fn height_hint(&self) -> f32 {
        self.items.iter().map(|i| 46.0 + (i.text.chars().count() as f32 / 26.0).ceil() * 18.0 + if i.actions.is_empty() { 0.0 } else { 30.0 }).sum::<f32>()
            + 8.0
    }

    pub fn alive(&mut self) -> bool {
        let now = Instant::now();
        self.items.retain(|i| i.until > now);
        !self.items.is_empty()
    }
}

impl View for Toasts {
    fn timer_ms(&self) -> u32 {
        if self.items.is_empty() { 0 } else { 500 }
    }

    fn frame(&mut self, ui: &mut Ui) {
        if !self.alive() {
            ui.close = true;
            return;
        }
        let full = ui.full();
        let mut y = 4.0;
        let mut remove = None;
        for (i, it) in self.items.iter().enumerate() {
            let tw = full.w - 28.0;
            let th = ui.measure_wrap(&it.text, theme::FS, true, tw);
            let h = th + 34.0 + if it.actions.is_empty() { 0.0 } else { 30.0 };
            let r = Rect::new(4.0, y, full.w - 8.0, h);
            ui.round(r, 10.0, if it.warn { theme::hex(0x2D2211) } else { theme::hex(0x1F2A42) });
            ui.stroke(r, 10.0, if it.warn { theme::hex(0xF0B13B) } else { theme::hex(0x7EA4FF) }, 2.0);
            ui.text_wrap(r.x + 12.0, r.y + 10.0, tw, &it.text, theme::FS, theme::TEXT, true);
            let mut by = r.y + 12.0 + th;
            if !it.actions.is_empty() {
                let mut bx = r.x + 12.0;
                for (label, msg) in &it.actions {
                    let bw = ui.btn_w(label, theme::FS);
                    if ui.button(Rect::new(bx, by, bw, 26.0), label, Btn::Primary) {
                        ui.send(msg.clone());
                        remove = Some(i);
                    }
                    bx += bw + 6.0;
                }
                by += 30.0;
            }
            ui.text(Rect::new(r.x + 12.0, by, tw, 16.0), "（クリックで閉じる）", theme::FS_SMALL, theme::hex(0xBFD2FF), false, 0);
            if remove.is_none() && ui.clicked(r) {
                remove = Some(i);
            }
            y += h + 6.0;
        }
        if let Some(i) = remove {
            self.items.remove(i);
            ui.redraw = true;
        }
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

/// ドラッグ中の行き先の案内（「離すと分離します」など）
#[derive(Default)]
pub struct Banner {
    pub text: String,
}

impl View for Banner {
    fn frame(&mut self, ui: &mut Ui) {
        let full = ui.full();
        ui.round(full, 10.0, theme::hex(0x14285A));
        ui.stroke(full, 10.0, theme::hex(0x8FB3FF), 2.0);
        let t = self.text.clone();
        ui.text(full.pad(12.0, 0.0), &t, theme::FS_MID, theme::hex(0xFFFFFF), true, 1);
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

pub fn hint_text(kind: &str) -> Option<&'static str> {
    match kind {
        "detach" => Some("⬈ ここで離すと別ウィンドウへ分離します（読み直しなし）"),
        "merge" => Some("⧉ 離すとこの窓のタブとして合体します"),
        "redock" => Some("↙ 離すと全体管理ビューへ戻します"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toasts_keep_three_and_dedupe() {
        let mut t = Toasts::default();
        for i in 0..5 {
            t.push(&format!("m{i}"), None, 5000, false);
        }
        assert_eq!(t.items.len(), 3);
        assert_eq!(t.items[0].text, "m2");
        t.push("m4", None, 5000, false);
        assert_eq!(t.items.len(), 3);
        assert_eq!(t.items.last().unwrap().text, "m4");
        assert!(t.alive());
        assert_eq!(hint_text("merge"), Some("⧉ 離すとこの窓のタブとして合体します"));
        assert_eq!(hint_text("reorder"), None);
    }
}
