//! Phase 1：常時表示の下部キーバー（メインウィンドウと分離ウィンドウ共通の子 HWND）。
//! F1〜F12・🔊 ミキサー・GIF・● REC・↺ 30s・ゲームのチップ（分離ウィンドウではタブ）・↙ マルチへ戻す・▼ 隠す。

use std::any::Any;

use serde_json::{json, Value};

use super::layout::Rect;
use super::theme;
use super::widgets::Btn;
use super::{Ui, View};

pub const FKEYS: [(&str, u32, &str, &str); 12] = [
    ("F1", 0x70, "キー一覧", "help"),
    ("F2", 0x71, "画面切替", "full_dmm"),
    ("F3", 0x72, "最前面", "pin"),
    ("F4", 0x73, "消音", "muted"),
    ("F5", 0x74, "読直", ""),
    ("F6", 0x75, "元画質", "quality"),
    ("F7", 0x76, "ランチャー", "launcher"),
    ("F8", 0x77, "ラグ", ""),
    ("F9", 0x78, "設定", "menu"),
    ("F10", 0x79, "撮影", ""),
    ("F11", 0x7A, "全画面", "fullscreen"),
    ("F12", 0x7B, "開発", ""),
];

/// 旧キーバーの title（マウスを止めると出る説明）
const TIPS: [&str; 12] = [
    "F1: ファンクションキー一覧（ヘルプ） — この操作ガイドを開閉します（Esc でも閉じられます）",
    "F2: ゲームだけ表示 ⇔ DMM画面 — 通常時はゲームのみ表示。課金・購入画面では自動で切り替わります",
    "F3: 常に手前に表示（最前面固定） — 他のウィンドウより常に手前に固定します（ON / OFF）",
    "F4: ミュート（消音） — ゲーム音だけを即ミュートします（Alt+F4 は通常どおりアプリ終了）",
    "F5: ページを読み直す（Shift+F5 で強制再読込） — 通信が固まったときや画面を再読み込みしたいときに使います",
    "F6: 元の画質に戻す — GPU超解像・シャープフィルタ・整数倍をワンキーで全部 OFF にします",
    "F7: ランチャー ⇔ 起動中ゲーム切替 — ゲームを起動したままランチャーへ戻ります（別枠起動時はランチャーを前面表示）",
    "F8: ラグの印をログに記録 — 重いと感じた瞬間のメモリ・通信状態をログファイルに残します",
    "F9: 設定メニュー（画質・軽量化・ツール） — ゲーム別AI超解像・色調・タイマー・軽量化・診断を開きます",
    "F10: スクショ保存＋コピー — ゲーム画面を PNG 保存。動画録画は Shift+F10、リプレイ保存は Alt+F10、GIF は Ctrl+F10 です",
    "F11: フルスクリーン（枠なし全画面） — 縦横比を保って画面いっぱいに拡大表示します（F11 で解除）",
    "F12: 開発者ツール — 調査・デバッグ用の DevTools を開きます",
];

pub struct Keybar {
    /// sync_display が作る bar_state と同じ JSON
    pub state: Value,
    pub disabled_fkeys: u16,
    /// 分離ウィンドウのキーバーなら、その窓の前面タブ（操作の対象）
    pub sid: Option<usize>,
    drag_sid: Option<usize>,
}

impl Keybar {
    pub fn new(sid: Option<usize>) -> Self {
        Keybar { state: Value::Null, disabled_fkeys: 0, sid, drag_sid: None }
    }
}

fn fmt_sec(s: u64) -> String {
    format!("{:02}:{:02}", s / 60, s % 60)
}

impl View for Keybar {
    fn timer_ms(&self) -> u32 {
        // 録画中は経過時間を 1 秒ごとに更新
        if self.state["rec_active"].as_bool() == Some(true) || self.state["replay_active"].as_bool() == Some(true) {
            1000
        } else {
            0
        }
    }

    fn frame(&mut self, ui: &mut Ui) {
        ui.sid = self.sid;
        let bs = self.state.clone();
        let full = ui.full();
        ui.fill(full, theme::hex(0x111726));
        ui.hline(0.0, 0.0, full.w, theme::hex(0x3B5AA8));
        if bs["show_keybar"].as_bool() == Some(false) {
            let r = Rect::new(full.w - 130.0, 1.0, 126.0, full.h - 2.0);
            if ui.button_sz(r, "▲ キーバー表示", Btn::Normal, theme::FS_SMALL) {
                ui.send_t("toggle_keybar");
            }
            ui.tip(r, "ファンクションキーバーを再表示する");
            return;
        }
        let h = (full.h - 6.0).max(16.0);
        let y = 3.0;
        let detached = bs["detached"].as_bool() == Some(true);
        // v1.4.0（A-03）ミニ PiP：戻す・不透明度・クリック透過だけ。空いた所をドラッグすると窓が動く
        if detached && bs["pip"].as_bool() == Some(true) {
            let fs = theme::FS_SMALL;
            let mut x = 4.0;
            let btn = |ui: &mut Ui, x: &mut f32, label: &str, kind: Btn, tip: &str| -> bool {
                let w = ui.measure(label, fs, true) + 12.0;
                let r = Rect::new(*x, y, w, h);
                *x += w + 3.0;
                ui.tip(r, tip);
                ui.button_sz(r, label, kind, fs)
            };
            if btn(ui, &mut x, "📌 戻す", Btn::Primary, "ミニ PiP をやめて元の大きさ・位置に戻す") {
                ui.send_t("detach_pip");
            }
            let op = bs["pip_opacity"].as_u64().unwrap_or(90);
            for pct in [100u64, 80, 60] {
                if btn(ui, &mut x, &format!("{pct}%"), if op == pct { Btn::On } else { Btn::Normal }, "窓の不透明度") {
                    ui.send_kv("pip_opacity", "pct", json!(pct));
                }
            }
            let thr = bs["pip_through"].as_bool() == Some(true);
            btn(ui, &mut x, if thr { "透過中" } else { "透過" }, if thr { Btn::Green } else { Btn::Normal }, "クリック透過は Ctrl+Shift+T で切り替えます（透過中はこのバーも押せません）");
            let grip = Rect::new(x, 0.0, (full.w - x).max(0.0), full.h);
            ui.tip(grip, "ここをドラッグして窓を動かす");
            if ui.pressed_in(grip) {
                ui.drag_window();
            }
            return;
        }
        let sessions: Vec<(usize, String)> = bs["sessions"]
            .as_array()
            .map(|a| a.iter().filter_map(|s| Some((s["sid"].as_u64()? as usize, s["name"].as_str().unwrap_or("").to_string()))).collect())
            .unwrap_or_default();
        let active_sid = bs["active_sid"].as_u64().map(|n| n as usize);
        // 文字は 13pt。幅が足りないときだけ F キーの説明を省く
        let fs = theme::FS;
        let full_w: f32 = FKEYS.iter().map(|(k, _, s, _)| ui.measure(&format!("{k} {s}"), fs, true) + 18.0).sum::<f32>()
            + if detached { 520.0 } else { 460.0 };
        let compact = full.w < full_w;
        let mut x = 6.0;
        for (k, vk, short, state_key) in FKEYS {
            let idx = vk - 0x70;
            let dis = self.disabled_fkeys & (1 << idx) != 0;
            let on = !state_key.is_empty() && bs[state_key].as_bool() == Some(true);
            let label = if compact {
                k.to_string()
            } else if k == "F4" && bs["muted"].as_bool() == Some(true) {
                format!("{k} 消音中")
            } else if k == "F2" && bs["full_dmm"].as_bool() == Some(true) {
                format!("{k} ゲームへ")
            } else {
                format!("{k} {short}")
            };
            let w = ui.measure(&label, fs, true) + 14.0;
            let r = Rect::new(x, y, w, h);
            if vk == 0x75 {
                let st = bs["upscale_status"].as_str().unwrap_or("");
                ui.tip(r, &format!("{}\n{st}", TIPS[idx as usize]));
            } else {
                ui.tip(r, TIPS[idx as usize]);
            }
            let kind = if on {
                Btn::Green
            } else if k == "F1" {
                Btn::Warn
            } else if k == "F9" {
                Btn::Primary
            } else {
                Btn::Normal
            };
            if ui.button_sz(r, &label, kind, fs) {
                ui.send_kv("key", "vk", json!(vk));
            }
            if dis {
                ui.round(r, 6.0, theme::hexa(0x000000, 0.5));
            }
            x += w + 4.0;
        }
        x += 6.0;
        let item = |ui: &mut Ui, x: &mut f32, label: &str, kind: Btn, tip: &str| -> (bool, bool) {
            let w = ui.measure(label, fs, true) + 14.0;
            let r = Rect::new(*x, y, w, h);
            *x += w + 4.0;
            let c = ui.button_sz(r, label, kind, fs);
            ui.tip(r, tip);
            (c, ui.rclicked(r))
        };
        if detached {
            if item(ui, &mut x, "↙ マルチへ戻す", Btn::Primary, "このゲームを全体管理ビューへ戻します（全部まとめては Ctrl+Shift+M）").0 {
                ui.send_t("detach_redock");
            }
            if item(ui, &mut x, "📌 PiP", Btn::Normal, "ミニ PiP：枠なし・最前面・半透明の小窓にして画面の右下へ（もう一度で戻す）").0 {
                ui.send_t("detach_pip");
            }
        } else if !sessions.is_empty() || bs["launcher"].as_bool() == Some(true) {
            let on = bs["multi_view"].as_bool() == Some(true);
            if item(ui, &mut x, "🖥️ 全体", if on { Btn::Green } else { Btn::Normal }, "全体管理ビュー（起動中のゲームを並べて表示）⇔ 単体表示（Ctrl+M）").0 {
                ui.send_t("mv_toggle");
            }
        }
        if item(ui, &mut x, "🔊 ミキサー", Btn::Normal, "全体とゲームごとの音量・消音・音量差の自動補正").0 {
            ui.send_t("open_mixer");
        }
        if item(ui, &mut x, "📋 パネル", Btn::Normal, "サイドパネル（タイマー・スタミナ・デイリー・周回・通信）。Ctrl+K でコマンドパレット").0 {
            ui.send_kv("kit_set", "panel_toggle", serde_json::json!(true));
        }
        let in_game = bs["launcher"].as_bool() != Some(true) || bs["multi_view"].as_bool() == Some(true);
        if in_game {
            let clip = bs["clip_rec"].as_bool() == Some(true);
            if item(ui, &mut x, if clip { "⏹ GIF" } else { "GIF" }, if clip { Btn::Rec } else { Btn::Normal }, "GIF クリップ録画の開始／停止（Ctrl+F10）").0 {
                ui.send_t("toggle_clip_rec");
            }
            let rec = bs["rec_active"].as_bool() == Some(true);
            let rl = if rec {
                let el = fmt_sec(bs["rec_elapsed"].as_u64().unwrap_or(0));
                let lim = bs["rec_limit"].as_u64().map(|l| format!(" / {}", fmt_sec(l))).unwrap_or_default();
                format!("■ {el}{lim}")
            } else {
                "● REC".to_string()
            };
            if item(ui, &mut x, &rl, if rec { Btn::Rec } else { Btn::Normal }, "いま表示しているゲームを MP4 で録画／停止（Shift+F10）。全体管理ビューではタイルの「● 録画」でゲームごとに同時録画できます").0 {
                ui.send_t("toggle_video_rec");
            }
            let full = bs["rec_full"].as_bool() == Some(true);
            if item(
                ui,
                &mut x,
                if full { "■ 全画面" } else { "⏺ 全画面" },
                if full { Btn::Rec } else { Btn::Normal },
                "全画面録画：窓の中身をまるごと 1 本の動画に（全体管理ビューなら全タイルごと）。もう一度押すと停止して保存",
            )
            .0
            {
                ui.send_t("toggle_full_rec");
            }
            let rep = bs["replay_active"].as_bool() == Some(true);
            let tsec = bs["replay_target_secs"].as_u64().unwrap_or(30);
            let (c, rc) = item(ui, &mut x, &format!("↺ {tsec}s"), if rep { Btn::Green } else { Btn::Normal }, "リプレイ保存（Alt+F10）／待機していなければ待機 ON。右クリックで待機の ON / OFF（Ctrl+Shift+F10）");
            if c {
                ui.send(json!({ "t": if rep { "save_replay" } else { "toggle_replay_buffer" } }));
            }
            if rc {
                ui.send_t("toggle_replay_buffer");
            }
        }
        // ゲームのチップ（分離ウィンドウではタブ）。ドラッグで別の窓へ移す
        let show_chips = if detached {
            bs["detached_compact"].as_bool() != Some(true)
        } else {
            bs["multi_view"].as_bool() != Some(true) && sessions.len() >= 2
        };
        if show_chips {
            let max_n = if detached { 9 } else { 4 };
            for (i, (sid, name)) in sessions.iter().take(max_n).enumerate() {
                let label = format!("{}:{}", i + 1, name);
                let w = (ui.measure(&label, fs, true) + 14.0).min(170.0);
                let r = Rect::new(x, y, w, h);
                x += w + 4.0;
                if ui.pressed_in(r) {
                    self.drag_sid = Some(*sid);
                }
                let on = active_sid == Some(*sid);
                if ui.button_sz(r, &label, if on { Btn::Green } else { Btn::Normal }, fs) {
                    ui.send_kv("launcher_switch_session", "sid", json!(sid));
                }
                ui.tip(r, &format!("{name}（クリックで切替・ドラッグで別の窓へ移す／窓の外で離すと分離）"));
            }
        }
        if let Some(ds) = self.drag_sid {
            if ui.dragging_moved() && ui.active() != Some(0xD7A6) {
                ui.set_active(Some(0xD7A6));
                ui.send_kv("drag_start", "sid", json!(ds));
            }
            if !ui.mouse_down() {
                if ui.active() == Some(0xD7A6) {
                    ui.set_active(None);
                    ui.send_kv("drag_end", "sid", json!(ds));
                } else if ui.released_moved() {
                    // v1.1.1 描き直しより先に動かして離した（素早いドラッグ）：始めと終わりをまとめて送る
                    ui.send_kv("drag_start", "sid", json!(ds));
                    ui.send_kv("drag_end", "sid", json!(ds));
                }
                self.drag_sid = None;
            }
        }
        let hr = Rect::new(full.w - 80.0, y, 74.0, h);
        // #6 遅延原因 3 色インジケータ（青=通信 / 橙=GPU / 紫=メモリ）
        let mut right_edge = hr.x;
        let pd_w = 38.0;
        let pdr = Rect::new(hr.x - pd_w - 6.0, y + 4.0, pd_w, h - 8.0);
        if pdr.x > x + 20.0 {
            right_edge = pdr.x;
            let pd = &bs["perf_diag"];
            let nl = pd["net"].as_u64().unwrap_or(0) as u8;
            let gl = pd["gpu"].as_u64().unwrap_or(0) as u8;
            let ml = pd["mem"].as_u64().unwrap_or(0) as u8;
            ui.round(pdr, (h - 8.0) / 2.0, theme::hex(0x0B111C));
            if nl >= 2 || gl >= 2 || ml >= 2 {
                ui.stroke(pdr, (h - 8.0) / 2.0, theme::hex(0xEF4444), 1.0);
            }
            let dot_col = |lvl: u8, dim: u32, mid: u32, hi: u32| -> theme::Rgba {
                match lvl {
                    0 => theme::hex(dim),
                    1 => theme::hex(mid),
                    _ => theme::hex(hi),
                }
            };
            let cy = pdr.y + (pdr.h - 7.0) / 2.0;
            ui.round(Rect::new(pdr.x + 5.0, cy, 7.0, 7.0), 3.5, dot_col(nl, 0x22334D, 0x3B82F6, 0x60A5FA));
            ui.round(Rect::new(pdr.x + 15.5, cy, 7.0, 7.0), 3.5, dot_col(gl, 0x422C1D, 0xF97316, 0xFDBA74));
            ui.round(Rect::new(pdr.x + 26.0, cy, 7.0, 7.0), 3.5, dot_col(ml, 0x33224A, 0xA855F7, 0xD8B4FE));
            ui.tip(pdr, pd["tip"].as_str().unwrap_or("遅延原因インジケータ（青=通信 / 橙=GPU / 紫=メモリ）"));
        }
        // v1.1.1 超解像の札（緑＝稼働中・灰＝止まっている理由）。分離ウィンドウでは使わないので常に灰
        if in_game || detached {
            let follow = detached && bs["gpu_follow"].as_bool() == Some(true);
            let (on, short) = if detached && !follow { (false, "メイン窓専用".to_string()) } else { crate::upscale::pill() };
            if !short.is_empty() {
                // v1.5.0：入りきらないときは短くする（名前＋FPS → 名前だけ → ✨ だけ）
                let name_only = short.split(" · ").next().unwrap_or(&short).to_string();
                let cands: Vec<String> = if on {
                    vec![format!("✨ {short}"), format!("✨ {name_only}"), "✨".to_string()]
                } else {
                    vec![format!("超解像: {short}"), "超解像: 停止".to_string()]
                };
                let label = cands
                    .iter()
                    .find(|l| right_edge - (ui.measure(l, theme::FS_SMALL, true) + 16.0) - 8.0 > x)
                    .cloned()
                    .unwrap_or_else(|| cands.last().cloned().unwrap_or_default());
                let pw = ui.measure(&label, theme::FS_SMALL, true) + 16.0;
                let pr = Rect::new(right_edge - pw - 8.0, y + 3.0, pw, h - 6.0);
                // v1.5.0（B-03）ミニグラフ：棒の高さ＝FPS、赤＝その秒にいちばん遅いフレームが平均の 2.5 倍を超えた（カクつき）
                if on && bs["perf_graph"].as_bool() == Some(true) {
                    let hist = crate::upscale::perf_history();
                    let gw = 122.0;
                    let gr = Rect::new(pr.x - gw - 6.0, y + 3.0, gw, h - 6.0);
                    if gr.x > x && !hist.is_empty() {
                        ui.round(gr, 4.0, theme::hex(0x0B111C));
                        let maxf = hist.iter().map(|h| h.0).max().unwrap_or(60).max(30) as f32;
                        let bw = gw / 60.0;
                        for (i, (fps, _, worst)) in hist.iter().enumerate() {
                            let avg_ms = if *fps > 0 { 1000.0 / *fps as f32 } else { 1000.0 };
                            let hitch = (*worst as f32) > avg_ms * 2.5 && *worst > 30;
                            let bh = ((*fps as f32 / maxf) * (gr.h - 4.0)).max(1.0);
                            let bx = gr.x + gw - (hist.len() - i) as f32 * bw;
                            ui.fill(Rect::new(bx, gr.bottom() - 2.0 - bh, (bw - 0.5).max(1.0), bh), if hitch { theme::hex(0xEF4444) } else { theme::hex(0x22C55E) });
                        }
                        let last = hist.last().copied().unwrap_or_default();
                        let worst60 = hist.iter().map(|h| h.2).max().unwrap_or(0);
                        let low = hist.iter().map(|h| h.0).min().unwrap_or(0);
                        ui.tip(gr, &format!("直近 {} 秒：今 {} fps・GPU {:.1} ms／フレーム\nいちばん低い FPS {}・いちばん遅いフレーム {} ms", hist.len(), last.0, last.1 as f32 / 1000.0, low, worst60));
                    }
                }
                if pr.x > x {
                    ui.round(pr, (h - 6.0) / 2.0, if on { theme::GREEN_BG } else { theme::BTN });
                    ui.text(pr, &label, theme::FS_SMALL, if on { theme::TEXT } else { theme::SUB }, true, 1);
                    let st = if detached && !follow { "超解像: 分離ウィンドウでは使いません（F9 の「前面の分離ウィンドウにも GPU 超解像をかける」で使えます）".to_string() } else { crate::upscale::status_text() };
                    if on {
                        ui.tip(pr, &format!("{st}\nクリックで比較画像（Before/After）を shots フォルダに保存"));
                        if ui.clicked(pr) {
                            ui.send_t("compare_shot");
                        }
                    } else {
                        ui.tip(pr, &st);
                    }
                }
            }
        }
        if hr.x > x && ui.button_sz(hr, "▼ 隠す", Btn::Normal, fs) {
            ui.send_t("toggle_keybar");
        }
        ui.tip(hr, "下のキーバーを非表示にする（右下のボタンでいつでも戻せます）");
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}
