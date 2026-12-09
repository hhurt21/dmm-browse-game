//! v1.3.0 #29 コマンドパレット（Ctrl+K）：名前の一部を打って Enter で実行。↑↓で選ぶ・Esc で閉じる。
//! 中身（ゲームの起動・切り替え・主な操作）は main が `commands` に詰めて渡す

use std::any::Any;

use serde_json::{json, Value};

use super::layout::Rect;
use super::theme;
use super::{Action, Ui, View};

#[derive(Default)]
pub struct Palette {
    /// [{ label, msg }]
    pub commands: Vec<Value>,
    /// 開き直したら入力欄を空にして文字を打てるようにする
    pub fresh: bool,
    sel: usize,
    shown: Vec<usize>,
}

pub const W: f32 = 520.0;
pub const H: f32 = 420.0;
const ED: u64 = 0x5E01;

fn matches(label: &str, q: &str) -> bool {
    let l = label.to_lowercase();
    q.to_lowercase().split_whitespace().all(|t| l.contains(t))
}

impl Palette {
    fn run(&self, i: usize, out: &mut Vec<Action>) {
        if let Some(c) = self.shown.get(i).and_then(|k| self.commands.get(*k)) {
            out.push(Action { sid: None, msg: c["msg"].clone() });
        }
        out.push(Action { sid: None, msg: json!({ "t": "palette_close" }) });
    }
}

impl View for Palette {
    fn hide_on_deactivate(&self) -> bool {
        true
    }

    fn key(&mut self, vk: u32, out: &mut Vec<Action>) -> bool {
        match vk {
            0x26 => self.sel = self.sel.saturating_sub(1),
            0x28 => self.sel = (self.sel + 1).min(self.shown.len().saturating_sub(1)),
            0x0D => self.run(self.sel, out),
            _ => return false,
        }
        true
    }

    fn frame(&mut self, ui: &mut Ui) {
        let full = ui.full();
        ui.panel(full);
        let x = 12.0;
        let w = full.w - 24.0;
        let q = ui.edit(ED, Rect::new(x, 12.0, w, 32.0), "", "ゲーム名・操作を入力（Enter で実行・Esc で閉じる）");
        if self.fresh {
            self.fresh = false;
            ui.set_edit(ED, "");
            ui.focus_edit(ED);
            self.sel = 0;
        }
        let q = q.trim().to_string();
        self.shown = self.commands.iter().enumerate().filter(|(_, c)| matches(c["label"].as_str().unwrap_or(""), &q)).map(|(i, _)| i).collect();
        if self.sel >= self.shown.len() {
            self.sel = self.shown.len().saturating_sub(1);
        }
        let mut y = 54.0;
        let rows = ((full.h - y - 8.0) / 30.0).max(1.0) as usize;
        // 選んでいる行が見えるように先頭をずらす
        let first = self.sel.saturating_sub(rows.saturating_sub(1));
        if self.shown.is_empty() {
            ui.text(Rect::new(x, y, w, 24.0), "見つかりません", theme::FS, theme::SUB, false, 0);
        }
        let mut clicked = None;
        for (n, &k) in self.shown.iter().enumerate().skip(first).take(rows) {
            let r = Rect::new(x, y, w, 28.0);
            let hov = ui.hover(r);
            if n == self.sel || hov {
                ui.round(r, 6.0, if n == self.sel { theme::ON } else { theme::BTN_HOVER });
            }
            if hov {
                ui.set_hand();
            }
            ui.text(r.pad(10.0, 0.0), self.commands[k]["label"].as_str().unwrap_or(""), theme::FS, theme::TEXT, n == self.sel, 0);
            if ui.clicked(r) {
                clicked = Some(n);
            }
            y += 30.0;
        }
        if let Some(n) = clicked {
            let mut out = Vec::new();
            self.run(n, &mut out);
            for a in out {
                ui.send(a.msg);
            }
        }
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn all_words_must_match() {
        assert!(super::matches("▶ 千年戦争アイギス R を起動", "アイギス 起動"));
        assert!(super::matches("F4 消音", "f4"));
        assert!(!super::matches("F4 消音", "f5"));
        assert!(super::matches("何でも", ""));
    }
}
