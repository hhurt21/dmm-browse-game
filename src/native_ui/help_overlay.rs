//! Phase 2：F1 キー一覧（2 列のポップアップ）。カードを押すとその操作をする。

use std::any::Any;

use serde_json::json;

use super::layout::{Grid, Rect};
use super::theme;
use super::widgets::Btn;
use super::{Action, Ui, View};

const ITEMS: [(&str, u32, &str, &str); 12] = [
    ("F1", 0x70, "キー一覧（この画面）", "この操作ガイドを開閉します（Esc でも閉じられます）"),
    ("F2", 0x71, "ゲームだけ表示 ⇔ DMM 画面", "通常はゲームのみ表示。課金・購入画面では自動で切り替わります"),
    ("F3", 0x72, "常に手前に表示", "他のウィンドウより常に手前に固定します（ON / OFF）"),
    ("F4", 0x73, "ミュート（消音）", "ゲームの音だけをすぐ消します（Alt+F4 は通常どおりアプリ終了）"),
    ("F5", 0x74, "読み直し（Shift+F5 で強制）", "通信が固まったときや画面を読み直したいときに使います"),
    ("F6", 0x75, "元の画質に戻す", "GPU 超解像・シャープ・整数倍をまとめて OFF にします"),
    ("F7", 0x76, "ランチャー ⇔ 起動中のゲーム", "ゲームを起動したままランチャーへ戻ります"),
    ("F8", 0x77, "ラグの印をログに記録", "重いと感じた瞬間のメモリ・通信状態をログに残します"),
    ("F9", 0x78, "設定", "画質・軽量化・ツール・録画の設定を開きます"),
    ("F10", 0x79, "スクショ（Shift: 録画 / Alt: リプレイ / Ctrl: GIF）", "ゲーム画面を PNG で保存します"),
    ("F11", 0x7A, "フルスクリーン", "縦横比を保って画面いっぱいに表示します（F11 で戻す）"),
    ("F12", 0x7B, "開発者ツール", "調査用の DevTools を開きます"),
];

#[derive(Default)]
pub struct Help;

pub const W: f32 = 720.0;
pub const H: f32 = 600.0;

impl View for Help {
    fn on_close(&mut self, out: &mut Vec<Action>) -> bool {
        out.push(Action { sid: None, msg: json!({ "t": "close_help" }) });
        true
    }

    fn frame(&mut self, ui: &mut Ui) {
        let full = ui.full();
        let mut area = full.pad(14.0, 12.0);
        let head = area.split_top(26.0, 8.0);
        ui.text(head, "⌨️ ファンクションキー一覧（押しても実行できます）", theme::FS_MID, theme::TEXT, true, 0);
        let foot = area.split_bottom(66.0, 6.0);
        let g = Grid::fit(area, 320.0, 70.0, 8.0);
        for (i, (k, vk, title, desc)) in ITEMS.iter().enumerate() {
            let r = g.cell(i);
            let hov = ui.hover(r);
            if hov {
                ui.set_hand();
            }
            ui.round(r, 8.0, if hov { theme::hex(0x26304A) } else { theme::PANEL });
            ui.stroke(r, 8.0, theme::BORDER, 1.0);
            let kr = Rect::new(r.x + 8.0, r.y + 20.0, 40.0, 28.0);
            ui.round(kr, 6.0, theme::hex(0x2E3F70));
            ui.text(kr, k, theme::FS, theme::hex(0xFFFFFF), true, 1);
            ui.text(Rect::new(r.x + 56.0, r.y + 6.0, r.w - 62.0, 20.0), title, theme::FS, theme::TEXT, true, 0);
            ui.push_clip(Rect::new(r.x + 56.0, r.y + 26.0, r.w - 62.0, r.h - 28.0));
            ui.text_wrap(r.x + 56.0, r.y + 26.0, r.w - 62.0, desc, theme::FS_SMALL, theme::SUB, false);
            ui.pop_clip();
            if ui.clicked(r) {
                ui.send_kv("key", "vk", json!(vk));
            }
        }
        ui.text_wrap(
            foot.x,
            foot.y,
            foot.w - 150.0,
            "Shift+F10 録画 / Alt+F10 リプレイ保存 / Ctrl+Shift+F10 リプレイ待機 / Ctrl+F10 GIF / Ctrl+M 全体管理 / Ctrl+Shift+M 分離を全部戻す / Ctrl+Tab 切替 / Alt+1〜9 番号 / Ctrl+Shift+B ボスキー",
            theme::FS_SMALL,
            theme::SUB,
            false,
        );
        if ui.button(Rect::new(foot.right() - 140.0, foot.y + 16.0, 140.0, 32.0), "閉じる（F1）", Btn::Normal) {
            ui.send_t("close_help");
            ui.close = true;
        }
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}
