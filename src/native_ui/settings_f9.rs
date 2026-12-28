//! Phase 4：F9 設定（独立ウィンドウ・ゲーム画面の上に重ねる）と、ゲーム個別設定。
//! 受け取る値は従来の F9 メニューと同じ JSON（push_menu の payload）。操作も同じ `{t:...}` を送る。

use std::any::Any;

use serde_json::Value;

use super::layout::{HStack, Rect};
use super::theme::{self, Rgba};
use super::widgets::Btn;
use super::{Action, Ui, View};

const TABS: [(&str, &str); 6] =
    [("display", "画質・表示・音声"), ("perf", "軽量化・遷移"), ("guard", "固まり対策"), ("rec", "🎬 録画"), ("tools", "ツール・タイマー"), ("extra", "分離・便利機能")];

const SCROLL: u64 = 0x5C09;

fn tag_now() -> (&'static str, Rgba, Rgba) {
    ("即時", theme::BTN, theme::SUB)
}
fn tag_rst() -> (&'static str, Rgba, Rgba) {
    ("再起動", theme::hex(0x523A16), theme::hex(0xFFD27F))
}
fn tag_next() -> (&'static str, Rgba, Rgba) {
    ("次の起動から", theme::hex(0x523A16), theme::hex(0xFFD27F))
}

pub struct Settings {
    pub data: Value,
    tab: usize,
    /// 0 = 自動（個別設定があれば個別）、1 = 共通、2 = このゲーム
    qual_scope: u8,
    pub purge_msg: String,
    tm_game: usize,
    tm_act: usize,
    tm_focus: bool,
    edits_seeded: bool,
    synced_vals: std::collections::HashMap<u64, String>,
    capturing_hk: Option<String>,
    /// 改善案：検索から飛ぶ先の見出し・もう 1 回描き直す
    jump: Option<String>,
    again: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            data: Value::Null,
            tab: 0,
            qual_scope: 0,
            purge_msg: String::new(),
            tm_game: 0,
            tm_act: 0,
            tm_focus: false,
            edits_seeded: false,
            synced_vals: std::collections::HashMap::new(),
            capturing_hk: None,
            jump: None,
            again: false,
        }
    }
}

impl Settings {
    pub fn set_tab(&mut self, t: &str) {
        if let Some(i) = TABS.iter().position(|(k, _)| *k == t) {
            self.tab = i;
        }
    }

    pub fn reset_scope(&mut self) {
        self.qual_scope = 0;
        self.edits_seeded = false;
        self.synced_vals.clear();
        self.capturing_hk = None;
    }
}

/// 見出しの列の幅。選択肢とスライダーの始まりをそろえる
const COL_W: f32 = 222.0;

/// 縦に積むための書き込み位置
struct Col {
    x: f32,
    y: f32,
    w: f32,
    /// 改善案：検索から飛ぶ見出しと、その位置
    jump: Option<String>,
    jump_y: Option<f32>,
}

impl Col {
    fn new(x: f32, y: f32, w: f32) -> Col {
        Col { x, y, w, jump: None, jump_y: None }
    }
    fn h3(&mut self, ui: &mut Ui, s: &str) {
        if self.jump_y.is_none() && self.jump.as_deref() == Some(s) {
            self.jump_y = Some(self.y);
        }
        self.y += 6.0;
        self.y += ui.heading(self.x, self.y, self.w, s);
    }
    fn note(&mut self, ui: &mut Ui, s: &str) {
        self.y += ui.note(self.x, self.y, self.w, s) + 4.0;
    }
    fn banner(&mut self, ui: &mut Ui, s: &str, warn: bool) {
        self.y += ui.banner(self.x, self.y, self.w, s, warn) + 6.0;
    }
    fn chk(&mut self, ui: &mut Ui, label: &str, on: bool, tag: Option<(&str, Rgba, Rgba)>) -> bool {
        let (c, h) = ui.check(self.x, self.y, self.w, label, on, tag);
        self.y += h + 4.0;
        c
    }
    /// 「見出し：[選択肢…]」の 1 行。押された番号
    fn choices(&mut self, ui: &mut Ui, label: &str, items: &[&str], cur: Option<usize>) -> Option<usize> {
        let lw = if label.is_empty() { 0.0 } else { (ui.measure(label, theme::FS, false) + 8.0).max(COL_W).min(self.w * 0.45) };
        if lw > 0.0 {
            ui.text(Rect::new(self.x, self.y, lw, 26.0), label, theme::FS, theme::TEXT, false, 0);
        }
        let (hit, h) = ui.choice_row(self.x + lw, self.y, self.w - lw, items, cur, 26.0);
        self.y += h + 6.0;
        hit
    }
    fn buttons(&mut self, ui: &mut Ui, items: &[(&str, Btn)]) -> Option<usize> {
        let (hit, h) = ui.button_row(self.x, self.y, self.w, items, 28.0);
        self.y += h + 6.0;
        hit
    }
    fn slider(&mut self, ui: &mut Ui, id: u64, label: &str, v: f64, min: f64, max: f64, step: f64, unit: &str) -> super::widgets::SliderOut {
        let lw = COL_W;
        let r = Rect::new(self.x + lw, self.y, self.w - lw - 60.0, 24.0);
        let out = ui.slider(id, r, v, min, max, step);
        ui.text(Rect::new(self.x, self.y, lw, 24.0), &format!("{label}：{:.0}{unit}", out.value), theme::FS, theme::TEXT, false, 0);
        self.y += 30.0;
        out
    }
    fn gap(&mut self, h: f32) {
        self.y += h;
    }
}

fn b(v: &Value) -> bool {
    v.as_bool() == Some(true)
}
fn b_def(v: &Value, def: bool) -> bool {
    v.as_bool().unwrap_or(def)
}
fn n(v: &Value, def: i64) -> i64 {
    v.as_i64().unwrap_or(def)
}

fn fmt_remain(secs: i64) -> String {
    let s = secs.max(0);
    crate::sidekit::left_text(s)
}

fn mb(m: i64) -> String {
    format!("{} MB", super::launcher::num(m.max(0) as u64))
}

fn pick(vals: &[i64], cur: i64) -> Option<usize> {
    vals.iter().position(|v| *v == cur)
}

// エディット欄の ID
const E_GW: u64 = 0x5E01;
const E_GH: u64 = 0x5E02;
const E_OX: u64 = 0x5E03;
const E_OY: u64 = 0x5E04;
const E_TM_LBL: u64 = 0x5E10;
const E_TM_MIN: u64 = 0x5E11;
const E_TM_TIME: u64 = 0x5E12;
const E_PROF: u64 = 0x5E13;
const E_DISCORD: u64 = 0x5E14;
const E_REC_CUST: u64 = 0x5E20;
const E_REP_CUST: u64 = 0x5E21;
const E_FFMPEG: u64 = 0x5E22;
const E_KBPS: u64 = 0x5E23;
const E_RECDIR: u64 = 0x5E24;
const E_DISK: u64 = 0x5E25;
const E_COLD_TIME: u64 = 0x5E30;
const E_WEBHOOK: u64 = 0x5E31;
const E_QP_NAME: u64 = 0x5E32;
const E_DAILY_CHK: u64 = 0x5E33;
const E_SEARCH: u64 = 0x5E34;

/// 改善案：F9 の検索。見出しか項目の文字に含まれるものを、タブと見出しの組で返す（最大 40）
fn search_hits(q: &str) -> Vec<(usize, String, String)> {
    let q = q.trim().to_lowercase();
    let mut out: Vec<(usize, String, String)> = Vec::new();
    if q.is_empty() {
        return out;
    }
    for line in crate::codec::asset_str(crate::codec::ASSET_F9_INDEX).lines() {
        let mut it = line.splitn(3, '\t');
        let (Some(tab), Some(head), Some(text)) = (it.next(), it.next(), it.next()) else { continue };
        let Some(ti) = TABS.iter().position(|(k, _)| *k == tab) else { continue };
        if !text.to_lowercase().contains(&q) && !head.to_lowercase().contains(&q) {
            continue;
        }
        if out.iter().any(|(t, h, _)| *t == ti && h == head) {
            continue;
        }
        out.push((ti, head.to_string(), text.to_string()));
        if out.len() >= 40 {
            break;
        }
    }
    out
}

impl Settings {
    fn per_game(&self) -> bool {
        let s = &self.data;
        b(&s["in_game"]) && (self.qual_scope == 2 || (self.qual_scope == 0 && b(&s["game_has_custom_quality"])))
    }

    fn send_qual(&self, ui: &mut Ui, mut patch: Value) {
        let t = if self.per_game() { "game_quality" } else { "display" };
        patch["t"] = json!(t);
        ui.send(patch);
    }

    fn display(&mut self, ui: &mut Ui, c: &mut Col) {
        let s = self.data.clone();
        // 表示の言語（Language）
        {
            let cur = match s["lang"].as_str().unwrap_or("auto") {
                "ja" => 1,
                "en" => 2,
                _ => 0,
            };
            let st = |i: usize| if i == cur { Btn::On } else { Btn::Normal };
            if let Some(i) = c.buttons(ui, &[("🌐 自動（Windows に合わせる）", st(0)), ("日本語", st(1)), ("English", st(2))]) {
                ui.send_kv("display", "lang", json!(["auto", "ja", "en"][i]));
            }
        }
        let per = self.per_game();
        let gname = s["game_name"].as_str().unwrap_or("").to_string();
        if b(&s["in_game"]) {
            let txt = format!("画質の保存先：{}{}", if per { format!("★「{gname}」専用") } else { "全ゲーム共通".into() }, if b(&s["game_has_custom_quality"]) { "（個別設定適用中）" } else { "" });
            c.banner(ui, &txt, false);
            let mut items = vec![("共通設定", if per { Btn::Normal } else { Btn::On }), ("★ このゲーム専用", if per { Btn::On } else { Btn::Normal })];
            if b(&s["game_has_custom_quality"]) {
                items.push(("共通に戻す", Btn::Normal));
            }
            match c.buttons(ui, &items) {
                Some(0) => self.qual_scope = 1,
                Some(1) => self.qual_scope = 2,
                Some(_) => {
                    self.qual_scope = 1;
                    ui.send_kv("game_quality", "clear", json!(true));
                }
                None => {}
            }
        }
        let changed = s["gpu_upscale"].as_str().unwrap_or("off") != "off" || s["css_filter"].as_str().unwrap_or("off") != "off" || b(&s["integer_scale"]);
        c.note(ui, &format!("適用中の画質：{}（いつでも F6 で元に戻せます）", if changed { "変更中" } else { "元の画質（標準）" }));
        if c.buttons(ui, &[("元の画質に戻す (F6)", if changed { Btn::On } else { Btn::Normal })]).is_some() {
            ui.send_t("reset_quality");
        }
        // 超解像が今どう動いているか（変化が起きているかを確かめられるように）
        // 開いている間も今の状態を読む（超解像は ON にしてから数秒で動き出すため）
        let st = crate::upscale::status_text();
        if !st.is_empty() {
            c.banner(ui, &st, !st.contains("稼働中") && !st.contains("理由：オフ"));
        }
        c.h3(ui, "画質プリセット（おすすめ 3 種）");
        let presets: [(&str, Value); 3] = [
            ("★ くっきり 2D（推奨）", json!({ "gpu_upscale": "anime4k_cnn", "gpu_sharpness": 45, "css_filter": "off", "integer_scale": false })),
            ("文字・UI くっきり（軽量）", json!({ "gpu_upscale": "cas", "gpu_sharpness": 45, "css_filter": "off", "integer_scale": false })),
            ("ドット絵・整数倍", json!({ "gpu_upscale": "off", "css_filter": "pixelated", "integer_scale": true })),
        ];
        let cur_p = match (s["gpu_upscale"].as_str().unwrap_or("off"), s["css_filter"].as_str().unwrap_or("off"), b(&s["integer_scale"])) {
            ("anime4k_cnn", _, false) => Some(0),
            ("cas", _, false) => Some(1),
            ("off", "pixelated", true) => Some(2),
            _ => None,
        };
        let pl: Vec<&str> = presets.iter().map(|p| p.0).collect();
        if let Some(i) = c.choices(ui, "", &pl, cur_p) {
            self.send_qual(ui, presets[i].1.clone());
        }
        c.note(ui, "超解像はブラウザ側の拡大を止めた 1:1 の画面に 1 回だけ掛けます（二重拡大しない）。下で細かく変えられます。");
        c.h3(ui, "内蔵 GPU アップスケーラー（任意解像度 2×超解像・ゲーム非干渉）");
        let gpus = ["off", "anime4k_cnn", "anime4k", "fsr1", "cas"];
        let cur = gpus.iter().position(|g| Some(*g) == s["gpu_upscale"].as_str());
        if let Some(i) = c.choices(ui, "モード：", &["オフ", "★AI超解像 (Anime4K CNN x2)", "Anime4K Pro", "FSR 1.0", "文字・UIくっきり"], cur) {
            self.send_qual(ui, json!({ "gpu_upscale": gpus[i] }));
        }
        // 外部シェーダー（Magpie 形式）
        let files: Vec<String> = s["shader_files"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        // v1.1.1 3 枠：前処理（元の大きさのまま）→ 本体（2 倍）→ 縮小（画面の大きさへ）
        for (key, title, none) in [
            ("external_shader_pre", "外部・前処理：", "使わない"),
            ("external_shader", "外部・本体（2 倍）：", "内蔵（使わない）"),
            ("external_shader_down", "外部・縮小：", "使わない"),
        ] {
            let cur_ext = s[key].as_str().unwrap_or("").to_string();
            let mut labels: Vec<String> = vec![none.into()];
            labels.extend(files.iter().map(|f| f.trim_end_matches(".hlsl").to_string()));
            let lr: Vec<&str> = labels.iter().map(|x| x.as_str()).collect();
            let cur_i = if cur_ext.is_empty() { Some(0) } else { files.iter().position(|f| *f == cur_ext).map(|i| i + 1) };
            if let Some(i) = c.choices(ui, title, &lr, cur_i) {
                ui.send_kv("display", key, json!(if i == 0 { String::new() } else { files[i - 1].clone() }));
            }
        }
        let ext_state = crate::shader_chain::state_text();
        if !ext_state.is_empty() {
            c.note(ui, &ext_state);
        }
        match c.buttons(ui, &[("📂 シェーダーフォルダを開く", Btn::Normal), ("🖼 比較画像を保存（Before/After）", Btn::Normal), ("🧹 キャッシュを消す", Btn::Normal), ("✂ 範囲を切り抜いて拡大", Btn::Normal)]) {
            Some(0) => ui.send_kv("open_dir", "which", json!("shaders")),
            Some(1) => ui.send_t("compare_shot"),
            Some(2) => ui.send_t("shader_cache_clear"),
            Some(3) => ui.send_t("crop_toggle"),
            _ => {}
        }
        let fp = b(&s["ext_fp16"]);
        if c.chk(ui, "外部シェーダーを半精度（FP16）で動かす（速くなることがある・画質はわずかに落ちる。切り替えるとコンパイルし直します）", fp, None) {
            ui.send_kv("display", "ext_fp16", json!(!fp));
        }
        if !fp {
            let ad = b(&s["adaptive_fp16"]);
            let lbl = if b(&s["adaptive_on"]) { "GPU が重いときだけ自動で FP16 にする（いま FP16 で動作中）" } else { "GPU が重いときだけ自動で FP16 にする（1 フレーム 16 ms 超えが 6 秒続いたら）" };
            if c.chk(ui, lbl, ad, None) {
                ui.send_kv("display", "adaptive_fp16", json!(!ad));
            }
        }
        // v1.4.0（B-01）配布元から取ってくる（ライセンスを確認してから）
        let cat = s["shader_catalog"].as_array().cloned().unwrap_or_default();
        if !cat.is_empty() {
            c.note(ui, "Magpie の GitHub から取ってくる（押すとライセンスを見せて確認します。取得済みは ✓）：");
            let labels: Vec<String> = cat
                .iter()
                .map(|e| {
                    let f = e["file"].as_str().unwrap_or("");
                    let have = files.iter().any(|x| x == f);
                    let slot = ["前処理", "本体", "縮小"][e["slot"].as_u64().unwrap_or(1).min(2) as usize];
                    format!("{}{}：{}", if have { "✓ " } else { "⬇ " }, slot, e["desc"].as_str().unwrap_or(f))
                })
                .collect();
            let items: Vec<(&str, Btn)> = labels.iter().map(|l| (l.as_str(), Btn::Normal)).collect();
            if let Some(i) = c.buttons(ui, &items) {
                ui.send_kv("shader_dl", "file", cat[i]["file"].clone());
            }
        }
        c.note(ui, "Magpie の src/Effects にある .hlsl をこのフォルダに置くと選べます。前処理＝元の大きさのまま整える（Deband・Anime4K Restore など）、本体＝2 倍に拡大（ArtCNN 版 Ani4Kv2_ArtCNN・FSRCNNX など）、縮小＝画面の大きさへ縮める（SSimDownscaler など）。超解像のモードを「オフ」以外にすると使われます。");
        let db = b_def(&s["deband"], true);
        if c.chk(ui, "バンディング除去（背景グラデーションの縞・JPEG のブロック感をならす。輪郭と文字はそのまま）", db, Some(tag_now())) {
            ui.send_kv("display", "deband", json!(!db));
        }
        let o = c.slider(ui, 0x5101, "シャープ強度（CAS）", n(&s["gpu_sharpness"], 45) as f64, 0.0, 100.0, 5.0, "%");
        if let Some(v) = o.committed {
            self.send_qual(ui, json!({ "gpu_sharpness": v as i64 }));
        }
        let fps_vals = [0i64, 60, 30, 15];
        if per {
            let gf = s["game_fps_limit"].as_i64();
            let cur = match gf {
                None => Some(0),
                Some(v) => pick(&fps_vals, v).map(|i| i + 1),
            };
            if let Some(i) = c.choices(ui, "FPS上限（★このゲーム専用）：", &["共通継承", "無制限", "60 fps", "30 fps", "15 fps"], cur) {
                let v = if i == 0 { -1 } else { fps_vals[i - 1] };
                self.send_qual(ui, json!({ "fps_limit": v }));
            }
        } else if let Some(i) = c.choices(ui, "FPS上限（全ゲーム共通）：", &["無制限", "60 fps (滑らか固定)", "30 fps (省電力)", "15 fps (放置向け)"], pick(&fps_vals, n(&s["gpu_fps_limit"], 0))) {
            ui.send_kv("display", "gpu_fps_limit", json!(fps_vals[i]));
        }
        let mv = [0i64, 30, 15];
        if let Some(i) = c.choices(ui, "全体管理ビュー非選択タイル上限：", &["共通と同じ", "30 fps (おすすめ)", "15 fps (超省負荷)"], pick(&mv, n(&s["mv_inactive_fps"], 30))) {
            ui.send_kv("display", "mv_inactive_fps", json!(mv[i]));
        }
        for (k, label, def) in [
            ("gpu_bg_throttle", "非アクティブ時はGPU描画を15 fps へ省電力抑制（裏で滑らかに動かすならOFF）", false),
            ("gpu_mv_spotlight", "全体管理ビュー「主画面+一覧」の主画面に GPU 超解像を適用する", true),
            ("gpu_follow_detached", "前面の分離ウィンドウにも GPU 超解像をかける（一度に 1 つの窓だけ・前面の窓に付いていく）", false),
            ("perf_graph", "キーバーに超解像の FPS・GPU 時間のミニグラフを出す（直近 60 秒・赤はカクついた秒）", false),
            ("show_loading_gauge", "通信読み込み中に進捗ゲージ・件数（40 / 100 など）を左下に表示する（フリーズ見分け用）", true),
            ("gpu_compare", "左右比較プレビュー（中央の青い境界線をドラッグして比較位置を移動）", false),
            ("snap_detached", "分離ウィンドウを画面の端・ほかの分離ウィンドウにくっつける（並べるのは Ctrl+K から）", true),
            ("loupe", "Alt を長押ししている間、カーソルのまわりを 3 倍で見せる（ルーペ）", true),
        ] {
            let on = b_def(&s[k], def);
            if c.chk(ui, label, on, None) {
                ui.send_kv("display", k, json!(!on));
            }
        }
        let fc = b_def(&s["fast_cors"], true);
        if c.chk(ui, "ボタンの反応を速くする（ゲームの API の確認の通信を PC で返す・変更後は再起動で反映）", fc, Some(tag_rst())) {
            ui.send_kv("display", "fast_cors", json!(!fc));
        }
        {
            let hits = n(&s["fast_cors_stats"]["hits"], 0);
            let saved_ms = n(&s["fast_cors_stats"]["saved_ms"], 0);
            c.note(ui, &format!("本日の OPTIONS 削減：{hits} 回（約 {saved_ms} ms 短縮）"));
            let hosts: Vec<String> = s["fast_cors_hosts"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
            if !hosts.is_empty() {
                for h in hosts.iter().take(6) {
                    ui.text(Rect::new(c.x + 12.0, c.y, c.w - 100.0, 22.0), h, theme::FS_SMALL, theme::SUB, false, 0);
                    if ui.button_sz(Rect::new(c.x + c.w - 80.0, c.y, 72.0, 22.0), "削除", Btn::Normal, theme::FS_SMALL) {
                        ui.send_kv("fast_cors_remove", "host", json!(h));
                    }
                    c.gap(24.0);
                }
                if ui.button_sz(Rect::new(c.x + 12.0, c.y, 130.0, 24.0), "学習ホスト全クリア", Btn::Normal, theme::FS_SMALL) {
                    ui.send_t("fast_cors_clear");
                }
                c.gap(28.0);
            }
        }
        if b(&s["needs_restart"]) {
            c.banner(ui, "「再起動」ラベルの項目を変更しました。アプリを閉じてもう一度起動すると反映されます。", true);
        }
        // v1.4.0（B-02）マイ画質プリセット
        c.h3(ui, "マイ画質プリセット（今の画質に名前を付けて保存・JSON で共有）");
        let qp = s["quality_presets"].as_array().cloned().unwrap_or_default();
        if qp.is_empty() {
            c.note(ui, "超解像・シャープ・フィルタ・色味・外部シェーダーの一式を保存して、ワンクリックで切り替えられます。");
        } else {
            let names: Vec<String> = qp.iter().map(|p| p["name"].as_str().unwrap_or("").to_string()).collect();
            let items: Vec<(&str, Btn)> = names.iter().map(|n| (n.as_str(), Btn::Normal)).collect();
            if let Some(i) = c.buttons(ui, &items) {
                let v = qp[i]["v"].clone();
                // 超解像・シャープ・フィルタ・整数倍はいまの適用先（共通／このゲーム専用）へ、ほかは共通へ
                let mut q = json!({});
                let mut d = json!({ "t": "display" });
                if let Some(o) = v.as_object() {
                    for (k, x) in o {
                        if matches!(k.as_str(), "gpu_upscale" | "gpu_sharpness" | "css_filter" | "integer_scale") {
                            q[k] = x.clone();
                        } else {
                            d[k] = x.clone();
                        }
                    }
                }
                if q.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
                    self.send_qual(ui, q);
                }
                ui.send(d);
            }
            let dels: Vec<String> = names.iter().map(|n| format!("✕ {n}")).collect();
            let items: Vec<(&str, Btn)> = dels.iter().map(|n| (n.as_str(), Btn::Normal)).collect();
            if let Some(i) = c.buttons(ui, &items) {
                ui.send_kv("qpreset_del", "name", json!(names[i]));
            }
        }
        let name = ui.edit(E_QP_NAME, Rect::new(c.x, c.y, c.w * 0.4, 28.0), "", "プリセットの名前（例：2D 立ち絵くっきり）");
        let br = Rect::new(c.x + c.w * 0.4 + 8.0, c.y, c.w * 0.6 - 8.0, 28.0);
        let (i, _) = ui.button_row(br.x, br.y, br.w, &[("💾 今の画質を保存", Btn::Normal), ("📤 書き出し", Btn::Normal), ("📥 読み込み", Btn::Normal)], 28.0);
        match i {
            Some(0) => {
                ui.send_kv("qpreset_save", "name", json!(name.trim()));
                ui.set_edit(E_QP_NAME, "");
            }
            Some(1) => ui.send_t("qpreset_export"),
            Some(2) => ui.send_t("qpreset_import"),
            _ => {}
        }
        c.gap(36.0);
        c.h3(ui, "色味・明るさ・ナイトモード（夜間プレイ／ブルーライト軽減）");
        // v1.5.0（B-05）
        if b(&s["hdr_on"]) {
            c.banner(ui, "この PC は HDR で表示しています。ゲームが白っぽい・くすんで見えるときは下の「HDR 向けの補正」を下げてみてください（GPU 超解像が動いているときに効きます）。", false);
        }
        let o = c.slider(ui, 0x5118, "HDR 補正・明るさ", n(&s["hdr_gain"], 100) as f64, 50.0, 150.0, 5.0, "%");
        if let Some(v) = o.committed {
            ui.send_kv("display", "hdr_gain", json!(v as i64));
        }
        let o = c.slider(ui, 0x5119, "HDR 補正・ガンマ", n(&s["hdr_gamma"], 100) as f64, 70.0, 130.0, 5.0, "%");
        if let Some(v) = o.committed {
            ui.send_kv("display", "hdr_gamma", json!(v as i64));
        }
        for (i, (k, label, min, max, step)) in
            [("color_brightness", "明るさ", -30.0, 30.0, 2.0), ("color_contrast", "コントラスト", -30.0, 30.0, 2.0), ("color_saturation", "彩度", -50.0, 50.0, 5.0), ("color_warmth", "暖色(ナイト)", 0.0, 100.0, 5.0)]
                .iter()
                .enumerate()
        {
            let o = c.slider(ui, 0x5110 + i as u64, label, n(&s[*k], 0) as f64, *min, *max, *step, "%");
            if let Some(v) = o.committed {
                ui.send_kv("display", k, json!(v as i64));
            }
        }
        match c.buttons(ui, &[("色味リセット", Btn::Normal), ("🎨 鮮やか（アプリ版風）", Btn::Normal)]) {
            Some(0) => ui.send(json!({ "t": "display", "color_brightness": 0, "color_contrast": 0, "color_saturation": 0, "color_warmth": 0 })),
            // ブラウザ版の黒浮き・眠い発色を補正（コントラスト +6% / 彩度 +8% / 少し締める）
            Some(_) => ui.send(json!({ "t": "display", "color_brightness": -2, "color_contrast": 6, "color_saturation": 8, "color_warmth": 0 })),
            None => {}
        }
        c.h3(ui, "表示比率・軽量フィルタ＆整数倍スケーリング（超軽量）");
        let st = b(&s["stretch_fill"]);
        if let Some(i) = c.choices(ui, "表示比率：", &["★ 標準（縦横比維持・黒枠あり）", "引き伸ばし（黒枠なし）"], Some(st as usize)) {
            ui.send_kv("display", "stretch_fill", json!(i == 1));
        }
        let cf = ["off", "pixelated"];
        if let Some(i) = c.choices(ui, "フィルタ：", &["オフ", "ドット絵くっきり"], cf.iter().position(|x| Some(*x) == s["css_filter"].as_str())) {
            self.send_qual(ui, json!({ "css_filter": cf[i] }));
        }
        let is = b(&s["integer_scale"]);
        if c.chk(ui, "整数倍スケーリング（1x / 2x に揃える ※通常は OFF 推奨）", is, None) {
            self.send_qual(ui, json!({ "integer_scale": !is }));
        }
        c.h3(ui, "最適解像度・ウィンドウサイズ＆音声");
        let opt = format!("★ このゲームの最適解像度（{}×{}・{}）", n(&s["opt_w"], 1600), n(&s["opt_h"], 900), s["res_target_label"].as_str().unwrap_or("FHD基準"));
        if c.buttons(ui, &[(&opt, Btn::Normal)]).is_some() {
            ui.send_kv("scale", "value", json!("optimal"));
        }
        let ao = b_def(&s["auto_optimal_res"], true);
        if c.chk(ui, "ゲーム起動・切替時に各ゲームの最適解像度へ自動調整する", ao, None) {
            ui.send_kv("display", "auto_optimal_res", json!(!ao));
        }
        let rt = ["fhd", "wqhd", "4k"];
        if let Some(i) = c.choices(ui, "基準モニタ：", &["FHD (標準)", "WQHD", "4K"], rt.iter().position(|x| *x == s["res_target"].as_str().unwrap_or("fhd"))) {
            ui.send_kv("display", "res_target", json!(rt[i]));
        }
        let fs = b(&s["fullscreen"]);
        let sc = ["0.5", "0.75", "1", "1.25", "1.5", "max", "full"];
        if let Some(i) = c.buttons(ui, &[("小窓 50%", Btn::Normal), ("75%", Btn::Normal), ("100% (等倍)", Btn::Normal), ("125%", Btn::Normal), ("150%", Btn::Normal), ("最大化", Btn::Normal), ("フルスクリーン (F11)", if fs { Btn::On } else { Btn::Normal })]) {
            ui.send_kv("scale", "value", json!(sc[i]));
        }
        let al = b(&s["kit"]["aspect_lock"]);
        if c.chk(ui, "窓の縦横比をゲームに合わせて固定する（枠をドラッグしても黒い帯が出ない・単体表示と分離ウィンドウ）", al, Some(tag_now())) {
            ui.send_kv("kit_set", "aspect_lock", json!(!al));
        }
        let muted = b(&s["muted"]);
        if c.buttons(ui, &[(if muted { "🔇 ミュート中 (F4)" } else { "🔊 音声ON (F4)" }, if muted { Btn::On } else { Btn::Normal })]).is_some() {
            ui.send_kv("display", "muted", json!(!muted));
        }
        let o = c.slider(ui, 0x5120, "音量", n(&s["volume"], 100) as f64, 0.0, 100.0, 5.0, "%");
        if let Some(v) = o.committed {
            ui.send_kv("display", "volume", json!(v as i64));
        }
        let mi = b_def(&s["master_volume_internal"], true);
        if c.chk(ui, "全体音量はアプリの中だけで調整する（他のアプリ・WebView2 の音量に影響しない・おすすめ）", mi, Some(tag_now())) {
            ui.send_kv("display", "master_volume_internal", json!(!mi));
        }
        for (k, label, def) in [
            ("auto_mute_bg", "裏に回ったら自動ミュート", false),
            ("mute_inactive_games", "選択中のゲームだけ音を鳴らす（裏のゲームは消音か、下の音量まで下げる）", false),
            ("always_on_top", "常に手前に表示 (F3)", false),
            ("show_keybar", "下部キーバーを表示", true),
        ] {
            let on = b_def(&s[k], def);
            if c.chk(ui, label, on, None) {
                ui.send_kv("display", k, json!(!on));
            }
        }
        if b(&s["mute_inactive_games"]) {
            let o = c.slider(ui, 0x5122, "裏のゲームの音量", n(&s["duck_inactive_pct"], 0) as f64, 0.0, 80.0, 5.0, "%");
            if let Some(v) = o.committed {
                ui.send_kv("display", "duck_inactive_pct", json!(v as i64));
            }
        }
        let bc = s["bar_color"].as_str().unwrap_or("");
        let bars: [(&str, &str); 4] = [("余白 黒", ""), ("グリーンバック", "#00b140"), ("ブルーバック", "#0047bb"), ("暗い紺", "#10182a")];
        let bl: Vec<(String, Btn)> = bars.iter().map(|(l, v)| (l.to_string(), if bc == *v { Btn::On } else { Btn::Normal })).collect();
        let br: Vec<(&str, Btn)> = bl.iter().map(|(l, b)| (l.as_str(), *b)).collect();
        if let Some(i) = c.buttons(ui, &br) {
            ui.send_kv("display", "bar_color", json!(bars[i].1));
        }
        // v1.6.0（⑥）夜のプロファイル
        let no = b(&s["night_on"]);
        let nlbl = if b(&s["night_active"]) { "夜のプロファイル（いま夜の設定・ナイトモード／音量 30%／裏の FPS 15）" } else { "夜のプロファイル（時間帯の間だけナイトモード・音量 30%・裏の FPS 15。出たら元に戻す）" };
        if c.chk(ui, nlbl, no, None) {
            ui.send_kv("display", "night_on", json!(!no));
        }
        if no {
            let o = c.slider(ui, 0x5123, "夜の始まり", n(&s["night_start"], 23) as f64, 0.0, 23.0, 1.0, " 時");
            if let Some(v) = o.committed {
                ui.send_kv("display", "night_start", json!(v as i64));
            }
            let o = c.slider(ui, 0x5124, "夜の終わり", n(&s["night_end"], 6) as f64, 0.0, 23.0, 1.0, " 時");
            if let Some(v) = o.committed {
                ui.send_kv("display", "night_end", json!(v as i64));
            }
        }
        let o = c.slider(ui, 0x5121, "ウィンドウ透明度", n(&s["win_opacity"], 100) as f64, 30.0, 100.0, 5.0, "%");
        if let Some(v) = o.committed {
            ui.send_kv("display", "win_opacity", json!(v as i64));
        }
        let ct = b(&s["click_through"]);
        ui.tip(Rect::new(c.x, c.y, c.w * 0.6, 28.0), "有効中は背後のアプリをそのまま操作できます（解除は Ctrl+Shift+T またはトレイ右クリック）");
        if c.buttons(ui, &[(if ct { "👻 クリック透過中（Ctrl+Shift+T で解除）" } else { "👻 クリック透過（背後のアプリを操作）" }, if ct { Btn::On } else { Btn::Normal })]).is_some() {
            ui.send_kv("display", "click_through", json!(!ct));
        }
        if b(&s["in_game"]) {
            c.h3(ui, &format!("現在のゲーム解像度・余白（{gname}：{}×{}）", n(&s["cur_w"], 0), n(&s["cur_h"], 0)));
            let pres = [(0, 0, 0), (960, 640, 5), (1136, 640, 0), (1200, 720, 0), (1280, 720, 0), (1600, 900, 0)];
            if let Some(i) = c.buttons(ui, &[("自動検出", Btn::Normal), ("960×640", Btn::Normal), ("1136×640", Btn::Normal), ("1200×720", Btn::Normal), ("1280×720", Btn::Normal), ("1600×900", Btn::Normal)]) {
                let (w, h, ox) = pres[i];
                ui.send(json!({ "t": "game_metrics", "width": w, "height": h, "offset_x": ox, "offset_y": 0 }));
            }
            let mut hs = HStack::new(Rect::new(c.x, c.y, c.w, 28.0), 28.0, 6.0);
            let mut vals = [0i64; 4];
            for (i, (id, label, key)) in [(E_GW, "幅", "cur_w"), (E_GH, "高さ", "cur_h"), (E_OX, "左余白", "cur_ox"), (E_OY, "上余白", "cur_oy")].iter().enumerate() {
                let lw = ui.measure(label, theme::FS, false) + 6.0;
                ui.text(hs.next(lw), label, theme::FS, theme::TEXT, false, 0);
                let init = n(&s[*key], 0).to_string();
                let t = ui.edit(*id, hs.next(70.0), &init, "0");
                if !self.edits_seeded || self.synced_vals.get(id).map(String::as_str) != Some(init.as_str()) {
                    ui.set_edit(*id, &init);
                    self.synced_vals.insert(*id, init);
                }
                vals[i] = t.trim().parse().unwrap_or(0);
            }
            self.edits_seeded = true;
            let bw = ui.btn_w("このゲームに保存", theme::FS);
            if ui.button(hs.next(bw), "このゲームに保存", Btn::Normal) {
                ui.send(json!({ "t": "game_metrics", "width": vals[0], "height": vals[1], "offset_x": vals[2], "offset_y": vals[3] }));
            }
            c.gap(hs.height() + 6.0);
        }
    }

    fn perf(&mut self, ui: &mut Ui, c: &mut Col) {
        let s = self.data.clone();
        c.note(ui, "迷ったら「おすすめ（自動設定）」を押してください。項目は個別に ON/OFF できます。");
        let presets = ["recommended", "ultra_light", "low_mem"];
        if let Some(i) = c.choices(ui, "", &["おすすめ（自動設定）", "超軽量（監視オフ）", "省メモリ優先"], presets.iter().position(|p| Some(*p) == s["preset"].as_str())) {
            ui.send_kv("preset", "name", json!(presets[i]));
        }
        if b(&s["needs_restart"]) {
            c.banner(ui, "「再起動」ラベルの項目を変更しました。アプリを閉じてもう一度起動すると反映されます。", true);
        }
        for (k, label, rst) in [
            ("hide_outer_dom", "DMM 外枠を完全非表示（display:none）＋監視タイマー停止", false),
            ("no_clip_path", "clip-path を外して黒枠カバー描画＋即時適用", false),
            ("strip_outer_iframes", "DMM 外枠の不要なサブ枠・広告計測を止める", false),
            ("split_services", "ネットワークと音声をブラウザ本体から分離（推奨）", true),
            ("split_renderer", "タブごとにレンダラープロセスを分離（推奨）", true),
            ("no_cdp_watch", "通信監視(CDP)を切る", true),
            ("runtime_log", "スクリプトエラー監視（Runtime.enable）を有効にする（調査用）", true),
        ] {
            let on = b(&s[k]);
            if c.chk(ui, label, on, Some(if rst { tag_rst() } else { tag_now() })) {
                ui.send_kv("perf", k, json!(!on));
            }
        }
        if let Some(note) = crate::adblock::f9_note() {
            c.note(ui, note);
        }
        let ar = [0i64, 30, 60, 120];
        if let Some(i) = c.choices(ui, "固まり時の自動リロード：", &["オフ（手動 F5）", "30 秒", "60 秒", "120 秒"], pick(&ar, n(&s["auto_reload_secs"], 0))) {
            ui.send_kv("perf", "auto_reload_secs", json!(ar[i]));
        }
        c.h3(ui, "省メモリ＆マルチ起動の低負荷化");
        let mo = s["memory_opt"].clone();
        let st = &s["memory_opt_status"];
        c.note(
            ui,
            &format!(
                "表示中のゲーム・Multi-View のタイル・録画中やリプレイ待機中のゲームには何もしません。今の状態：裏で省メモリ中 {} 本 ／ 完全一時停止中 {} 本",
                n(&st["bg_light"], 0),
                n(&st["bg_suspended"], 0)
            ),
        );
        let dpi_pct = (s["dpi_scale"].as_f64().unwrap_or(1.0) * 100.0).round() as i64;
        let dpi_label = format!(
            "ゲーム画面を描画倍率 1.0 で描く（拡大率 125% 以上のとき RAM・VRAM を節約{}）",
            if dpi_pct > 100 { format!("／今の拡大率 {dpi_pct}%") } else { "／今は 100% なので効果なし".into() }
        );
        for (k, label, def, rst) in [
            ("force_dpi_1x", dpi_label.as_str(), true, false),
            ("background_trim_working_set", "裏へ回したゲームのメモリを 2 分後に Windows へ返す", true, false),
            ("background_eco_qos", "裏へ回したゲームを効率モード（EcoQoS）で動かす", true, false),
            ("low_memory_watchdog", "Windows のメモリが足りなくなったら、裏のゲームを待たずに省メモリにする（一時停止を許したゲームは一時停止）", false, false),
            ("multiview_inactive_eco_qos", "上級者向け：全体管理ビューで選んでいない FPS 15 以下のタイルを効率モードにする", false, false),
            ("disable_spare_renderer", "予備のレンダラープロセスを常駐させない", true, true),
        ] {
            let on = b_def(&mo[k], def);
            if c.chk(ui, label, on, Some(if rst { tag_rst() } else { tag_now() })) {
                ui.send_kv("memopt", k, json!(!on));
            }
        }
        let v8 = [0i64, 1024, 1280, 1536, 2048, 3072];
        if let Some(i) = c.choices(ui, "JavaScript のメモリ上限（再起動）：", &["指定しない", "1,024 MB", "1,280 MB", "1,536 MB", "2,048 MB（おすすめ）", "3,072 MB"], pick(&v8, n(&mo["v8_max_old_space_mb"], 2048))) {
            ui.send_kv("memopt", "v8_max_old_space_mb", json!(v8[i]));
        }
        let rf = [30i64, 0];
        if let Some(i) = c.choices(ui, "2 タイル以上のときのリプレイ待機 FPS：", &["30 fps まで（おすすめ）", "制限しない"], pick(&rf, n(&mo["multiview_replay_fps_cap"], 30))) {
            ui.send_kv("memopt", "multiview_replay_fps_cap", json!(rf[i]));
        }
        if b(&s["in_game"]) {
            let gmo = s["game_memory_opt"].clone();
            c.note(ui, &format!("このゲーム（{}）だけの設定：", s["game_name"].as_str().unwrap_or("")));
            let cur = match gmo["force_dpi_1x"].as_bool() {
                None => 0,
                Some(true) => 1,
                Some(false) => 2,
            };
            if let Some(i) = c.choices(ui, "描画倍率 1.0：", &["共通設定に従う", "ON", "OFF"], Some(cur)) {
                let v = match i {
                    1 => json!(true),
                    2 => json!(false),
                    _ => Value::Null,
                };
                ui.send_kv("game_memopt", "force_dpi_1x", json!(v));
            }
            let on = b(&gmo["allow_background_suspend"]);
            if c.chk(ui, "裏へ回して 30 秒たったら完全に一時停止する（裏で周回するゲームは OFF のまま）", on, Some(tag_now())) {
                ui.send_kv("game_memopt", "allow_background_suspend", json!(!on));
            }
        }
        c.h3(ui, "メモリリーク対策（GC・キャッシュ解放・上限監視）");
        let ram = s["cur_mem_mb"].as_i64().map(mb).unwrap_or_else(|| "計測中…".into());
        let vram = n(&s["cur_vram_mb"], 0);
        c.note(ui, &format!("RAM：{ram}{}", if vram > 0 { format!(" ／ VRAM：{}", mb(vram)) } else { String::new() }));
        if c.buttons(ui, &[("🧹 今すぐメモリ解放（リロードなし）", Btn::Normal)]).is_some() {
            self.purge_msg = "🧹 解放中…".into();
            ui.send_t("mem_purge");
        }
        if !self.purge_msg.is_empty() {
            let m = self.purge_msg.clone();
            ui.text(Rect::new(c.x, c.y, c.w, 20.0), &m, theme::FS, theme::hex(0x8FF5BE), true, 0);
            c.gap(24.0);
        }
        let gc = [0i64, 5, 10, 15, 30];
        if let Some(i) = c.choices(ui, "定期メモリ解放：", &["オフ", "5 分", "10 分（推奨）", "15 分", "30 分"], pick(&gc, n(&s["mem_gc_mins"], 10))) {
            ui.send_kv("perf", "mem_gc_mins", json!(gc[i]));
        }
        let lim = [0i64, 2000, 3000, 4000, 6000, 8000, 12000, 16000];
        if let Some(i) = c.choices(ui, "RAM 上限しきい値：", &["オフ", "2 GB", "3 GB", "4 GB（推奨）", "6 GB", "8 GB", "12 GB", "16 GB"], pick(&lim, n(&s["mem_limit_mb"], 4000))) {
            ui.send_kv("perf", "mem_limit_mb", json!(lim[i]));
        }
        let gpu = if s["gpu_name"].as_str().unwrap_or("").is_empty() { String::new() } else { format!(" — {} / VRAM {}", s["gpu_name"].as_str().unwrap_or(""), mb(n(&s["gpu_vram_mb"], 0))) };
        let off_label = format!("GPU / VRAM 優先オフロード（2D描画・動画デコードを VRAM へ任せる{gpu}）");
        for (k, label, def, rst) in [
            ("bg_low_memory", "裏へ回したゲームを低メモリ・休止モードにする（周回が止まる場合は OFF）", false, false),
            ("keep_bg_active", "非アクティブ時も常時動作させる（重いときは OFF）", true, false),
            ("gpu_vram_offload", off_label.as_str(), true, true),
            ("mem_auto_reload", "上限超過＋メモリ解放後も下がらない場合は自動で読み直す（放置周回向け）", false, false),
        ] {
            let on = b_def(&s[k], def);
            if c.chk(ui, label, on, Some(if rst { tag_rst() } else { tag_now() })) {
                ui.send_kv("perf", k, json!(!on));
            }
        }
        c.h3(ui, "ブラウザ高速化（v1.1・再起動で反映）");
        let bsp = s["browser_speed"].clone();
        for (k, label, def) in [
            ("disable_win_occlusion", "別の窓の裏に隠れてもゲームを止めない（Windows の隠蔽判定を切る）", true),
            ("enable_quic", "HTTP/3（QUIC）で画像・データを読む", true),
            ("enable_zero_copy", "zero-copy（CPU→GPU のコピーを減らす。AMD で複数の動画が止まるときは OFF）", false),
        ] {
            let on = b_def(&bsp[k], def);
            if c.chk(ui, label, on, Some(tag_rst())) {
                ui.send_kv("browser_speed", k, json!(!on));
            }
        }
        c.h3(ui, "裏のゲームの CPU を抑える（v1.0）");
        let ro = s["runtime_opt"].clone();
        let on = b_def(&ro["background_cpu_cap_enabled"], false);
        if c.chk(ui, "裏へ回したゲームの CPU 使用率に上限を付ける（表示に戻すとすぐ外します）", on, Some(tag_now())) {
            ui.send_kv("runtime_set", "background_cpu_cap_enabled", json!(!on));
        }
        let o = c.slider(ui, 0x5130, "CPU 上限", n(&ro["background_cpu_cap_percent"], 20) as f64, 10.0, 50.0, 5.0, "%");
        if let Some(v) = o.committed {
            ui.send_kv("runtime_set", "background_cpu_cap_percent", json!(v as i64));
        }
        let on = b_def(&ro["sync_webview_engine_mute"], true);
        if c.chk(ui, "消音中のゲームは音声エンジンも止める（録画中のゲームは止めません）", on, Some(tag_now())) {
            ui.send_kv("runtime_set", "sync_webview_engine_mute", json!(!on));
        }
        c.h3(ui, "DNS over HTTPS（名前の問い合わせの暗号化）");
        c.note(ui, "ゲームの画面（WebView2）は Windows の DNS の設定に従います。暗号化するときは Windows の「設定 → ネットワークとインターネット → (Wi-Fi / イーサネット) → DNS サーバーの割り当て」で「暗号化済みのみ (DNS over HTTPS)」を選んでください。暗号化を選んでいないときは、ブラウザが自動で Google の DNS に切り替えるのを止めています（遠いサーバーにつながって遅くなるのを防ぐため）。");
        c.h3(ui, "キャッシュ読み書きの引っかかり対策：Defender 除外（管理者 PowerShell）");
        c.note(ui, s["defender_cmd"].as_str().unwrap_or(""));
        if c.buttons(ui, &[("Defender 除外コマンドをコピー", Btn::Normal)]).is_some() {
            ui.send(json!({ "t": "copy_text", "text": s["defender_cmd"], "then": "copied_defender" }));
        }
    }

    fn guard(&mut self, ui: &mut Ui, c: &mut Col) {
        let s = self.data.clone();
        let fg = s["freeze_guard"].clone();
        c.note(ui, "ゲームが固まったときに自動で気づいて戻すための設定です。");
        c.h3(ui, "読み込みの進捗ゲージ（フリーズ見分け）");
        let lg = b_def(&s["show_loading_gauge"], true);
        if c.chk(ui, "データの読み込み中に「40 / 100」のようなゲージと件数・停滞警告を画面左下に表示する", lg, Some(tag_now())) {
            ui.send_kv("display", "show_loading_gauge", json!(!lg));
        }
        if b(&s["no_cdp_watch"]) {
            c.note(ui, "※ 現在「通信監視(CDP)を切る」が ON のため、読み込み進捗の件数は計測されません。");
        }
        c.h3(ui, "描画プロセスが落ちたとき");
        let on = b_def(&fg["auto_recover_gpu_exit"], true);
        if c.chk(ui, "GPU・描画プロセスが落ちたら自動で読み直す（うまくいかなければ描画方式を切り替え）", on, Some(tag_now())) {
            ui.send_kv("freeze_set", "auto_recover_gpu_exit", json!(!on));
        }
        c.h3(ui, "画面が止まったまま（描画の固まり）");
        let on = b_def(&fg["draw_hang_detect_enabled"], true);
        if c.chk(ui, "操作したのに画面も通信も動かないときに知らせる", on, Some(tag_now())) {
            ui.send_kv("freeze_set", "draw_hang_detect_enabled", json!(!on));
        }
        let o = c.slider(ui, 0x5140, "止まったとみなす時間", n(&fg["draw_hang_timeout_sec"], 20) as f64, 10.0, 120.0, 5.0, " 秒");
        if let Some(v) = o.committed {
            ui.send_kv("freeze_set", "draw_hang_timeout_sec", json!(v as i64));
        }
        let on = b(&fg["draw_hang_auto_reload"]);
        if c.chk(ui, "知らせるだけでなく自動で読み直す（録画中は読み直しません）", on, None) {
            ui.send_kv("freeze_set", "draw_hang_auto_reload", json!(!on));
        }
        c.h3(ui, "画面の復帰・定期的な読み直し");
        let on = b_def(&fg["resync_on_display_wake"], true);
        if c.chk(ui, "モニターの電源が戻った・ロック解除したら、ゲーム画面を描き直させる（黒画面対策）", on, Some(tag_now())) {
            ui.send_kv("freeze_set", "resync_on_display_wake", json!(!on));
        }
        let ph = [0i64, 3, 4, 6];
        if let Some(i) = c.choices(ui, "予防の読み直し：", &["しない", "3 時間ごと", "4 時間ごと", "6 時間ごと"], pick(&ph, n(&fg["preventive_reload_hours"], 0))) {
            ui.send_kv("freeze_set", "preventive_reload_hours", json!(ph[i]));
        }
        let im = [5i64, 10, 20, 30];
        if let Some(i) = c.choices(ui, "放置している時間がこれ以上のときだけ：", &["5 分", "10 分", "20 分", "30 分"], pick(&im, n(&fg["preventive_reload_idle_min"], 10))) {
            ui.send_kv("freeze_set", "preventive_reload_idle_min", json!(im[i]));
        }
        c.h3(ui, "メモリが増えたとき・使っていないタブ（どれも最初は OFF）");
        let mm = [0i64, 1536, 2048, 3072];
        if let Some(i) = c.choices(ui, "1 本のメモリがこれを超えたら読み直す：", &["しない", "1.5 GB", "2 GB", "3 GB"], pick(&mm, n(&fg["mem_swap_mb"], 0))) {
            ui.send_kv("freeze_set", "mem_swap_mb", json!(mm[i]));
        }
        c.note(ui, "録画中は読み直しません。表示中のゲームは、上の「放置している時間」より長く操作していないときだけ読み直します。");
        let on = b(&fg["lazy_restore"]);
        if c.chk(ui, "前回のゲームを開き直すとき、最後に見ていた 1 本だけ読み込む（ほかはゲーム一覧から開く）", on, None) {
            ui.send_kv("freeze_set", "lazy_restore", json!(!on));
        }
        let tm = [0i64, 30, 45, 60];
        if let Some(i) = c.choices(ui, "見ていないタブを閉じる：", &["しない", "30 分", "45 分", "60 分"], pick(&tm, n(&fg["idle_tab_close_min"], 0))) {
            ui.send_kv("freeze_set", "idle_tab_close_min", json!(tm[i]));
        }
        c.note(ui, "録画中・タイマーを付けたゲーム・省メモリで保護中のゲームは閉じません。");
        if b(&s["in_game"]) {
            c.h3(ui, &format!("このゲーム（{}）の描画方式", s["game_name"].as_str().unwrap_or("")));
            game_runtime_rows(ui, c, &s["game_runtime_opt"], None);
        }
    }

    fn rec(&mut self, ui: &mut Ui, c: &mut Col) {
        let s = self.data.clone();
        let rc = s["recording_cfg"].clone();
        let rrb = rc["replay_buffer"].clone();
        let st = s["recording_state"].clone();
        let caps = s["recording_caps"].clone();
        let rec_on = b(&st["is_recording"]);
        let rep_on = b(&st["replay_active"]);
        let status = if rec_on {
            let e = n(&st["elapsed_secs"], 0);
            let l = n(&st["limit_secs"], 0);
            format!(
                "● 録画中 ({}:{:02}{} ・ {} {} fps)",
                e / 60,
                e % 60,
                if l > 0 { format!(" / {}:{:02}", l / 60, l % 60) } else { " 無制限".into() },
                st["codec_badge"].as_str().unwrap_or(""),
                n(&st["fps"], 30)
            )
        } else if rep_on {
            format!("↺ リプレイ待機中 (蓄積 {} 秒 / RAM {})", n(&st["replay_buffered_secs"], 0), mb(n(&st["replay_memory_mb"], 0)))
        } else {
            "待機オフ".into()
        };
        c.banner(ui, &format!("状態：{status}"), rec_on);
        match c.buttons(
            ui,
            &[
                (if rec_on { "■ 録画停止＆保存 (Shift+F10)" } else { "● 動画録画開始 (Shift+F10)" }, if rec_on { Btn::Rec } else { Btn::Normal }),
                (if rep_on { "↺ リプレイ待機 OFF" } else { "↺ リプレイ待機 ON (Ctrl+Shift+F10)" }, if rep_on { Btn::On } else { Btn::Normal }),
                ("💾 今すぐリプレイ保存 (Alt+F10)", Btn::Normal),
            ],
        ) {
            Some(0) => ui.send_t("toggle_video_rec"),
            Some(1) => ui.send_t("toggle_replay_buffer"),
            Some(_) if rep_on => ui.send_t("save_replay"),
            _ => {}
        }
        let full = rec_on && st["target_sid"].is_null();
        if c.buttons(ui, &[(if full { "■ 全画面録画を停止して保存" } else { "🎬 全画面録画（窓の中身をまるごと・全体管理ビューなら全タイルごと）" }, if full { Btn::Rec } else { Btn::Normal })]).is_some() {
            ui.send_t("toggle_full_rec");
        }
        c.note(ui, "ゲームごとに録るときは、全体管理ビューのタイルの「● 録画」を押します。録画中でも別のタイルの「● 録画」で、ゲームごとの録画を同時に何本でも足せます（ゲームごとに別ファイル）。");
        c.h3(ui, "通常録画時間（MP4 音声付き）・リプレイバッファ");
        let durs = ["preset_15s", "preset_30s", "preset_45s", "preset_60s", "custom", "unlimited"];
        let dl = ["15 秒", "30 秒", "45 秒", "60 秒", "カスタム", "無制限"];
        let dm = rc["duration_mode"].as_str().unwrap_or("preset_30s");
        if let Some(i) = c.choices(ui, "録画時間：", &dl, durs.iter().position(|d| *d == dm)) {
            ui.send_kv("recording_cfg", "duration_mode", json!(durs[i]));
        }
        if dm == "custom" {
            if let Some(v) = num_row(ui, c, E_REC_CUST, "カスタム時間（61〜3600 秒）：", n(&rc["custom_duration_sec"], 180)) {
                ui.send_kv("recording_cfg", "custom_duration_sec", json!(v));
            }
        }
        let rm = rrb["duration_mode"].as_str().unwrap_or("preset_30s");
        if let Some(i) = c.choices(ui, "リプレイ（直前 N 秒）：", &dl[..5], durs[..5].iter().position(|d| *d == rm)) {
            ui.send_nested("recording_cfg", "replay_buffer", "duration_mode", json!(durs[i]));
        }
        if rm == "custom" {
            if let Some(v) = num_row(ui, c, E_REP_CUST, "リプレイカスタム（10〜300 秒）：", n(&rrb["custom_duration_sec"], 90)) {
                ui.send_nested("recording_cfg", "replay_buffer", "custom_duration_sec", json!(v));
            }
        }
        let o = c.slider(ui, 0x5150, "RAM 上限ガード", n(&rrb["max_memory_mb"], 256) as f64, 64.0, 1024.0, 32.0, " MB");
        if let Some(v) = o.committed {
            ui.send_nested("recording_cfg", "replay_buffer", "max_memory_mb", json!(v as i64));
        }
        for (k, label, def) in [("auto_start_on_game_launch", "ゲーム起動時にリプレイバッファを自動開始する", false), ("clear_on_boss_key", "ボスキー（Ctrl+Shift+B）時に RAM 上のバッファも即時クリアする", true)] {
            let on = b_def(&rrb[k], def);
            if c.chk(ui, label, on, None) {
                ui.send_nested("recording_cfg", "replay_buffer", k, json!(!on));
            }
        }
        c.h3(ui, "フレームレート (FPS 30〜60)・動画コーデック (AV1 / H.264)");
        let fps = n(&rc["fps"], 30).clamp(30, 60);
        let o = c.slider(ui, 0x5151, "録画 FPS", fps as f64, 30.0, 60.0, 1.0, " fps");
        if let Some(v) = o.committed {
            ui.send_kv("recording_cfg", "fps", json!(v as i64));
        }
        let fv = [30i64, 45, 60];
        if let Some(i) = c.choices(ui, "", &["30 fps", "45 fps", "60 fps"], pick(&fv, fps)) {
            ui.send_kv("recording_cfg", "fps", json!(fv[i]));
        }
        let on = b_def(&rc["override_game_fps_limit"], true);
        if c.chk(ui, "録画／リプレイ中はゲーム側 FPS 上限を一時的に録画 FPS 以上へ自動引き上げ", on, None) {
            ui.send_kv("recording_cfg", "override_game_fps_limit", json!(!on));
        }
        let codecs = ["auto", "av1", "h264"];
        if let Some(i) = c.choices(ui, "動画コーデック：", &["自動（AV1優先→H.264）", "AV1（高圧縮）", "H.264（最高互換）"], codecs.iter().position(|x| Some(*x) == rc["codec"].as_str().or(Some("auto")))) {
            ui.send_kv("recording_cfg", "codec", json!(codecs[i]));
        }
        if c.buttons(ui, &[("🔍 エンコーダーを再検出", Btn::Normal)]).is_some() {
            ui.send_t("recording_probe");
        }
        let mut hs = HStack::new(Rect::new(c.x, c.y, c.w, 20.0), 20.0, 4.0);
        let badges = [
            if b(&caps["mf_hw_av1"]) { (format!("HW AV1可 ({})", caps["mf_hw_av1_name"].as_str().unwrap_or("GPU")), true) } else { ("HW AV1非対応".to_string(), false) },
            if b(&caps["mf_hw_h264"]) { (format!("HW H.264可 ({})", caps["mf_hw_h264_name"].as_str().unwrap_or("GPU")), true) } else { ("SW H.264".to_string(), false) },
            if b(&caps["ffmpeg_exe"]) { (format!("ffmpeg検出 ({})", caps["ffmpeg_av1_encoder"].as_str().unwrap_or("標準")), true) } else { ("ffmpeg未導入".to_string(), false) },
        ];
        for (t, ok) in &badges {
            let w = ui.measure(t, theme::FS_SMALL, true) + 12.0;
            let r = hs.next(w);
            ui.badge(r.x, r.y, t, if *ok { theme::BTN } else { theme::hex(0x523A16) }, if *ok { theme::TEXT } else { theme::hex(0xFFD27F) });
        }
        c.gap(hs.height() + 6.0);
        let on = b_def(&rc["fallback_to_h264"], true);
        if c.chk(ui, "AV1 エンコーダー未検出／初期化失敗時は H.264 へ安全に自動切替する", on, None) {
            ui.send_kv("recording_cfg", "fallback_to_h264", json!(!on));
        }
        if let Some(v) = text_row(ui, c, E_FFMPEG, "外部 ffmpeg.exe：", rc["ffmpeg_path"].as_str().unwrap_or(""), "空欄で自動検出", &mut self.synced_vals) {
            ui.send_kv("recording_cfg", "ffmpeg_path", json!(v));
        }
        if c.buttons(ui, &[("ffmpeg.exe を選ぶ…", Btn::Normal)]).is_some() {
            ui.send_t("browse_ffmpeg_path");
        }
        c.h3(ui, "画質・音声・保存先");
        let qs = ["light", "standard", "high", "custom"];
        let q = rc["quality"].as_str().unwrap_or("standard");
        if let Some(i) = c.choices(ui, "画質プリセット：", &["軽量", "標準", "高画質", "カスタム Mbps"], qs.iter().position(|x| *x == q)) {
            ui.send_kv("recording_cfg", "quality", json!(qs[i]));
        }
        if q == "custom" {
            if let Some(v) = num_row(ui, c, E_KBPS, "カスタム映像ビットレート（kbps）：", n(&rc["custom_bitrate_kbps"], 8000)) {
                ui.send_kv("recording_cfg", "custom_bitrate_kbps", json!(v));
            }
        }
        for (k, label) in [("record_audio", "音声を録音する（WASAPI 対象プロセスループバック 48kHz AAC）"), ("capture_upscaled", "GPU 超解像 ON 時は超解像後の映像を録画する")] {
            let on = b_def(&rc[k], true);
            if c.chk(ui, label, on, None) {
                ui.send_kv("recording_cfg", k, json!(!on));
            }
        }
        if let Some(v) = text_row(ui, c, E_RECDIR, "保存先：", rc["output_dir"].as_str().unwrap_or(""), s["recording_dir"].as_str().unwrap_or(""), &mut self.synced_vals) {
            ui.send_kv("recording_cfg", "output_dir", json!(v));
        }
        match c.buttons(ui, &[("保存先を変更…", Btn::Normal), ("録画を開く", Btn::Normal), ("リプレイを開く", Btn::Normal)]) {
            Some(0) => ui.send_t("browse_recording_dir"),
            Some(1) => ui.send_kv("open_dir", "which", json!("recordings")),
            Some(_) => ui.send_kv("open_dir", "which", json!("replays")),
            None => {}
        }
        if let Some(v) = num_row(ui, c, E_DISK, "空き容量がこれ未満で自動停止（MB）：", n(&rc["min_free_disk_mb"], 1024)) {
            ui.send_kv("recording_cfg", "min_free_disk_mb", json!(v));
        }
    }

    fn tools(&mut self, ui: &mut Ui, c: &mut Col) {
        let s = self.data.clone();
        let kit = s["kit"].clone();
        c.h3(ui, "📋 サイドパネル・コマンドパレット・通知（v1.3.0）");
        c.note(ui, "サイドパネル：タイマー（残り時間順）・スタミナ全回復・デイリー／ウィークリー・周回とメモ（CSV）・通信の遅れ。Ctrl+K で名前から何でも実行、Ctrl+Shift+L で周回 ＋1。");
        let open = b(&kit["panel_open"]);
        if c.buttons(ui, &[(if open { "サイドパネルを閉じる" } else { "📋 サイドパネルを開く" }, if open { Btn::On } else { Btn::Normal })]).is_some() {
            ui.send_kv("kit_set", "panel_open", json!(!open));
        }
        for (k, label, def) in [
            ("dnd_rec", "録画・リプレイ待機中は通知（トースト・通知音・窓の点滅）を出さない", true),
            ("dnd_manual", "通知のおやすみ（すべての通知を止める）", false),
            ("pre_notify", "タイマーが終わる 1 分前にも知らせる", true),
        ] {
            let on = b_def(&kit[k], def);
            if c.chk(ui, label, on, Some(tag_now())) {
                ui.send_kv("kit_set", k, json!(!on));
            }
        }
        c.h3(ui, "☁ 同期フォルダへ設定とメモを写す（OneDrive・Google ドライブなど）");
        let md = kit["mirror_dir"].as_str().unwrap_or("");
        c.note(ui, &format!("今の同期フォルダ：{}", if md.is_empty() { "使わない" } else { md }));
        c.note(ui, "写すのは設定・ゲーム一覧・タイマー・ワークスペース・デイリー／周回の記録だけです。ログイン情報（cookies.dpapi）とログは写しません。変わったものを 1 分ごとに「BrowserGameLauncher-backup」フォルダへ写します（旧名の「PlayCockpit-backup」があれば、その名前を変えて使います）。");
        if let Some(i) = c.buttons(ui, &[("📂 フォルダを選ぶ", Btn::Normal), ("今すぐ写す", Btn::Normal), ("使わない", Btn::Normal)]) {
            match i {
                0 => ui.send_t("browse_mirror_dir"),
                1 => ui.send_t("mirror_now"),
                _ => ui.send_kv("kit_set", "mirror_dir", json!("")),
            }
        }
        c.h3(ui, "⏰ タイマー＆自動メンテリロード（遠征・スタミナ・04:05更新対応）");
        let lbl = ui.edit(E_TM_LBL, Rect::new(c.x, c.y, c.w * 0.5, 28.0), "", "ラベル（例：遠征帰還 / メンテ更新）");
        let (q, _) = ui.button_row(c.x + c.w * 0.5 + 8.0, c.y, c.w * 0.5 - 8.0, &[("+15 分", Btn::Normal), ("+30 分", Btn::Normal), ("+1 時間", Btn::Normal), ("+3 時間", Btn::Normal)], 28.0);
        c.gap(36.0);
        let games = s["all_games"].as_array().cloned().unwrap_or_default();
        let mut gl: Vec<String> = vec!["指定なし（通知だけ）".into()];
        gl.extend(games.iter().map(|g| g["name"].as_str().unwrap_or("").to_string()));
        let glr: Vec<&str> = gl.iter().map(|s| s.as_str()).collect();
        if let Some(i) = c.choices(ui, "対象：", &glr, Some(self.tm_game.min(glr.len() - 1))) {
            self.tm_game = i;
        }
        let acts = ["notify", "reload_game", "reload_all"];
        if let Some(i) = c.choices(ui, "発火したら：", &["通知のみ", "対象ゲームを再読込", "起動中すべて再読込"], Some(self.tm_act)) {
            self.tm_act = i;
        }
        if c.chk(ui, "発火時に前面表示", self.tm_focus, None) {
            self.tm_focus = !self.tm_focus;
        }
        let gkey = if self.tm_game == 0 { String::new() } else { games.get(self.tm_game - 1).and_then(|g| g["key"].as_str()).unwrap_or("").to_string() };
        let opts = json!({ "game_key": gkey, "action": acts[self.tm_act], "auto_focus": self.tm_focus });
        let with = |mut v: Value| {
            for (k, x) in opts.as_object().unwrap() {
                v[k] = x.clone();
            }
            v
        };
        if let Some(i) = q {
            ui.send(with(json!({ "t": "timer_add", "kind": "countdown", "mins": ([15, 30, 60, 180][i]), "label": lbl.trim() })));
        }
        let mut hs = HStack::new(Rect::new(c.x, c.y, c.w, 28.0), 28.0, 6.0);
        ui.text(hs.next(70.0), "任意分数：", theme::FS, theme::TEXT, false, 0);
        let mins = ui.edit(E_TM_MIN, hs.next(60.0), "20", "20");
        let bw = ui.btn_w("セット", theme::FS);
        if ui.button(hs.next(bw), "セット", Btn::Normal) {
            let m: i64 = mins.trim().parse().unwrap_or(20).clamp(1, 1440);
            ui.send(with(json!({ "t": "timer_add", "kind": "countdown", "mins": m, "label": lbl.trim() })));
        }
        ui.text(hs.next(80.0), "毎日時刻：", theme::FS, theme::TEXT, false, 0);
        let tm = ui.edit(E_TM_TIME, hs.next(70.0), "04:05", "04:05");
        let bw = ui.btn_w("毎日追加", theme::FS);
        if ui.button(hs.next(bw), "毎日追加", Btn::Normal) {
            let (h, m) = parse_hhmm(&tm).unwrap_or((4, 5));
            ui.send(with(json!({ "t": "timer_add", "kind": "daily", "hour": h, "minute": m, "label": lbl.trim() })));
        }
        let bw = ui.btn_w("🔄 毎日04:05全再読込", theme::FS);
        if ui.button(hs.next(bw), "🔄 毎日04:05全再読込", Btn::Normal) {
            ui.send(json!({ "t": "timer_add", "kind": "daily", "hour": 4, "minute": 5, "label": "毎日定期リロード", "game_key": "", "action": "reload_all", "auto_focus": false }));
        }
        c.gap(hs.height() + 6.0);
        let timers = s["timers"].as_array().cloned().unwrap_or_default();
        if timers.is_empty() {
            c.note(ui, "登録中のタイマーはありません（遠征・スタミナ・日課更新・メンテ明け再読込に便利です）");
        }
        for t in &timers {
            let id = n(&t["id"], 0);
            let en = b(&t["enabled"]);
            let desc = if t["kind"].as_str() == Some("daily") {
                format!("毎日 {:02}:{:02}", n(&t["hour"], 0), n(&t["minute"], 0))
            } else if en {
                format!("あと {}", fmt_remain(n(&t["remaining_secs"], 0)))
            } else {
                "完了".into()
            };
            let gname = t["game_key"].as_str().filter(|k| !k.is_empty()).map(|k| {
                games.iter().find(|g| g["key"].as_str() == Some(k)).and_then(|g| g["name"].as_str()).unwrap_or(k).to_string()
            });
            let act = match t["action"].as_str() {
                Some("reload_game") => " 🔄対象再読込",
                Some("reload_all") => " 🔄全再読込",
                _ => "",
            };
            let r = Rect::new(c.x, c.y, c.w, 30.0);
            let hov = ui.hover(r);
            ui.round(r, 6.0, if hov { theme::PANEL_HOVER } else { theme::PANEL });
            ui.text(
                Rect::new(r.x + 8.0, r.y, r.w - 150.0, 30.0),
                &format!("{}（{desc}）{}{act}{}", t["label"].as_str().unwrap_or(""), gname.map(|g| format!(" [{g}]")).unwrap_or_default(), if b(&t["auto_focus"]) { " 前面化" } else { "" }),
                theme::FS,
                theme::TEXT,
                false,
                0,
            );
            if ui.button(Rect::new(r.right() - 140.0, r.y + 3.0, 60.0, 24.0), if en { "ON" } else { "OFF" }, if en { Btn::On } else { Btn::Normal }) {
                ui.send_kv("timer_toggle", "id", json!(id));
            }
            if ui.button(Rect::new(r.right() - 74.0, r.y + 3.0, 66.0, 24.0), "削除", Btn::Danger) {
                ui.send_kv("timer_remove", "id", json!(id));
            }
            c.gap(34.0);
        }
        c.h3(ui, "👥 マルチアカウント / プロファイル切替（複垢同時起動対応）");
        let cur = s["profile_name"].as_str().unwrap_or("").to_string();
        c.note(ui, &format!("現在：{}（ログイン Cookie・キャッシュ完全分離で複数ウィンドウ同時起動可能）", if cur.is_empty() { "標準プロファイル".into() } else { format!("プロファイル「{cur}」") }));
        let profiles: Vec<String> = s["profiles"].as_array().map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let mut labels = vec![(if cur.is_empty() { "標準 (起動中)".to_string() } else { "標準を別窓起動".into() }, if cur.is_empty() { Btn::Green } else { Btn::Normal })];
        for p in &profiles {
            labels.push((if *p == cur { format!("{p} (起動中)") } else { format!("{p} を起動") }, if *p == cur { Btn::Green } else { Btn::Normal }));
        }
        let lr: Vec<(&str, Btn)> = labels.iter().map(|(a, k)| (a.as_str(), *k)).collect();
        if let Some(i) = c.buttons(ui, &lr) {
            let name = if i == 0 { String::new() } else { profiles[i - 1].clone() };
            ui.send_kv("profile_launch", "name", json!(name));
        }
        let pn = ui.edit(E_PROF, Rect::new(c.x, c.y, c.w - 230.0, 28.0), "", "新規プロファイル名（半角英数・_- 例：sub1）");
        if ui.button(Rect::new(c.x + c.w - 222.0, c.y, 222.0, 28.0), "＋ 新規プロファイルを起動", Btn::Normal) && !pn.trim().is_empty() {
            ui.send_kv("profile_launch", "name", json!(pn.trim()));
        }
        c.gap(36.0);
        c.h3(ui, "Discord ステータス表示（Rich Presence）");
        let on = b(&s["discord_rpc"]);
        if c.chk(ui, "プレイ中のゲーム名を Discord へ表示する", on, None) {
            ui.send_kv("display", "discord_rpc", json!(!on));
        }
        c.note(ui, &format!("状態：{}", s["discord_status"].as_str().filter(|x| !x.is_empty()).unwrap_or(if on { "接続待機中" } else { "オフ" })));
        if let Some(v) = text_row(ui, c, E_DISCORD, "Discord App ID：", s["discord_app_id"].as_str().unwrap_or(""), "Developer Portal の数値ID", &mut self.synced_vals) {
            ui.send_kv("display", "discord_app_id", json!(v));
        }
        c.h3(ui, "起動方法・録画(GIF)・トレイ・スクショ＆ホットキー設定");
        for (k, label, def) in [
            ("launch_new_window", "ゲーム起動時に別枠（別ウィンドウ）で開く（ランチャーはそのまま維持）", false),
            ("minimize_to_tray", "最小化したらタスクトレイに隠す（ボスキー：Ctrl+Shift+B で即全消音+収納）", false),
            ("tray_always", "いつもタスクトレイにアイコンを出す（左クリックで音量ミキサー・ダブルクリックで窓を表示）", false),
            ("shot_to_clipboard", "F10 スクショをクリップボードにも自動コピー", false),
            ("shot_by_game", "スクショをゲーム別・月別のフォルダに分ける（shots\\ゲームID\\年-月）", true),
            ("shot_upscaled", "GPU 超解像 ON 時は超解像後の高画質画面を F10 で撮影する", true),
        ] {
            let on = b_def(&s[k], def);
            if c.chk(ui, label, on, None) {
                ui.send_kv("display", k, json!(!on));
            }
        }
        c.note(ui, "無効化する F キー（チェックしたキーはゲーム側へそのまま通します）");
        let mask = n(&s["disabled_fkeys"], 0);
        let cw = (c.w / 6.0).floor();
        let mut newmask = None;
        for i in 0..12 {
            let x = c.x + (i % 6) as f32 * cw;
            let y = c.y + (i / 6) as f32 * 28.0;
            let on = mask & (1 << i) != 0;
            let (cl, _) = ui.check(x, y, cw - 6.0, &format!("F{}", i + 1), on, None);
            if cl {
                newmask = Some(mask ^ (1 << i));
            }
        }
        c.gap(60.0);
        if let Some(m) = newmask {
            ui.send_kv("display", "disabled_fkeys", json!(m));
        }
        let clip = b(&s["clip_rec"]);
        let cl = if clip { format!("⏹ GIF録画を停止 ({}f)", n(&s["clip_frames"], 0)) } else { "⏺ GIFクリップ録画開始 (Ctrl+F10)".into() };
        match c.buttons(ui, &[(&cl, if clip { Btn::Rec } else { Btn::Normal }), ("クリップフォルダ", Btn::Normal), ("スクショフォルダ", Btn::Normal), ("ログフォルダ", Btn::Normal), ("トレイに隠す", Btn::Normal)]) {
            Some(0) => ui.send_t("toggle_clip_rec"),
            Some(1) => ui.send_kv("open_dir", "which", json!("clips")),
            Some(2) => ui.send_kv("open_dir", "which", json!("shots")),
            Some(3) => ui.send_kv("open_dir", "which", json!("logs")),
            Some(_) => ui.send_t("hide_tray"),
            None => {}
        }
        // v1.1.1 不具合の相談用
        if c.buttons(ui, &[("🩺 診断レポートを作る", Btn::Normal)]).is_some() {
            ui.send_t("diag_report");
        }
        c.note(ui, "版・画面の状態・超解像の状態・設定・直近のログを 1 つのテキストにまとめ、ログフォルダに保存してクリップボードにも写します。ログイン情報（Cookie など）は入れず、ユーザー名のフォルダは %USERPROFILE% に置き換えます。");
        if n(&s["crash_count"], 0) > 0 {
            c.banner(ui, &format!("⚠️ 描画プロセス異常からの自動復旧：{} 回（最新：{}）", n(&s["crash_count"], 0), s["last_crash_summary"].as_str().unwrap_or("")), true);
        }
        c.h3(ui, "設定バックアップ・DMM ログイン保持・キャッシュ・更新");
        c.note(ui, &format!("DMM / FANZA ログイン：{}", if b(&s["saved_auth"]) { "保存済み（DPAPI暗号化・プロファイル別）" } else { "未保存" }));
        match c.buttons(ui, &[("保存済みログインを消去", Btn::Normal), ("📤 設定・ゲーム一覧をJSON保存", Btn::Normal), ("📥 JSONから復元", Btn::Normal)]) {
            Some(0) => ui.send(json!({ "t": "confirm", "title": "ログインの消去", "body": "保存済みの DMM / FANZA ログインを消去しますか？", "ok": { "t": "clear_saved_auth" } })),
            Some(1) => ui.send_t("export_backup"),
            Some(_) => ui.send_t("import_backup_pick"),
            None => {}
        }
        let cache = s["cache_mb"].as_i64().map(|m| format!("{} / 2,048 MB", mb(m))).unwrap_or_else(|| "計測中…".into());
        let bs = &s["burst_summary"];
        let burst = if n(&bs["count"], 0) > 0 {
            format!("直近 {} 回の画面遷移：平均 {} 秒 / キャッシュ率 {}%", n(&bs["count"], 0), bs["avg_secs"], bs["cache_pct"])
        } else {
            "本日の画面遷移ログはまだありません".into()
        };
        c.note(ui, &format!("ディスクキャッシュ：{cache} ／ {burst}"));
        let st_mb = bs["storage_mb"].as_i64().map(mb).unwrap_or_else(|| "計測中…".into());
        c.note(ui, &format!("ゲームデータ（IndexedDB / WebStorage）：{st_mb}（DMM のゲームは数 GB まで膨らむことがあります）"));
        if b(&s["storage_clear_pending"]) {
            c.banner(ui, "次回起動時にゲームデータキャッシュを消します（ログイン保持）。", true);
        }
        match c.buttons(ui, &[("🧹 ゲームデータキャッシュ掃除（ログイン維持）", Btn::Normal), ("🌐 DNS キャッシュクリア", Btn::Normal), ("⚙ Windows のネットワーク設定", Btn::Normal)]) {
            Some(0) => ui.send(json!({
                "t": "confirm", "title": "ゲームデータキャッシュの掃除",
                "body": "次回起動時に IndexedDB / WebStorage / Cache を消します。ログインはそのままですが、ゲームの画面設定や一時データは最初の状態に戻り、素材を読み直すため初回は少し時間がかかります。よろしいですか？",
                "ok": { "t": "clear_storage" },
            })),
            Some(1) => ui.send_t("dns_flush"),
            Some(_) => ui.send_t("open_net_settings"),
            None => {}
        }
        // v1.5.0（F-12）
        c.note(ui, "DNS over HTTPS（DoH）は、ゲーム画面（WebView2）が Windows の DNS 設定に従うため、アプリからは選べません。Windows の「ネットワークとインターネット → DNS サーバーの割り当て」で設定してください。通信の相手ごとの遅れはサイドパネル（📋 パネル →「通信」）で見られます。");
        if b(&s["cache_clear_pending"]) {
            c.banner(ui, "次回起動時にキャッシュを削除します（ログイン保持）。", true);
        }
        ui.tip(Rect::new(c.x, c.y, 260.0, 28.0), "play.games.dmm.* の SW・外枠キャッシュだけを即時消去（ゲーム資産 2 GB とログインCookieは保持）");
        match c.buttons(ui, &[("🧹 DMM外枠キャッシュのみ即消去", Btn::Normal), ("次回起動時にキャッシュを削除", Btn::Normal), ("🔄 最新バージョンを確認", Btn::Normal)]) {
            Some(0) => ui.send_t("clear_dmm_shell_cache"),
            Some(1) => ui.send_t("clear_cache"),
            Some(_) => ui.send_t("check_update_now"),
            None => {}
        }
        let on = b_def(&s["check_updates"], true);
        if c.chk(ui, "起動時に更新確認", on, None) {
            ui.send_kv("display", "check_updates", json!(!on));
        }
        if let Some(rel) = s["latest_release"].as_object() {
            c.banner(ui, &format!("新バージョン {} が公開されています", rel.get("tag").and_then(|t| t.as_str()).unwrap_or("")), false);
            if c.buttons(ui, &[("🌐 GitHub Releases ページを開く", Btn::Primary)]).is_some() {
                ui.send_kv("open_release_url", "url", json!(rel.get("url")));
            }
            c.note(ui, "※ セキュリティのため自動入れ替えは行いません。Releases ページから手動ダウンロードし、公開 SHA-256 ハッシュを照合してご利用ください。");
        }
        c.h3(ui, "ライセンス・サードパーティ帰属");
        c.note(
            ui,
            "ブラゲランチャー（BrowserGame Launcher for DMM、旧 PlayCockpit）: MIT License (Copyright (c) 2026 hhurt21)\n\
             内蔵 AI 超解像シェーダー (Anime4K_Upscale_CNN_x2_M): MIT License (Copyright (c) 2019-2021 bloc97)\n\
             外部取得シェーダー（任意取得）: Magpie 移植 (GPL-3.0 / LGPL-3.0), ArtCNN モデル (CC BY-NC 4.0 非営利のみ)\n\
             詳細はリポジトリ同梱の THIRD_PARTY_LICENSES.md を参照してください。",
        );
    }

    fn extra(&mut self, ui: &mut Ui, c: &mut Col) {
        let s = self.data.clone();
        let v8 = s["v08"].clone();
        let det = s["detach"].clone();
        let ar = b(&s["auto_restore_last_session"]);
        if c.chk(ui, "起動時に前回のゲーム・配置・音量を自動で再開する（ワンクリック再開もランチャーに表示）", ar, None) {
            ui.send_kv("perf", "auto_restore_last_session", json!(!ar));
        }
        c.h3(ui, "Multi-View の分離ウィンドウ（タブ）");
        c.note(
            ui,
            &format!(
                "タイルの見出しを窓の外へドラッグするか「⬈ 分離」で、読み直しなしに別ウィンドウへ移せます。別の分離ウィンドウの上で離すとタブとして合体、戻すときはキーバーの「↙ マルチへ戻す」（全部は Ctrl+Shift+M）。今の分離ウィンドウ：{} 窓",
                n(&s["detached_count"], 0)
            ),
        );
        for (k, label, def) in [
            ("enabled", "ドラッグ＆ドロップで分離できるようにする", true),
            ("remember_detached_bounds", "ゲームごとに分離ウィンドウの位置と大きさを覚える", true),
            ("show_tab_bar_single", "タブが 1 つのときもタブ（ゲームのチップ）を表示する", false),
            ("separate_audio", "分離したゲームを音量ミキサーで別の行に出す（分離したときに 1 回読み直し・メモリ約 +0.5 GB）", false),
        ] {
            let on = b_def(&det[k], def);
            if c.chk(ui, label, on, Some(tag_now())) {
                ui.send_kv("detach_settings", k, json!(!on));
            }
        }
        let close_game = det["on_close_detached"].as_str() == Some("close_game");
        if let Some(i) = c.choices(ui, "分離ウィンドウの「×」：", &["全体管理ビューへ戻す（おすすめ）", "ゲームを終了する"], Some(close_game as usize)) {
            ui.send_kv("detach_settings", "on_close_detached", json!((["redock_to_multiview", "close_game"][i])));
        }
        if c.buttons(ui, &[("分離ウィンドウのゲームをすべて全体管理ビューへ戻す（Ctrl+Shift+M）", Btn::Normal)]).is_some() {
            ui.send_t("redock_all");
        }
        c.h3(ui, "パフォーマンス表示・放置省電力・夜間の読み直し");
        let idle = v8["idle_power_save"].clone();
        let cold = v8["cold_reload_schedule"].clone();
        let on = b_def(&v8["perf_hud_enabled"], true);
        if c.chk(ui, "全体管理ビューにゲームごとの実メモリと状態、合計 RAM / VRAM を表示する", on, Some(tag_now())) {
            ui.send_kv("v08_set", "perf_hud_enabled", json!(!on));
        }
        let on = b(&idle["enabled"]);
        let il = format!("放置したら省電力にする（触るとすぐ戻ります。録画中・音が鳴っているゲームは除く）{}", if b(&s["idle_active"]) { " — いま省電力中" } else { "" });
        if c.chk(ui, &il, on, Some(tag_now())) {
            ui.send_nested("v08_set", "idle_power_save", "enabled", json!(!on));
        }
        let it = [180i64, 300, 600, 900];
        if let Some(i) = c.choices(ui, "放置とみなす時間：", &["3 分", "5 分（おすすめ）", "10 分", "15 分"], pick(&it, n(&idle["idle_timeout_sec"], 300))) {
            ui.send_nested("v08_set", "idle_power_save", "idle_timeout_sec", json!(it[i]));
        }
        let ifp = [10i64, 15, 20, 30];
        if let Some(i) = c.choices(ui, "放置中の FPS 上限：", &["10 fps", "15 fps", "20 fps", "30 fps"], pick(&ifp, n(&idle["idle_fps_limit"], 15))) {
            ui.send_nested("v08_set", "idle_power_save", "idle_fps_limit", json!(ifp[i]));
        }
        let on = b_def(&idle["apply_soft_eco_qos"], true);
        if c.chk(ui, "放置中は効率モード（EcoQoS）も使う", on, None) {
            ui.send_nested("v08_set", "idle_power_save", "apply_soft_eco_qos", json!(!on));
        }
        // v1.4.0（A-01）
        let on = b_def(&idle["yield_fullscreen"], true);
        let yl = format!("ほかのアプリ（PC ゲーム・動画など）が全画面で前面にいる間は、省電力にして超解像も止める（録画中は除く）{}", if b(&s["yield_active"]) { " — いま譲っています" } else { "" });
        if c.chk(ui, &yl, on, Some(tag_now())) {
            ui.send_nested("v08_set", "idle_power_save", "yield_fullscreen", json!(!on));
        }
        let on = b_def(&idle["yield_mute"], true);
        if c.chk(ui, "そのときゲームの音も消す（戻ると鳴ります）", on, None) {
            ui.send_nested("v08_set", "idle_power_save", "yield_mute", json!(!on));
        }
        let on = b_def(&idle["lock_saver"], true);
        if c.chk(ui, "Windows を画面ロックしたら、すぐに消音と省電力にする（ロックを解くと戻ります・録画中は除く）", on, Some(tag_now())) {
            ui.send_nested("v08_set", "idle_power_save", "lock_saver", json!(!on));
        }
        let on = b_def(&idle["pc_front_saver"], true);
        if c.chk(ui, "PC 版ゲームの窓が前面の間は、ブラウザ版のゲームを省電力と消音にする（録画中は除く）", on, Some(tag_now())) {
            ui.send_nested("v08_set", "idle_power_save", "pc_front_saver", json!(!on));
        }
        let on = b_def(&idle["battery_saver"], true);
        if c.chk(ui, "ノート PC がバッテリーで動いている間は、ゲームの FPS を 30 までにする（電源につなぐと戻ります）", on, Some(tag_now())) {
            ui.send_nested("v08_set", "idle_power_save", "battery_saver", json!(!on));
        }
        c.h3(ui, "週のまとめ・開き忘れの知らせ");
        let on = b_def(&v8["weekly_summary"], true);
        if c.chk(ui, "月曜に、先週のプレイ時間（合計・上位 3 本・前の週との差）を知らせる", on, Some(tag_now())) {
            ui.send_kv("v08_set", "weekly_summary", json!(!on));
        }
        let on = b(&v8["daily_check"]);
        if c.chk(ui, "タグに「毎日」か「日課」を付けたゲームを、決めた時刻までに開いていなければ知らせる（1 日 1 回）", on, Some(tag_now())) {
            ui.send_kv("v08_set", "daily_check", json!(!on));
        }
        if let Some(v) = text_row(ui, c, E_DAILY_CHK, "知らせる時刻（例 21:00）：", v8["daily_check_time"].as_str().unwrap_or("21:00"), "21:00", &mut self.synced_vals) {
            if parse_hhmm(&v).is_some() {
                ui.send_kv("v08_set", "daily_check_time", json!(v.trim()));
            }
        }
        let bm = [0i64, 30, 60, 90, 120];
        if let Some(i) = c.choices(ui, "休憩の知らせ：", &["しない", "30 分ごと", "1 時間ごと", "1 時間半ごと", "2 時間ごと"], pick(&bm, n(&v8["break_remind_min"], 0))) {
            ui.send_kv("v08_set", "break_remind_min", json!(bm[i]));
        }
        c.note(ui, "休憩の知らせは、ゲームを続けて開いている時間で数えます（5 分以上閉じていたら数え直し）。タグはゲームの編集（タグ・メモ）で付けられます。PC 版ゲームのタグも見ます。知らせ方は「種別ごとの配信設定」の「タイマー・予定」に従います。");
        let on = b(&cold["enabled"]);
        if c.chk(ui, "放置中だけ、決めた時刻（または RAM 上限超え）にゲームを順に読み直してメモリを戻す", on, Some(tag_now())) {
            ui.send_nested("v08_set", "cold_reload_schedule", "enabled", json!(!on));
        }
        if let Some(v) = text_row(ui, c, E_COLD_TIME, "時刻（例 04:00）：", cold["time_hhmm"].as_str().unwrap_or("04:00"), "04:00", &mut self.synced_vals) {
            if parse_hhmm(&v).is_some() {
                ui.send_nested("v08_set", "cold_reload_schedule", "time_hhmm", json!(v));
            }
        }
        let ri = [300i64, 600, 900, 1800];
        if let Some(i) = c.choices(ui, "操作がない時間：", &["5 分以上", "10 分以上（おすすめ）", "15 分以上", "30 分以上"], pick(&ri, n(&cold["require_idle_sec"], 600))) {
            ui.send_nested("v08_set", "cold_reload_schedule", "require_idle_sec", json!(ri[i]));
        }
        c.note(ui, "4 本同時の負荷を測る：browser-game-launcher.exe --benchmark=60（logs に CSV を保存して自動で閉じます）");
        c.h3(ui, "録画・スクショのプライバシーマスク");
        c.note(ui, "名前・ID・石の数などの範囲を選ぶと、スクショ・GIF・動画にだけモザイクを掛けます（プレイ画面には出しません）。");
        let in_game = b(&s["in_game"]);
        if in_game {
            if c.buttons(ui, &[("＋ このゲームで隠す範囲を選ぶ（ゲーム画面をドラッグ）", Btn::Normal)]).is_some() {
                ui.send_kv("select_rect_start", "mode", json!("privacy"));
            }
        } else {
            c.note(ui, "ゲーム画面を表示しているときに追加できます。");
        }
        let privs = s["privacy_list"].as_array().cloned().unwrap_or_default();
        let mut other = 0;
        for m in &privs {
            if !b(&m["here"]) {
                other += 1;
                continue;
            }
            let r = &m["rect"];
            let pct = |i: usize| (r[i].as_f64().unwrap_or(0.0) * 100.0).round();
            ui.text(
                Rect::new(c.x, c.y, c.w - 80.0, 26.0),
                &format!("🙈 {}（左 {}% / 上 {}% / 幅 {}% / 高さ {}%）", m["label"].as_str().unwrap_or(""), pct(0), pct(1), pct(2), pct(3)),
                theme::FS,
                theme::TEXT,
                false,
                0,
            );
            if ui.button(Rect::new(c.x + c.w - 70.0, c.y, 70.0, 26.0), "削除", Btn::Danger) {
                ui.send_kv("privacy_del", "idx", json!(m["idx"]));
            }
            c.gap(30.0);
        }
        if other > 0 {
            c.note(ui, &format!("ほかのゲームのマスク：{other} 個"));
        }
        c.h3(ui, "文字の読み取り（Windows 標準 OCR）");
        if in_game && c.buttons(ui, &[("📝 画面の文字を読み取ってクリップボードへ（範囲をドラッグ）", Btn::Normal)]).is_some() {
            ui.send_kv("select_rect_start", "mode", json!("ocr"));
        }
        let langs: Vec<String> = s["ocr_langs"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        c.note(ui, &format!("使える言語：{}", if langs.is_empty() { "なし（Windows の設定 → 時刻と言語 → 言語 で日本語の「光学式文字認識」を追加）".into() } else { langs.join("・") }));
        c.h3(ui, "画面・音の変化アラート");
        c.note(ui, "周回完了の表示・エラー画面・ボス出現などを、画面の色の変化や「無音 → 音が鳴った」で知らせます（Windows の通知と、設定すれば Discord）。「見本と同じ見た目」は、選んだ範囲の今の見た目を覚えて、いったん変わってからまた同じ見た目になったときに知らせます（例：周回が終わって「OK」ボタンが出た）。");
        let mut items: Vec<(&str, Btn)> = Vec::new();
        if in_game {
            items.push(("＋ 画面の変化を見張る範囲を選ぶ", Btn::Normal));
            items.push(("＋ 見本と同じ見た目になったら知らせる（範囲を選ぶ）", Btn::Normal));
            items.push(("＋ このゲームで音が鳴ったら知らせる", Btn::Normal));
        }
        items.push(("＋ どのゲームでも音が鳴ったら知らせる", Btn::Normal));
        if let Some(i) = c.buttons(ui, &items) {
            let i = if in_game { i } else { i + 3 };
            match i {
                0 => ui.send_kv("select_rect_start", "mode", json!("alert")),
                1 => ui.send_kv("select_rect_start", "mode", json!("alert_image")),
                2 => ui.send_kv("alert_add_audio", "scope", json!("game")),
                _ => ui.send_kv("alert_add_audio", "scope", json!("all")),
            }
        }
        let alerts = s["alert_list"].as_array().cloned().unwrap_or_default();
        if alerts.is_empty() {
            c.note(ui, "まだありません。");
        }
        for a in &alerts {
            let en = b(&a["enabled"]);
            let label = format!(
                "{} ・ {}{}{}",
                match a["kind"].as_str() {
                    Some("color") => "🎨 画面の変化",
                    Some("image") => "🖼 見本と同じ見た目",
                    _ => "🔊 音が鳴ったら",
                },
                a["game"].as_str().unwrap_or(""),
                a["label"].as_str().filter(|l| !l.is_empty()).map(|l| format!(" ・ {l}")).unwrap_or_default(),
                if en { "" } else { "（停止中）" }
            );
            ui.text(Rect::new(c.x, c.y, c.w - 160.0, 26.0), &label, theme::FS, theme::TEXT, false, 0);
            if ui.button(Rect::new(c.x + c.w - 150.0, c.y, 72.0, 26.0), if en { "止める" } else { "使う" }, Btn::Normal) {
                ui.send_kv("alert_toggle", "idx", json!(a["idx"]));
            }
            if ui.button(Rect::new(c.x + c.w - 72.0, c.y, 72.0, 26.0), "削除", Btn::Danger) {
                ui.send_kv("alert_del", "idx", json!(a["idx"]));
            }
            c.gap(30.0);
        }
        if let Some(v) = text_row(ui, c, E_WEBHOOK, "Discord Webhook（任意）：", v8["alert_webhook_url"].as_str().unwrap_or(""), "https://discord.com/api/webhooks/...", &mut self.synced_vals) {
            ui.send_kv("v08_set", "alert_webhook_url", json!(v));
        }
        let on = b_def(&v8["alert_save_replay"], true);
        if c.chk(ui, "リプレイ待機中にアラートが出たら、その瞬間の直前を自動で保存する", on, Some(tag_now())) {
            ui.send_kv("v08_set", "alert_save_replay", json!(!on));
        }
        c.h3(ui, "音量差の自動補正（オートノーマライザー）");
        let on = b(&v8["audio_normalizer_enabled"]);
        if c.chk(ui, "ゲームごとの音の大きさを測り、うるさいゲームだけ少しずつ下げる（上げはしません）", on, Some(tag_now())) {
            ui.send_kv("v08_set", "audio_normalizer_enabled", json!(!on));
        }
        // #5 メディア自動整理（容量・日数ローテーション）
        c.h3(ui, "メディア自動整理（容量・日数ローテーション・お気に入り保護）");
        let rot = &s["storage_rot"];
        let rot_on = b(&rot["enabled"]);
        let max_gb = n(&rot["max_gb"], 5) as u32;
        let max_days = n(&rot["max_days"], 30) as u32;
        if c.chk(ui, "スクショ・録画・リプレイ・失敗ダンプの上限を超えたら古い順に自動整理（★保護は除外）", rot_on, Some(tag_now())) {
            ui.send(json!({ "t": "storage_rot_set", "enabled": !rot_on, "max_gb": max_gb, "max_days": max_days }));
        }
        let gbs = [0i64, 2, 5, 10, 20];
        if let Some(i) = c.choices(ui, "合計容量上限：", &["無制限", "2 GB", "5 GB", "10 GB", "20 GB"], pick(&gbs, max_gb as i64)) {
            ui.send(json!({ "t": "storage_rot_set", "enabled": rot_on, "max_gb": gbs[i], "max_days": max_days }));
        }
        let days = [0i64, 7, 14, 30, 90];
        if let Some(i) = c.choices(ui, "保持日数上限：", &["無制限", "7 日", "14 日", "30 日", "90 日"], pick(&days, max_days as i64)) {
            ui.send(json!({ "t": "storage_rot_set", "enabled": rot_on, "max_gb": max_gb, "max_days": days[i] }));
        }
        let mb = mb(n(&s["media_total_mb"], 0));
        c.note(ui, &format!("現在の保存メディア合計：{mb}（ランチャー「ギャラリー」で ★ 保護 を付けたファイルは削除されません）"));
        if c.buttons(ui, &[("🧹 今すぐ整理", Btn::Normal)]).is_some() {
            ui.send_t("storage_rot_now");
        }
        // #7 通知サウンド（WAV）＆通知別ルーティング
        c.h3(ui, "通知音（.wav 差し替え）・種別ごとの配信設定");
        let ncfg = crate::features::notify_cfg::NotifyConfig::from_json(&s["notify"]);
        let wav_disp = if ncfg.wav_path.is_empty() {
            "標準チャイム（設定なし）".to_string()
        } else {
            std::path::Path::new(&ncfg.wav_path).file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|| ncfg.wav_path.clone())
        };
        c.note(ui, &format!("通知サウンド：{wav_disp}"));
        match c.buttons(ui, &[("📁 WAV を選択", Btn::Normal), ("標準に戻す", Btn::Normal), ("▶ テスト再生", Btn::Normal)]) {
            Some(0) => ui.send_t("notify_pick_wav"),
            Some(1) => ui.send_t("notify_clear_wav"),
            Some(2) => ui.send_t("notify_test_wav"),
            _ => {}
        }
        for &(kind, label) in crate::features::notify_cfg::CATEGORIES {
            let r = ncfg.route(kind);
            ui.text(Rect::new(c.x, c.y, c.w - 300.0, 24.0), label, theme::FS_SMALL, theme::TEXT, false, 0);
            let mut bx = c.x + c.w - 294.0;
            for (tag, val, idx) in [("音", r.sound, 0), ("画面", r.toast, 1), ("Hook", r.webhook, 2), ("夜Hookのみ", r.night_webhook_only, 3)] {
                let bw = if idx == 3 { 84.0 } else { 60.0 };
                if ui.button_sz(Rect::new(bx, c.y, bw, 22.0), tag, if val { Btn::On } else { Btn::Normal }, theme::FS_SMALL) {
                    let mut nr = r;
                    match idx {
                        0 => nr.sound = !nr.sound,
                        1 => nr.toast = !nr.toast,
                        2 => nr.webhook = !nr.webhook,
                        _ => nr.night_webhook_only = !nr.night_webhook_only,
                    }
                    ui.send(json!({ "t": "notify_route_set", "kind": kind, "sound": nr.sound, "toast": nr.toast, "webhook": nr.webhook, "night_webhook_only": nr.night_webhook_only }));
                }
                bx += bw + 4.0;
            }
            c.gap(26.0);
        }
        c.h3(ui, "コントローラー・キーの割り当て（ゲームごと）");
        c.note(ui, "キーやコントローラーのボタンに「決まった場所を押す」「範囲のどこかをランダムに押す」「アプリの操作（F1〜F12）」を割り当てます。スティックでカーソルも動かせます。");
        let pad_on = b_def(&s["pad_use"], true);
        if c.chk(ui, "コントローラーを使う", pad_on, Some(tag_now())) {
            ui.send_kv("pad_use", "on", json!(!pad_on));
        }
        c.note(ui, "OFF にすると、スティックのカーソル操作もボタンの割り当ても止まり、コントローラーを見に行きません。キーボードの割り当てはそのまま使えます。");
        match c.buttons(ui, &[("割り当て画面を開く（いま表示中のゲームの上に出ます）", Btn::Normal), ("📤 書き出す", Btn::Normal), ("📥 読み込む", Btn::Normal)]) {
            Some(0) => {
                ui.send_t("pad_editor_open");
                ui.close = true;
            }
            Some(1) => ui.send_t("pad_export"),
            Some(2) => ui.send_t("pad_import"),
            _ => {}
        }
        c.note(ui, "書き出したファイルは別の PC や同じ形式対応のアプリでも読み込めます。読み込むと、ファイルに入っているゲームの割り当てだけ置き換わります。");
        // #2 ホットキー完全カスタマイズ
        c.h3(ui, "ホットキー設定（変更・衝突検知・無効化）");
        if let Some(target_id) = self.capturing_hk.clone() {
            c.banner(ui, &format!("⌨ 「{target_id}」に割り当てるキーを押してください（Esc でキャンセル）"), true);
            if let Some(bind) = crate::features::hotkeys::capture_pressed_combo() {
                if bind.vk != 0x1B {
                    ui.send(json!({ "t": "hotkey_set", "id": target_id, "mods": bind.mods, "vk": bind.vk }));
                    self.capturing_hk = None;
                }
            }
        }
        let hk_map = crate::features::hotkeys::HotkeyMap::from_json(&s["hotkeys"]);
        let conflicts = hk_map.conflicts();
        for def in crate::features::hotkeys::ACTIONS {
            let bind = hk_map.get(def.id);
            let bind_txt = crate::features::hotkeys::format_bind(bind);
            let scope = if def.global { "[全体]" } else { "[前面]" };
            let is_conf = conflicts.iter().any(|(a, b)| *a == def.label || *b == def.label);
            let conf = if is_conf { " ⚠衝突" } else { "" };
            ui.text(Rect::new(c.x, c.y, c.w - 300.0, 24.0), &format!("{scope} {}", def.label), theme::FS_SMALL, theme::TEXT, false, 0);
            ui.text(Rect::new(c.x + c.w - 296.0, c.y, 128.0, 24.0), &format!("{bind_txt}{conf}"), theme::FS_SMALL, if conf.is_empty() { theme::SUB } else { theme::WARN }, false, 0);
            let is_cap = self.capturing_hk.as_deref() == Some(def.id);
            if ui.button_sz(Rect::new(c.x + c.w - 162.0, c.y, 52.0, 22.0), if is_cap { "待機" } else { "変更" }, if is_cap { Btn::Warn } else { Btn::Normal }, theme::FS_SMALL) {
                self.capturing_hk = if is_cap { None } else { Some(def.id.to_string()) };
            }
            if ui.button_sz(Rect::new(c.x + c.w - 106.0, c.y, 48.0, 22.0), "無効", Btn::Normal, theme::FS_SMALL) {
                ui.send(json!({ "t": "hotkey_set", "id": def.id, "mods": 0, "vk": 0 }));
            }
            if ui.button_sz(Rect::new(c.x + c.w - 54.0, c.y, 52.0, 22.0), "戻す", Btn::Normal, theme::FS_SMALL) {
                ui.send_kv("hotkey_reset", "id", json!(def.id));
            }
            c.gap(26.0);
        }
        if c.buttons(ui, &[("↺ ホットキーをすべて初期値に戻す", Btn::Normal)]).is_some() {
            ui.send_kv("hotkey_reset", "id", json!(""));
        }
    }
}

/// 「見出し [数字] [適用]」。適用を押したら値
fn num_row(ui: &mut Ui, c: &mut Col, id: u64, label: &str, cur: i64) -> Option<i64> {
    let lw = (ui.measure(label, theme::FS, false) + 8.0).max(COL_W);
    ui.text(Rect::new(c.x, c.y, lw, 28.0), label, theme::FS, theme::TEXT, false, 0);
    let t = ui.edit(id, Rect::new(c.x + lw, c.y, 90.0, 28.0), &cur.to_string(), "");
    let hit = ui.button(Rect::new(c.x + lw + 98.0, c.y, 64.0, 28.0), "適用", Btn::Normal);
    c.gap(34.0);
    if hit {
        t.trim().parse().ok()
    } else {
        None
    }
}

/// 「見出し [文字] [保存]」。保存を押したら値
fn text_row(ui: &mut Ui, c: &mut Col, id: u64, label: &str, cur: &str, ph: &str, synced: &mut std::collections::HashMap<u64, String>) -> Option<String> {
    let lw = (ui.measure(label, theme::FS, false) + 8.0).max(COL_W).min(c.w * 0.4);
    ui.text(Rect::new(c.x, c.y, lw, 28.0), label, theme::FS, theme::TEXT, false, 0);
    let t = ui.edit(id, Rect::new(c.x + lw, c.y, c.w - lw - 72.0, 28.0), cur, ph);
    if synced.get(&id).map(String::as_str) != Some(cur) {
        ui.set_edit(id, cur);
        synced.insert(id, cur.to_string());
    }
    let hit = ui.button(Rect::new(c.x + c.w - 64.0, c.y, 64.0, 28.0), "保存", Btn::Normal);
    c.gap(34.0);
    if hit {
        Some(t.trim().to_string())
    } else {
        None
    }
}

pub fn parse_hhmm(s: &str) -> Option<(u32, u32)> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m) = (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

/// ゲーム別の描画方式（F9 の「固まり対策」とゲーム個別設定で共通）。key=None は今のゲーム
fn game_runtime_rows(ui: &mut Ui, c: &mut Col, ro: &Value, key: Option<&str>) {
    let send = |ui: &mut Ui, mut v: Value| {
        v["t"] = json!("game_runtime");
        if let Some(k) = key {
            v["key"] = json!(k);
        }
        ui.send(v);
    };
    let on = b(&ro["background_mini_resize"]);
    if c.chk(ui, "裏へ回したら画面を 320×180 に縮めて GPU を休ませる（全体管理ビュー中はしません）", on, Some(tag_now())) {
        send(ui, json!({ "background_mini_resize": !on }));
    }
    let on = b(&ro["isolate_gpu_process"]);
    if c.chk(ui, "このゲームだけ GPU プロセスを分ける（ほかのゲームの固まりを巻き込まない・メモリは少し増えます）", on, Some(tag_next())) {
        send(ui, json!({ "isolate_gpu_process": !on }));
    }
    let on = b(&ro["separate_audio"]);
    if c.chk(ui, "音量ミキサーにこのゲームだけ別の行で出す（GPU プロセスも分かれます・メモリ約 +0.5 GB）", on, Some(tag_next())) {
        send(ui, json!({ "separate_audio": !on }));
    }
    let backs = ["default", "d3d11_no_video_overlay", "d3d11on12", "gl", "warp"];
    let cur = backs.iter().position(|x| Some(*x) == ro["angle_backend"].as_str()).or(Some(0));
    if let Some(i) = c.choices(ui, "描画方式（ANGLE）：", &["既定", "D3D11（動画重ねなし）", "D3D11on12", "OpenGL", "WARP（CPU）"], cur) {
        send(ui, json!({ "angle_backend": backs[i], "isolate_gpu_process": i != 0 || b(&ro["isolate_gpu_process"]) }));
    }
    c.note(ui, "既定以外の描画方式は、このゲーム専用の GPU プロセスで次の起動から使います。");
    let rm = crate::runtime_opt::RENDER_MODES;
    let cur = rm.iter().position(|x| Some(*x) == ro["render_scale_mode"].as_str()).or(Some(0));
    if let Some(i) = c.choices(ui, "描画の細かさ：", &["OS の倍率（既定）", "省メモリ 1.0x", "SSAA 1.5x（くっきり）", "SSAA 2x（最高・重い）"], cur) {
        send(ui, json!({ "render_scale_mode": rm[i] }));
    }
    c.note(ui, "SSAA は Unity WebGL・3D・Live2D のゲームを内部で高い解像度で描いてジャギーを減らします。全体管理ビューで 2 本以上並べたときと、VRAM が 80% を超えたときは自動で通常に戻します。");
}

impl Settings {
    /// 改善案：F9 の検索結果。押すとそのタブのその見出しへ飛ぶ
    fn search_results(&mut self, ui: &mut Ui, c: &mut Col, q: &str) {
        let hits = search_hits(q);
        c.h3(ui, &format!("「{}」の検索結果（{} 件）", q.trim(), hits.len()));
        if hits.is_empty() {
            c.note(ui, "見つかりませんでした。別の言葉でも試してください（例：「録画」「通知」「音量」「メモリ」）。");
            return;
        }
        for (ti, head, text) in hits {
            let label = if head.is_empty() { TABS[ti].1.to_string() } else { format!("{} ＞ {}", TABS[ti].1, head) };
            if c.buttons(ui, &[(label.as_str(), Btn::Normal)]).is_some() {
                self.tab = ti;
                self.jump = (!head.is_empty()).then_some(head.clone());
                self.again = true;
                ui.set_edit(E_SEARCH, "");
                ui.scroll_to_top(SCROLL);
            }
            if text != head {
                let mut short: String = text.chars().take(80).collect();
                if text.chars().count() > 80 {
                    short.push('…');
                }
                c.note(ui, &short);
            }
        }
    }
}

impl View for Settings {
    fn on_close(&mut self, out: &mut Vec<Action>) -> bool {
        if self.capturing_hk.take().is_some() {
            return false;
        }
        out.push(Action { sid: None, msg: json!({ "t": "close" }) });
        true
    }

    fn key(&mut self, vk: u32, out: &mut Vec<Action>) -> bool {
        // F9 で閉じる・それ以外の F キーは従来どおり
        if (0x70..=0x7B).contains(&vk) {
            out.push(Action { sid: None, msg: json!({ "t": "key", "vk": vk }) });
            return true;
        }
        false
    }

    fn frame(&mut self, ui: &mut Ui) {
        let full = ui.full();
        ui.clear(theme::BG);
        let mut area = full.pad(16.0, 12.0);
        let head = area.split_top(28.0, 6.0);
        ui.text(head, "ブラゲランチャー 設定（F9 で閉じる）", theme::FS_BIG - 1.0, theme::TEXT, true, 0);
        self.again = false;
        let sw = (head.w * 0.34).clamp(180.0, 320.0);
        let query = ui.edit(E_SEARCH, Rect::new(head.right() - 98.0 - sw, head.y, sw, 28.0), "", "設定を探す（例：録画・通知・音量）");
        if ui.button(Rect::new(head.right() - 90.0, head.y, 90.0, 28.0), "閉じる", Btn::Normal) {
            ui.send_t("close");
            ui.close = true;
            return;
        }
        let tabs = area.split_top(34.0, 8.0);
        let tw = (tabs.w - 5.0 * 6.0) / TABS.len() as f32;
        for (i, (_, label)) in TABS.iter().enumerate() {
            let r = Rect::new(tabs.x + i as f32 * (tw + 6.0), tabs.y, tw, 32.0);
            if ui.button(r, label, if self.tab == i { Btn::On } else { Btn::Normal }) && self.tab != i {
                self.tab = i;
                ui.scroll_to_top(SCROLL);
            }
        }
        let view = Rect::new(0.0, area.y, full.w, area.h + 12.0);
        let off = ui.scroll_begin(SCROLL, view);
        let mut c = Col::new(area.x, area.y - off, area.w - 12.0);
        c.jump = self.jump.take();
        if !query.trim().is_empty() {
            self.search_results(ui, &mut c, &query);
        } else {
        match TABS[self.tab].0 {
            "display" => self.display(ui, &mut c),
            "perf" => self.perf(ui, &mut c),
            "guard" => self.guard(ui, &mut c),
            "rec" => self.rec(ui, &mut c),
            "tools" => self.tools(ui, &mut c),
            _ => self.extra(ui, &mut c),
        }
        }
        if let Some(y) = c.jump_y {
            ui.scroll_set(SCROLL, y - (area.y - off) - 4.0);
            self.again = true;
        }
        ui.scroll_end(SCROLL, view, c.y + 16.0, off);
    }

    fn timer_ms(&self) -> u32 {
        if self.capturing_hk.is_some() || self.again {
            return 40;
        }
        // 録画時間・タイマーの残り時間を 1 秒ごとに更新
        let rec = self.data["recording_state"]["is_recording"].as_bool() == Some(true);
        let tm = self.data["timers"].as_array().map(|a| !a.is_empty()).unwrap_or(false);
        // 画質タブは超解像の状態を 1 秒ごとに更新
        if rec || tm || self.tab == 0 { 1000 } else { 0 }
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

// ---- ゲーム個別設定 ----

pub struct GameModal {
    pub game: Value,
    pub icon_path: String,
    pub reset_icon: bool,
    seeded: bool,
    custom_q: bool,
    gpu: usize,
    sharp: f64,
    css: usize,
    int_scale: bool,
    fps: usize,
    keep_bg: usize,
    fast_cors: usize,
    muted: bool,
}

const GM_NAME: u64 = 0x5F01;
const GM_URL: u64 = 0x5F02;
const GM_W: u64 = 0x5F03;
const GM_H: u64 = 0x5F04;
const GM_OX: u64 = 0x5F05;
const GM_OY: u64 = 0x5F06;
const GM_TAGS: u64 = 0x5F07;
const GM_MEMO: u64 = 0x5F08;
const GM_WIKI: u64 = 0x5F0A;
const GPUS: [&str; 5] = ["off", "anime4k_cnn", "anime4k", "fsr1", "cas"];
const CSSF: [&str; 2] = ["off", "pixelated"];
const GM_FPS: [Option<i64>; 5] = [None, Some(0), Some(60), Some(30), Some(15)];

impl GameModal {
    pub fn new(game: Value) -> Self {
        let g = &game;
        GameModal {
            custom_q: b(&g["has_custom_quality"]),
            gpu: GPUS.iter().position(|x| Some(*x) == g["gpu_upscale"].as_str()).unwrap_or(0),
            sharp: g["gpu_sharpness"].as_f64().unwrap_or(60.0),
            css: CSSF.iter().position(|x| Some(*x) == g["css_filter"].as_str()).unwrap_or(0),
            int_scale: b(&g["integer_scale"]),
            fps: GM_FPS.iter().position(|x| *x == g["fps_limit"].as_i64()).unwrap_or(0),
            keep_bg: match g["keep_bg_active"].as_bool() {
                None => 0,
                Some(true) => 1,
                Some(false) => 2,
            },
            fast_cors: match g["fast_cors"].as_bool() {
                None => 0,
                Some(true) => 1,
                Some(false) => 2,
            },
            muted: b(&g["muted"]),
            game,
            icon_path: String::new(),
            reset_icon: false,
            seeded: false,
        }
    }

    pub fn game_key(&self) -> String {
        super::launcher::game_key(&self.game)
    }
}

impl View for GameModal {
    fn frame(&mut self, ui: &mut Ui) {
        let g = self.game.clone();
        let full = ui.full();
        ui.clear(theme::BG);
        let area = full.pad(16.0, 12.0);
        let foot_h = 50.0;
        let view = Rect::new(0.0, 0.0, full.w, full.h - foot_h - 8.0);
        let off = ui.scroll_begin(0x5C0A, view);
        let mut c = Col::new(area.x, area.y - off, area.w - 12.0);
        let seed = !self.seeded;
        let ed = |ui: &mut Ui, id: u64, r: Rect, init: &str, ph: &str| -> String {
            let t = ui.edit(id, r, init, ph);
            if seed {
                ui.set_edit(id, init);
                return init.to_string();
            }
            t
        };
        ui.text(Rect::new(c.x, c.y, c.w, 26.0), &format!("⚙ {} の個別設定", g["name"].as_str().unwrap_or("")), theme::FS_BIG - 1.0, theme::TEXT, true, 0);
        c.gap(32.0);
        if g["is_dmm"].as_bool() == Some(false) {
            if let Some(u) = g["url"].as_str().filter(|s| !s.is_empty()) {
                ui.text(Rect::new(c.x, c.y, c.w, 20.0), &format!("🌐 登録 URL：{u}"), theme::FS_SMALL + 0.5, theme::SUB, false, 0);
                c.gap(24.0);
            }
        }
        c.h3(ui, "表示名・アイコン（高画質対応・タイトル取得）");
        let ir = Rect::new(c.x, c.y, 112.0, 112.0);
        ui.round(ir, 12.0, theme::hex(0x0D1018));
        let key = if self.reset_icon { String::new() } else if !self.icon_path.is_empty() { self.icon_path.clone() } else { g["icon_file"].as_str().unwrap_or("").to_string() };
        if key.is_empty() || !ui.image(ir.pad(2.0, 2.0), &key) {
            ui.emblem(ir, g["name"].as_str().unwrap_or(""), super::launcher::site_tag(g["host"].as_str()));
        }
        let bx = c.x + 124.0;
        let bw = c.w - 124.0;
        let name = ed(ui, GM_NAME, Rect::new(bx, c.y, bw, 28.0), g["name"].as_str().unwrap_or(""), "表示名");
        let (hit, _) = ui.button_row(bx, c.y + 36.0, bw, &[("🔄 タイトル・アイコン取得", Btn::Normal), ("📁 画像ファイル", Btn::Normal), ("初期に戻す", Btn::Normal)], 28.0);
        match hit {
            Some(0) => {
                ui.send(json!({ "t": "launcher_fetch_icon", "id": g["id"], "host": g["host"] }));
                ui.close = true;
            }
            Some(1) => ui.send_kv("pick_icon_file", "key", json!(self.game_key())),
            Some(_) => {
                self.reset_icon = true;
                self.icon_path.clear();
                ui.set_edit(GM_URL, "");
            }
            None => {}
        }
        let url = ed(ui, GM_URL, Rect::new(bx, c.y + 72.0, bw, 28.0), g["icon_url"].as_str().unwrap_or(""), "アイコン画像 URL（空欄で公式アイコン自動取得）");
        c.gap(122.0);
        c.h3(ui, "解像度・余白設定（このゲーム専用）");
        let pres = [(0, 0, 0), (960, 640, 5), (1136, 640, 0), (1200, 720, 0), (1280, 720, 0), (1600, 900, 0)];
        if let Some(i) = c.buttons(ui, &[("自動検出", Btn::Normal), ("960×640 (アイギス)", Btn::Normal), ("1136×640", Btn::Normal), ("1200×720 (艦これ)", Btn::Normal), ("1280×720", Btn::Normal), ("1600×900", Btn::Normal)]) {
            let (w, h, ox) = pres[i];
            ui.set_edit(GM_W, &w.to_string());
            ui.set_edit(GM_H, &h.to_string());
            ui.set_edit(GM_OX, &ox.to_string());
            ui.set_edit(GM_OY, "0");
        }
        let mut hs = HStack::new(Rect::new(c.x, c.y, c.w, 28.0), 28.0, 6.0);
        let mut nums = [0i64; 4];
        for (i, (id, label, k)) in [(GM_W, "幅 (0=自動)", "width"), (GM_H, "高さ (0=自動)", "height"), (GM_OX, "左余白", "offset_x"), (GM_OY, "上余白", "offset_y")].iter().enumerate() {
            let lw = ui.measure(label, theme::FS, false) + 6.0;
            ui.text(hs.next(lw), label, theme::FS, theme::TEXT, false, 0);
            let init = n(&g[*k], 0).to_string();
            let r = hs.next(72.0);
            nums[i] = ed(ui, *id, r, &init, "0").trim().parse().unwrap_or(0);
        }
        c.gap(hs.height() + 4.0);
        {
            let (w0, h0) = (nums[0].max(0) as u32, nums[1].max(0) as u32);
            let (gw, gh) = if w0 >= 320 && h0 >= 240 { (w0, h0) } else { (1280, 720) };
            let (ow, oh) = crate::config::optimal_game_resolution(gw, gh, g["res_target"].as_str().unwrap_or("fhd"), None);
            let asp = crate::config::aspect_label(gw, gh);
            let note = match asp {
                "16:9" => "16:9（全画面で黒枠なし）".to_string(),
                "" | "自動" => "縦横比維持".to_string(),
                a => format!("{a}（全画面は歪み防止のため左右黒枠）"),
            };
            let line = format!("★ 最適表示（{}）：{ow}×{oh} ／ {note}", g["res_target_label"].as_str().unwrap_or("FHD基準"));
            ui.text(Rect::new(c.x, c.y, c.w, 20.0), &line, theme::FS, theme::TEXT, true, 0);
            c.gap(26.0);
        }
        c.h3(ui, "画質設定（このゲーム専用に上書き可能）");
        if let Some(i) = c.choices(ui, "", &["全ゲーム共通設定を使う（既定）", "★ このゲーム専用の画質設定を使う"], Some(self.custom_q as usize)) {
            self.custom_q = i == 1;
        }
        if self.custom_q {
            if let Some(i) = c.choices(ui, "GPU 超解像：", &["オフ", "★AI超解像 (CNN x2)", "Anime4K Pro", "FSR 1.0", "文字・UIくっきり"], Some(self.gpu)) {
                self.gpu = i;
            }
            let o = c.slider(ui, 0x5F20, "シャープ強度", self.sharp, 0.0, 100.0, 5.0, "%");
            self.sharp = o.committed.unwrap_or(o.value);
            if let Some(i) = c.choices(ui, "軽量フィルタ：", &["オフ", "ドット絵くっきり"], Some(self.css)) {
                self.css = i;
            }
            if c.chk(ui, "整数倍スケーリング（1x / 2x に揃える）", self.int_scale, None) {
                self.int_scale = !self.int_scale;
            }
        }
        c.h3(ui, "タグ・メモ・個別動作＆ショートカット");
        let tags = ed(ui, GM_TAGS, Rect::new(c.x, c.y, c.w * 0.45, 28.0), g["tags"].as_str().unwrap_or(""), "タグ（例：日課, イベント, 放置）");
        let memo = ed(ui, GM_MEMO, Rect::new(c.x + c.w * 0.45 + 8.0, c.y, c.w * 0.55 - 8.0, 28.0), g["memo"].as_str().unwrap_or(""), "メモ（例：毎日4時に遠征回収）");
        c.gap(36.0);
        // v1.4.0（C-03）文字の読み取り（OCR）から開く Wiki の検索
        let wiki = ed(ui, GM_WIKI, Rect::new(c.x, c.y, c.w, 28.0), g["wiki_search"].as_str().unwrap_or(""), "Wiki の検索 URL（{q} が読み取った文字になります。例：https://wikiwiki.jp/○○/?cmd=search&word={q}）");
        c.gap(36.0);
        if let Some(i) = c.choices(ui, "個別FPS上限：", &["共通設定に従う", "無制限", "60 fps", "30 fps", "15 fps"], Some(self.fps)) {
            self.fps = i;
        }
        if let Some(i) = c.choices(ui, "非アクティブ動作：", &["共通設定に従う", "⚡ 常時動作 ON", "💤 省負荷 OFF"], Some(self.keep_bg)) {
            self.keep_bg = i;
        }
        if let Some(i) = c.choices(ui, "CORS 高速化：", &["共通設定に従う", "⚡ ON", "🛑 OFF"], Some(self.fast_cors)) {
            self.fast_cors = i;
        }
        if c.chk(ui, "起動時はデフォルトでミュート（消音）にする", self.muted, None) {
            self.muted = !self.muted;
        }
        match c.buttons(ui, &[("🔗 デスクトップにショートカット作成", Btn::Normal), ("📤 推奨設定パックを書き出す", Btn::Normal), ("📥 パックを読み込む", Btn::Normal)]) {
            Some(0) => ui.send(json!({ "t": "launcher_create_shortcut", "id": g["id"], "host": g["host"], "name": if name.trim().is_empty() { g["name"].clone() } else { json!(name.trim()) } })),
            // v1.5.0（D-04）解像度・画質・FPS・Wiki・毎日のタイマーを共有（メモ・プレイ時間は入れない）
            Some(1) => ui.send_kv("game_pack_export", "key", json!(self.game_key())),
            Some(_) => ui.send_t("game_pack_import"),
            None => {}
        }
        c.h3(ui, "固まり対策・描画方式（v1.0）");
        let key = self.game_key();
        game_runtime_rows(ui, &mut c, &g["runtime_opt"], Some(&key));
        ui.scroll_end(0x5C0A, view, c.y + 16.0, off);
        self.seeded = true;
        // 下の固定ボタン
        let fr = Rect::new(0.0, full.h - foot_h, full.w, foot_h);
        ui.fill(fr, theme::PANEL);
        ui.hline(0.0, fr.y, full.w, theme::BORDER);
        if ui.button(Rect::new(fr.right() - 330.0, fr.y + 9.0, 200.0, 32.0), "💾 この設定を保存", Btn::Primary) {
            ui.send(json!({
                "t": "launcher_update_game", "id": g["id"], "host": g["host"],
                "name": if name.trim().is_empty() { g["name"].clone() } else { json!(name.trim()) },
                "width": nums[0], "height": nums[1], "offset_x": nums[2], "offset_y": nums[3],
                "icon_url": url.trim(), "icon_path": self.icon_path, "icon_data": "", "reset_icon": self.reset_icon,
                "use_custom_quality": self.custom_q, "gpu_upscale": GPUS[self.gpu], "gpu_sharpness": self.sharp as i64,
                "css_filter": CSSF[self.css], "integer_scale": self.int_scale,
                "fps_limit": GM_FPS[self.fps], "keep_bg_active": match self.keep_bg { 1 => json!(true), 2 => json!(false), _ => Value::Null },
                "fast_cors": match self.fast_cors { 1 => json!(true), 2 => json!(false), _ => Value::Null },
                "tags": tags.trim(), "memo": memo.trim(), "wiki_search": wiki.trim(), "muted": self.muted,
            }));
            ui.close = true;
        }
        if ui.button(Rect::new(fr.right() - 120.0, fr.y + 9.0, 104.0, 32.0), "キャンセル", Btn::Normal) {
            ui.close = true;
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
    fn search_finds_headings_across_tabs() {
        let h = search_hits("リプレイ");
        assert!(h.iter().any(|(t, _, _)| TABS[*t].0 == "rec"), "{h:?}");
        let h = search_hits("週のまとめ");
        assert!(h.iter().any(|(t, head, _)| TABS[*t].0 == "extra" && head.contains("週のまとめ")), "{h:?}");
        assert!(search_hits("").is_empty());
        assert!(search_hits("ぜったいに無い言葉xyz").is_empty());
    }

    #[test]
    fn hhmm_and_remaining() {
        assert_eq!(parse_hhmm("04:05"), Some((4, 5)));
        assert_eq!(parse_hhmm(" 23:59 "), Some((23, 59)));
        assert_eq!(parse_hhmm("24:00"), None);
        assert_eq!(parse_hhmm("abc"), None);
        assert_eq!(fmt_remain(3725), "1 時間 2 分");
        assert_eq!(fmt_remain(65), "1 分 5 秒");
        let m = GameModal::new(json!({"id":"aigis","host":"play.games.dmm.co.jp","fps_limit":30,"keep_bg_active":false}));
        assert_eq!(m.fps, 3);
        assert_eq!(m.keep_bg, 2);
        assert_eq!(m.game_key(), "play.games.dmm.co.jp:aigis");
    }
}
