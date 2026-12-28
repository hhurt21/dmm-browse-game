//! Phase 4：メイン窓の全面 Direct2D ランチャー（起動直後の WebView2 は 0 プロセス）。
//! マイゲーム（公式アイコン・並べ替え・起動グループ・ワークスペース）／ゲームを検索して追加（内蔵カタログ・URL 登録）／
//! ギャラリー（無劣化の切り出し・Discord 向け圧縮・スクショ結合）。全体管理ビュー中は multiview_bar が上部バーとタイル見出しを描く。

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::any::Any;
use std::collections::HashSet;

use serde_json::Value;

use super::layout::{Grid, HStack, Rect};
use super::theme;
use super::widgets::Btn;
use super::{multiview_bar, Ui, View};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    PcGames,
    Steam,
    MyGames,
    Search,
    Gallery,
    Stats,
}

pub struct GroupEdit {
    pub orig: String,
    pub layout: usize,
    pub picked: HashSet<String>,
    pub first: bool,
}

pub struct PcEditModal {
    pub is_new: bool,
    pub orig_id: String,
    pub exe_path: String,
    pub name: String,
    pub launch_mode: usize,
    pub launch_args: String,
    pub external_args: String,
    pub run_as_admin: bool,
    pub priority_boost: bool,
    pub remember_pos: bool,
    pub tags: String,
    pub memo: String,
    pub first: bool,
    pub pending_exe: Option<String>,
}

pub struct PcGroupEdit {
    pub orig: String,
    pub delay_idx: usize,
    pub picked: HashSet<String>,
    pub first: bool,
}

pub struct PcExtModal {
    pub exe_path: String,
    pub args_template: String,
    pub first: bool,
    pub pending_exe: Option<String>,
}

/// 引数のプリセットを選ぶ画面
pub struct PresetPick {
    /// true＝起動引数／false＝外部連携の引数テンプレート
    pub launch: bool,
    /// 決定したときに書き戻す入力欄
    pub field: u64,
    /// ランチャー（.exe）の入力欄（外部コマンド連携設定のときだけ）
    pub exe_field: Option<u64>,
    pub text: String,
    /// プリセットが勧めるランチャー
    pub exe: Option<String>,
    pub cat: usize,
    pub title: &'static str,
}

pub struct Launcher {
    pub data: Value,
    pub pc_data: Value,
    pub hud: Value,
    pub workspaces: Value,
    pub gallery: Value,
    pub gallery_status: String,
    pub notice: String,
    pub tab: Tab,
    site: usize,
    genre: usize,
    gal_filter: usize,
    gal_picks: HashSet<String>,
    gal_trim: Option<(String, String, f64, f64, f64)>,
    pub durations: std::collections::HashMap<String, f64>,
    group: Option<GroupEdit>,
    pub pc_edit: Option<PcEditModal>,
    pub pc_group_edit: Option<PcGroupEdit>,
    pub pc_ext_modal: Option<PcExtModal>,
    pub preset_pick: Option<PresetPick>,
    drag_key: Option<String>,
    upd_dismissed: bool,
    add_host: usize,
    add_res: usize,
    pub mv: multiview_bar::MvState,
}

impl Default for Launcher {
    fn default() -> Self {
        Launcher {
            data: Value::Null,
            pc_data: Value::Null,
            hud: Value::Null,
            workspaces: Value::Array(Vec::new()),
            gallery: Value::Null,
            gallery_status: String::new(),
            notice: String::new(),
            tab: Tab::PcGames,
            site: 0,
            genre: 0,
            gal_filter: 0,
            gal_picks: HashSet::new(),
            gal_trim: None,
            durations: Default::default(),
            group: None,
            pc_edit: None,
            pc_group_edit: None,
            pc_ext_modal: None,
            preset_pick: None,
            drag_key: None,
            upd_dismissed: false,
            add_host: 1,
            add_res: 0,
            mv: Default::default(),
        }
    }
}

const ID_MYSEARCH: u64 = 0x1A01;
const ID_SEARCH: u64 = 0x1A02;
const ID_ADD_INPUT: u64 = 0x1A03;
const ID_ADD_NAME: u64 = 0x1A04;
const ID_WS_NAME: u64 = 0x1A05;
const ID_GRP_NAME: u64 = 0x1A06;
const ID_PC_SEARCH: u64 = 0x1A10;
const ID_PC_ID: u64 = 0x1A11;
const ID_PC_NAME: u64 = 0x1A12;
const ID_PC_EXE: u64 = 0x1A13;
const ID_PC_ARGS: u64 = 0x1A14;
const ID_PC_EXT_ARGS: u64 = 0x1A15;
const ID_PC_TAGS: u64 = 0x1A16;
const ID_PC_MEMO: u64 = 0x1A17;
const ID_PC_GRP_NAME: u64 = 0x1A18;
const ID_PC_EXT_EXE: u64 = 0x1A19;
const ID_PC_EXT_TPL: u64 = 0x1A1A;
const SCROLL_MAIN: u64 = 0x5C01;
/// 見出しの列の幅（起動グループ・ワークスペース・登録済みゲームで、右側の始まりをそろえる）
const LABEL_W: f32 = 220.0;
const SCROLL_PRESET: u64 = 0x5C0A;
const SCROLL_GRP: u64 = 0x5C0B;

pub fn game_key(g: &Value) -> String {
    format!("{}:{}", g["host"].as_str().unwrap_or(""), g["id"].as_str().unwrap_or(""))
}

/// ひらがな・カタカナ・大小文字・記号を揃える（検索用）
pub fn norm_kana(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter_map(|c| {
            if ('\u{30A1}'..='\u{30F6}').contains(&c) {
                char::from_u32(c as u32 - 0x60)
            } else if c.is_whitespace() || "-_:：・!！?？†*＊".contains(c) {
                None
            } else {
                Some(c)
            }
        })
        .collect()
}

/// 3 桁ごとに「,」を入れる（MB などの数の書き方をそろえる）
pub fn num(n: u64) -> String {
    let s = n.to_string();
    let mut o = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            o.push(',');
        }
        o.push(c);
    }
    o
}

/// アイコンの代わりに出す、どこのゲームか
pub fn site_tag(host: Option<&str>) -> &'static str {
    match host {
        Some("play.games.dmm.co.jp") => "FANZA",
        Some("play.games.dmm.com") => "DMM",
        _ => "Web",
    }
}

pub fn fmt_playtime(secs: u64) -> String {
    if secs < 60 {
        return "1 分未満".into();
    }
    let m = secs / 60;
    if m < 60 {
        return format!("{m} 分");
    }
    let (h, rm) = (m / 60, m % 60);
    if rm > 0 { format!("{h} 時間 {rm} 分") } else { format!("{h} 時間") }
}

/// UNIX 秒 → 「2026/11/28 10:46」（Windows のタイムゾーンで）
fn fmt_local_time(secs: i64) -> String {
    if secs <= 0 {
        return String::new();
    }
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ft_val = (secs as u64 + 11_644_473_600) * 10_000_000;
    let ft = FILETIME { dwLowDateTime: ft_val as u32, dwHighDateTime: (ft_val >> 32) as u32 };
    let mut st = SYSTEMTIME::default();
    let mut lt = SYSTEMTIME::default();
    unsafe {
        if FileTimeToSystemTime(&ft, &mut st).is_err() || SystemTimeToTzSpecificLocalTime(None, &st, &mut lt).is_err() {
            return String::new();
        }
    }
    format!("{}/{:02}/{:02} {:02}:{:02}", lt.wYear, lt.wMonth, lt.wDay, lt.wHour, lt.wMinute)
}

fn qual_short(g: &Value) -> Option<&'static str> {
    if g["has_custom_quality"].as_bool() != Some(true) {
        return None;
    }
    Some(match g["gpu_upscale"].as_str().unwrap_or("") {
        "anime4k_cnn" => "★ AI超解像",
        "anime4k" => "★ Anime4K",
        "fsr1" => "★ FSR 1.0",
        "cas" => "★ CAS",
        _ if g["css_filter"].as_str().map(|f| f != "off").unwrap_or(false) => "★ フィルタ",
        _ if g["integer_scale"].as_bool() == Some(true) => "★ 整数倍",
        _ => "★ 個別画質(標準)",
    })
}

impl Launcher {
    /// 動画の長さ（一度調べたら覚えておく）
    fn duration_of(&mut self, path: &str) -> f64 {
        if let Some(d) = self.durations.get(path) {
            return *d;
        }
        let d = crate::features::gallery::mp4_duration(std::path::Path::new(path)).unwrap_or(0.0);
        self.durations.insert(path.to_string(), d);
        d
    }

    fn games(&self) -> Vec<Value> {
        self.data["games"].as_array().cloned().unwrap_or_default()
    }

    fn running(&self) -> Vec<Value> {
        self.data["running"].as_array().cloned().unwrap_or_default()
    }

    pub fn icon_key(g: &Value) -> String {
        g["icon_file"].as_str().unwrap_or("").to_string()
    }

    fn icon(&self, ui: &mut Ui, r: Rect, g: &Value) {
        ui.round(r, 12.0, theme::hex(0x0D1018));
        let k = Self::icon_key(g);
        if !ui.image(r.pad(2.0, 2.0), &k) {
            ui.emblem(r, g["name"].as_str().unwrap_or("?"), site_tag(g["host"].as_str()));
        }
    }

    fn header(&mut self, ui: &mut Ui, area: Rect) -> f32 {
        let d = self.data.clone();
        ui.text(Rect::new(area.x, area.y, 260.0, 28.0), "ブラゲランチャー", theme::FS_BIG + 3.0, theme::TEXT, true, 0);
        const SUB: &str = "PC ゲームとブラウザゲームの起動・録画・管理";
        let sub_w = (ui.measure(SUB, theme::FS_SMALL, false) + 6.0).min(area.w * 0.42);
        ui.text(
            Rect::new(area.x, area.y + 28.0, sub_w, 18.0),
            SUB,
            theme::FS_SMALL,
            theme::SUB,
            false,
            0,
        );
        let prof = d["profile_name"].as_str().filter(|s| !s.is_empty()).map(|p| format!("👤 アカウント：{p}")).unwrap_or_else(|| "👤 標準アカウント".into());
        let has_last = d["last_session_count"].as_u64().unwrap_or(0) > 0;
        let mut items: Vec<(String, Btn, &str)> = vec![
            (format!("軽量化：{}", d["preset_label"].as_str().unwrap_or("おすすめ")), Btn::Normal, "軽量化の設定（F9 →「軽量化・遷移」）"),
            (format!("共通画質：{}", d["quality_label"].as_str().unwrap_or("標準")), Btn::Normal, "全ゲーム共通の画質（F9 →「画質・表示・音声」）"),
            (prof, Btn::Normal, "アカウント別プロファイル切替・複垢同時起動（F9 →「ツール・タイマー」）"),
            ("🖥️ 全体管理ビュー".into(), Btn::Normal, "起動中の複数ゲームを1つの画面に並べて監視・操作（Ctrl+M）"),
            ("🚀 お気に入り一括起動".into(), Btn::Normal, "★お気に入り登録したゲームをまとめて起動します"),
        ];
        if has_last {
            items.push((format!("⏮ 前回を再開 ({})", d["last_session_count"].as_u64().unwrap_or(0)), Btn::Normal, "前回の終了時に開いていたゲーム・配置・音量をそのまま再開します"));
        }
        items.push(("F1 キー一覧".into(), Btn::Normal, "ファンクションキー一覧（F1）"));
        items.push(("F9 設定".into(), Btn::Normal, "設定メニュー（F9）"));
        let left = sub_w.max(300.0) + 20.0;
        // 1 行に収まるときは、下の一覧と右端をそろえる
        let total = items.iter().map(|(l, _, _)| ui.btn_w(l, theme::FS) + 6.0).sum::<f32>() - 6.0;
        let left = left.max(area.w - total);
        let x0 = area.x + left;
        let mut hs = HStack::new(Rect::new(x0, area.y + 8.0, (area.w - left).max(200.0), 30.0), 30.0, 6.0);
        for (label, kind, tip) in &items {
            let w = ui.btn_w(label, theme::FS);
            let r = hs.next(w);
            ui.tip(r, tip);
            if ui.button(r, label, *kind) {
                match label.as_str() {
                    s if s.starts_with("軽量化：") => ui.send_kv("open_settings_tab", "tab", json!("perf")),
                    s if s.starts_with("共通画質：") => ui.send_kv("open_settings_tab", "tab", json!("display")),
                    s if s.starts_with("👤") => ui.send_kv("open_settings_tab", "tab", json!("tools")),
                    "🖥️ 全体管理ビュー" => ui.send_t("mv_enter"),
                    "🚀 お気に入り一括起動" => ui.send_t("launcher_launch_favorites"),
                    s if s.starts_with("⏮ 前回を再開") => ui.send_t("restore_last_session"),
                    "F1 キー一覧" => ui.send_kv("key", "vk", json!(0x70)),
                    _ => ui.send_kv("key", "vk", json!(0x78)),
                }
            }
        }
        // ボタンは 8 下げて置くので、2 段になったら、その分も足してタブと離す
        (hs.height() + 8.0).max(50.0) + 8.0
    }

    fn tabs(&mut self, ui: &mut Ui, x: f32, y: f32, w: f32) -> f32 {
        let (steam_n, pcn) = self.pc_data["games"]
            .as_array()
            .map(|a| {
                let s = a.iter().filter(|g| g["game_type"].as_str() == Some("STEAM")).count();
                (s, a.len().saturating_sub(s))
            })
            .unwrap_or((0, 0));
        let n = self.games().len();
        let cat = self.data["catalog"].as_array().map(|a| a.len()).unwrap_or(0);
        let labels = [
            format!("🖥️ PC版ゲーム（{pcn}）"),
            format!("🎮 ブラウザ（{n}）"),
            format!("🎮 Steam（{steam_n}）"),
            format!("🔍 検索追加（{cat}）"),
            "🎞 ギャラリー".to_string(),
            "📈 統計".to_string(),
        ];
        let mut x1 = x;
        for (i, l) in labels.iter().enumerate() {
            let t = [Tab::PcGames, Tab::MyGames, Tab::Steam, Tab::Search, Tab::Gallery, Tab::Stats][i];
            let bw = ui.btn_w(l, theme::FS_MID) + 10.0;
            if ui.button_sz(Rect::new(x1, y, bw, 34.0), l, if self.tab == t { Btn::On } else { Btn::Normal }, theme::FS_MID) {
                self.tab = t;
                ui.scroll_to_top(SCROLL_MAIN);
                if t == Tab::Gallery {
                    ui.send_t("gallery_list");
                }
                if t == Tab::Stats {
                    ui.send_t("stats_open");
                }
            }
            x1 += bw + 6.0;
        }
        if self.tab == Tab::MyGames || self.tab == Tab::Search {
            let nw = self.data["launch_new_window"].as_bool() == Some(true);
            const NEW_WIN: &str = "⧉ 別枠（別ウィンドウ）で起動";
            let cw = (w - (x1 - x) - 10.0).min(ui.measure(NEW_WIN, theme::FS, false) + 30.0);
            if cw > 120.0 {
                let (c, ch) = ui.check(x + w - cw, y + 6.0, cw, NEW_WIN, nw, None);
                ui.tip(
                    Rect::new(x + w - cw, y + 6.0, cw, ch),
                    "ONにするとゲーム起動時にランチャーを残したまま別ウィンドウで開きます（OFFのときは同じ窓の裏で動かしたまま F7 でランチャーと行き来できます）",
                );
                if c {
                    ui.send_kv("display", "launch_new_window", json!(!nw));
                }
            }
        }
        42.0
    }

    fn has_modal(&self) -> bool {
        self.pc_edit.is_some()
            || self.pc_group_edit.is_some()
            || self.pc_ext_modal.is_some()
            || self.group.is_some()
            || self.preset_pick.is_some()
            || self.gal_trim.is_some()
    }

    fn my_games(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        let games = self.games();
        let running = self.running();
        if !running.is_empty() {
            let r0 = y;
            ui.text(Rect::new(x, y, w, 20.0), "● 起動中のゲーム（起動状態を維持したままランチャー表示中・F7 で最後に遊んでいた画面へすぐ戻れます）", theme::FS, theme::hex(0xA9E5C6), true, 0);
            y += 26.0;
            let chip_w = 640.0f32.min(w);
            let per_row = ((w + 8.0) / (chip_w + 8.0)).floor().max(1.0) as usize;
            for (i, r) in running.iter().enumerate() {
                let cx = x + (i % per_row) as f32 * (chip_w + 8.0);
                let cy = y + (i / per_row) as f32 * 44.0;
                let cr = Rect::new(cx, cy, chip_w, 38.0);
                let hov = ui.hover(cr);
                ui.round(cr, 8.0, theme::hex(if hov { 0x1B3D35 } else { 0x15302A }));
                let sid = r["sid"].as_u64().unwrap_or(0);
                let name = r["name"].as_str().unwrap_or("");
                let det = r["detached"].as_bool() == Some(true);
                let key = r["key"].as_str().unwrap_or("");
                let ir = Rect::new(cr.x + 5.0, cr.y + 5.0, 28.0, 28.0);
                match self.games().into_iter().find(|g| game_key(g) == key) {
                    Some(g) => self.icon(ui, ir, &g),
                    None => ui.emblem(ir, name, site_tag(r["host"].as_str())),
                }
                let mut bx = cr.right() - 6.0;
                let by = cr.y + 5.0;
                for (label, kind, t, tip) in [
                    ("■ 停止", Btn::Danger, "launcher_close_session", "このゲームを停止（終了）してメモリを解放します"),
                    ("🔄 再起動", Btn::Normal, "launcher_restart_session", "このゲームを停止して最初から起動し直します"),
                    (if r["muted"].as_bool() == Some(true) { "🔇" } else { "🔊" }, if r["muted"].as_bool() == Some(true) { Btn::Danger } else { Btn::Normal }, "mv_toggle_session_mute", "このゲームのミュート切替"),
                    ("▶ 画面へ戻る", Btn::Green, "launcher_switch_session", "このゲームの画面へ戻る"),
                ] {
                    let bw = ui.btn_w(label, theme::FS);
                    let br = Rect::new(bx - bw, by, bw, 28.0);
                    if ui.button(br, label, kind) {
                        ui.send_kv(t, "sid", json!(sid));
                    }
                    ui.tip(br, tip);
                    bx -= bw + 4.0;
                }
                let vol = r["volume"].as_f64().unwrap_or(100.0);
                let sr = Rect::new(bx - 82.0, by, 76.0, 28.0);
                let so = ui.slider(0x4E00_0000 + sid, sr, vol, 0.0, 100.0, 5.0);
                if let Some(v) = so.committed {
                    ui.send(json!({ "t": "mv_session_volume", "sid": sid, "volume": v as u64 }));
                }
                ui.tip(sr, &format!("音量 ({:.0}%)", so.value));
                let nr = Rect::new(cr.x + 40.0, cr.y, (sr.x - cr.x - 46.0).max(20.0), 38.0);
                ui.text(nr, &format!("{name}{}", if det { "（分離中）" } else { "" }), theme::FS, theme::TEXT, true, 0);
                ui.tip(nr, name);
            }
            y += running.len().div_ceil(per_row) as f32 * 44.0 + 8.0;
            let _ = r0;
        }
        // 前回のゲーム
        let last = self.data["last_game_key"].as_str().unwrap_or("").to_string();
        if let Some(g) = games.iter().find(|g| game_key(g) == last) {
            let r = Rect::new(x, y, w, 64.0);
            ui.panel_row(r);
            self.icon(ui, Rect::new(r.x + 12.0, r.y + 8.0, 48.0, 48.0), g);
            ui.text(Rect::new(r.x + 72.0, r.y + 10.0, w - 266.0, 22.0), &format!("前回のゲーム：{}", g["name"].as_str().unwrap_or("")), theme::FS_MID, theme::TEXT, true, 0);
            let pt = g["play_secs_total"].as_u64().unwrap_or(0);
            let (gw, gh) = (g["width"].as_u64().unwrap_or(0), g["height"].as_u64().unwrap_or(0));
            let sub = format!(
                "{}/game/{} ・ {} ・ {}{}",
                g["host"].as_str().unwrap_or(""),
                g["id"].as_str().unwrap_or(""),
                if gw > 0 && gh > 0 { format!("{gw}×{gh}") } else { "解像度：自動".into() },
                qual_short(g).unwrap_or("共通画質"),
                if pt > 0 { format!(" ・ 累計 {}", fmt_playtime(pt)) } else { String::new() }
            );
            ui.text(Rect::new(r.x + 72.0, r.y + 34.0, w - 266.0, 18.0), &sub, theme::FS_SMALL, theme::SUB, false, 0);
            let run = self.running().into_iter().find(|x| x["key"].as_str() == Some(last.as_str()));
            let nw = self.data["launch_new_window"].as_bool() == Some(true);
            let label = if run.is_some() { "▶ 起動中の画面へ戻る" } else if nw { "⧉ 別枠ですぐ遊ぶ" } else { "▶ すぐ遊ぶ" };
            let bw = ui.btn_w(label, theme::FS_MID).max(140.0);
            if ui.button_sz(Rect::new(r.right() - bw - 12.0, r.y + 14.0, bw, 36.0), label, Btn::Primary, theme::FS_MID) {
                match run {
                    Some(rs) => ui.send_kv("launcher_switch_session", "sid", rs["sid"].clone()),
                    None => ui.send(json!({ "t": "launcher_play", "id": g["id"], "host": g["host"] })),
                }
            }
            y += 72.0;
        }
        // 起動グループ
        y = self.groups_bar(ui, x, y, w, &games, &running);
        // ワークスペース
        y = self.ws_bar(ui, x, y, w);
        // 見出し・絞り込み
        ui.text(Rect::new(x, y, LABEL_W, 28.0), "登録済みゲーム", theme::FS_BIG, theme::TEXT, true, 0);
        let rb = "🔄 アイコン一括更新";
        let rw = ui.btn_w(rb, theme::FS);
        let rbr = Rect::new(x + w - rw, y, rw, 28.0);
        if ui.button(rbr, rb, Btn::Normal) {
            ui.send_t("launcher_refresh_all_icons");
        }
        ui.tip(rbr, "全ゲームの公式高画質アイコン（400×400等）を DMM / FANZA から再取得します");
        ui.text(
            Rect::new(x + LABEL_W, y, (w - rw - LABEL_W - 10.0).max(0.0), 28.0),
            "各カードの「⚙ 設定」から解像度・ゲーム専用画質・アイコンを変更可能（ゲーム中は F7 でここへ戻ります）",
            theme::FS_SMALL,
            theme::SUB,
            false,
            0,
        );
        y += 34.0;
        let q = if self.has_modal() {
            ui.round(Rect::new(x, y, (w * 0.45).max(240.0), 30.0), 6.0, theme::hex(0x232A34));
            String::new()
        } else {
            ui.edit(ID_MYSEARCH, Rect::new(x, y, (w * 0.45).max(240.0), 30.0), "", "マイゲームを絞り込み（名前・タグ・メモ・ID）")
        };
        let sort = self.data["sort_mode"].as_str().unwrap_or("manual").to_string();
        let sorts = ["manual", "recent", "playtime", "name"];
        let (hit, _) = ui.choice_row(
            x + (w * 0.45).max(240.0) + 10.0,
            y,
            w - (w * 0.45).max(240.0) - 10.0,
            &["手動 / お気に入り", "最近遊んだ順", "プレイ時間順", "名前順"],
            sorts.iter().position(|s| *s == sort),
            30.0,
        );
        if let Some(i) = hit {
            ui.send_kv("display", "sort_mode", json!(sorts[i]));
        }
        y += 40.0;
        let qn = norm_kana(q.trim());
        let mut list: Vec<Value> = games
            .iter()
            .filter(|g| {
                qn.is_empty()
                    || norm_kana(&format!("{} {} {} {}", g["name"].as_str().unwrap_or(""), g["id"].as_str().unwrap_or(""), g["tags"].as_str().unwrap_or(""), g["memo"].as_str().unwrap_or("")))
                        .contains(&qn)
            })
            .cloned()
            .collect();
        let favk = |g: &Value| g["favorite"].as_bool() == Some(true);
        match sort.as_str() {
            "recent" => list.ssort_by(|a, b| b["last_played"].as_i64().cmp(&a["last_played"].as_i64()).then(favk(b).cmp(&favk(a)))),
            "playtime" => list.ssort_by(|a, b| b["play_secs_total"].as_u64().cmp(&a["play_secs_total"].as_u64()).then(favk(b).cmp(&favk(a)))),
            "name" => list.ssort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str())),
            _ => list.ssort_by_key(|g| !favk(g)),
        }
        if games.is_empty() {
            return self.onboarding(ui, x, y, w);
        }
        if list.is_empty() {
            ui.text(Rect::new(x, y, w, 24.0), "条件に合うマイゲームがありません。", theme::FS, theme::SUB, false, 0);
            return y + 30.0;
        }
        let can_drag = sort == "manual" && qn.is_empty();
        let grid = Grid::fit(Rect::new(x, y, w, 0.0), 420.0, 200.0, 12.0);
        let new_win = self.data["launch_new_window"].as_bool() == Some(true);
        for (i, g) in list.iter().enumerate() {
            let r = grid.cell(i);
            self.game_card(ui, r, g, &running, new_win, can_drag);
        }
        // カードの並べ替え
        if let Some(k) = self.drag_key.clone() {
            if !ui.mouse_down() {
                let (mx, my) = ui.mouse();
                for (i, g) in list.iter().enumerate() {
                    if grid.cell(i).contains(mx, my) && game_key(g) != k {
                        ui.send(json!({ "t": "launcher_reorder", "from_key": k, "to_key": game_key(g) }));
                    }
                }
                self.drag_key = None;
                ui.set_active(None);
            }
        }
        y + grid.height(list.len()) + 10.0
    }

    /// v1.5.0（C-04）統計：直近 7 日のゲーム別・直近 14 日の日別・時間帯・メモリ
    fn stats(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        let v = self.data["stats"].clone();
        if v.is_null() {
            ui.text(Rect::new(x, y, w, 24.0), "読み込み中…", theme::FS, theme::SUB, false, 0);
            return y + 30.0;
        }
        let bar_c = theme::ACCENT;
        // 直近 7 日のゲーム別（横棒）
        ui.text(Rect::new(x, y, w, 24.0), "直近 7 日のプレイ時間（ゲーム別）", theme::FS_MID, theme::TEXT, true, 0);
        y += 30.0;
        let week = v["week"].as_array().cloned().unwrap_or_default();
        if week.is_empty() {
            y += ui.note(x, y, w, "まだ記録がありません（v1.5.0 から記録しています）。");
        }
        let maxw = week.iter().map(|g| g["secs"].as_u64().unwrap_or(0)).max().unwrap_or(1).max(1) as f32;
        let lw = (w * 0.3).min(320.0);
        for g in &week {
            let s = g["secs"].as_u64().unwrap_or(0);
            let row = Rect::new(x, y, w, 24.0);
            if ui.hover(row) {
                ui.round(row, 6.0, theme::PANEL_HOVER);
            }
            // 名前｜時間（右そろえ）｜棒
            const TW: f32 = 90.0;
            ui.text(Rect::new(x + 8.0, y, lw - 16.0, 24.0), g["name"].as_str().unwrap_or(""), theme::FS, theme::TEXT, false, 0);
            ui.text(Rect::new(x + lw, y, TW, 24.0), &fmt_playtime(s), theme::FS, theme::TEXT, false, 2);
            let bx = x + lw + TW + 16.0;
            let bw = ((x + w - 8.0 - bx) * s as f32 / maxw).max(2.0);
            ui.round(Rect::new(bx, y + 5.0, bw, 14.0), 3.0, bar_c);
            y += 26.0;
        }
        y += 14.0;
        // 直近 14 日の日別（縦棒）と時間帯（縦棒）を横に並べる
        let half = (w - 24.0) / 2.0;
        let gh = 120.0;
        let col = |ui: &mut Ui, cx: f32, title: &str, vals: &[(String, u64)]| {
            ui.text(Rect::new(cx, y, half, 24.0), title, theme::FS_MID, theme::TEXT, true, 0);
            let top = y + 30.0;
            ui.round(Rect::new(cx, top, half, gh + 22.0), 10.0, theme::PANEL);
            ui.hline(cx + 8.0, top + gh, half - 16.0, theme::BORDER);
            let maxv = vals.iter().map(|x| x.1).max().unwrap_or(1).max(1) as f32;
            let bw = (half - 16.0) / vals.len().max(1) as f32;
            for (i, (lab, n)) in vals.iter().enumerate() {
                let bh = (gh - 10.0) * *n as f32 / maxv;
                let bx = cx + 8.0 + i as f32 * bw;
                if *n > 0 {
                    ui.fill(Rect::new(bx + 1.0, top + gh - bh, (bw - 2.0).max(1.0), bh.max(1.0)), bar_c);
                }
                if !lab.is_empty() {
                    ui.text(Rect::new(bx - 6.0, top + gh + 2.0, bw + 12.0, 16.0), lab, theme::FS_SMALL - 2.0, theme::SUB, false, 1);
                }
                let r = Rect::new(bx, top, bw, gh);
                if *n > 0 {
                    ui.tip(r, &fmt_playtime(*n));
                }
            }
        };
        let days: Vec<(String, u64)> = v["days"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|d| (d["date"].as_str().unwrap_or("").chars().skip(5).collect::<String>().replace('-', "/"), d["secs"].as_u64().unwrap_or(0)))
            .collect();
        col(ui, x, "直近 14 日（日別の合計）", &days);
        let hours: Vec<(String, u64)> = v["hours"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .enumerate()
            .map(|(i, h)| (if i % 3 == 0 { format!("{i}") } else { String::new() }, h.as_u64().unwrap_or(0)))
            .collect();
        col(ui, x + half + 24.0, "時間帯（何時に遊んでいるか）", &hours);
        y += 30.0 + gh + 34.0;
        // メモリ
        let mem = v["mem"].as_array().cloned().unwrap_or_default();
        if !mem.is_empty() {
            ui.text(Rect::new(x, y, w, 24.0), "ゲーム別のメモリ（全体管理ビューの表示から・専用メモリ）", theme::FS_MID, theme::TEXT, true, 0);
            y += 30.0;
            for m in &mem {
                let row = Rect::new(x, y, w, 24.0);
                if ui.hover(row) {
                    ui.round(row, 6.0, theme::PANEL_HOVER);
                }
                ui.text(Rect::new(x + 8.0, y, lw - 16.0, 24.0), m["name"].as_str().unwrap_or(""), theme::FS, theme::TEXT, false, 0);
                ui.text(Rect::new(x + lw, y, 140.0, 24.0), &format!("平均 {} MB", num(m["avg"].as_f64().unwrap_or(0.0) as u64)), theme::FS, theme::TEXT, false, 2);
                ui.text(Rect::new(x + lw + 140.0, y, 140.0, 24.0), &format!("最大 {} MB", num(m["peak"].as_f64().unwrap_or(0.0) as u64)), theme::FS, theme::TEXT, false, 2);
                y += 26.0;
            }
        }
        y + 10.0
    }

    /// v1.3.1（F-06）マイゲームが空のとき：追加の 3 つの方法と、最初の画質を選ぶ
    fn onboarding(&mut self, ui: &mut Ui, x: f32, y: f32, w: f32) -> f32 {
        let mut y = y;
        ui.text(Rect::new(x, y, w, 30.0), "はじめに：遊ぶゲームを追加しましょう（30 秒で始められます）", theme::FS_BIG, theme::TEXT, true, 0);
        y += 38.0;
        let cw = ((w - 24.0) / 3.0).max(200.0);
        let cards: [(&str, &str, &str); 3] = [
            ("🔍 カタログから選ぶ", "外部カタログ JSON（catalog.json）を取り込んで名前や略称で検索・追加できます。", "カタログを開く"),
            ("🌐 公式一覧から登録", "DMM / FANZA の公式一覧でゲームを開くと、上に「＋ マイゲームに追加」が出ます。", "公式一覧を開く"),
            ("🔗 URL を貼り付け", "DMM / FANZA の URL・ID、または非 DMM の Web ゲーム URL（https://...）を追加します。", "URL を入力する"),
        ];
        for (i, (title, body, btn)) in cards.iter().enumerate() {
            let r = Rect::new(x + i as f32 * (cw + 12.0), y, cw, 170.0);
            ui.panel(r);
            ui.text(Rect::new(r.x + 14.0, r.y + 12.0, r.w - 28.0, 28.0), title, theme::FS_MID, theme::TEXT, true, 0);
            ui.text_wrap(r.x + 14.0, r.y + 48.0, r.w - 28.0, body, theme::FS, theme::SUB, false);
            let br = Rect::new(r.x + 14.0, r.bottom() - 48.0, r.w - 28.0, 34.0);
            if ui.button(br, btn, if i == 0 { Btn::Primary } else { Btn::Normal }) {
                match i {
                    1 => ui.send_kv("launcher_browse", "url", json!("https://games.dmm.com/list/pc/")),
                    _ => {
                        // カタログと URL 入力は「ゲームを検索して追加」のタブにある
                        self.tab = Tab::Search;
                        ui.redraw = true;
                    }
                }
            }
        }
        y += 186.0;
        ui.text(Rect::new(x, y, w, 26.0), "最初の画質（あとで F9 やゲームごとの設定で変えられます）", theme::FS_MID, theme::TEXT, true, 0);
        y += 32.0;
        let q = &self.data["global_quality"];
        let presets: [(&str, Value); 4] = [
            ("★ くっきり 2D（推奨・GPU を使う）", json!({ "gpu_upscale": "anime4k_cnn", "gpu_sharpness": 45, "css_filter": "off", "integer_scale": false })),
            ("文字・UI くっきり（軽い）", json!({ "gpu_upscale": "cas", "gpu_sharpness": 45, "css_filter": "off", "integer_scale": false })),
            ("ドット絵・整数倍", json!({ "gpu_upscale": "off", "css_filter": "pixelated", "integer_scale": true })),
            ("そのまま（いちばん軽い）", json!({ "gpu_upscale": "off", "css_filter": "off", "integer_scale": false })),
        ];
        let cur = match (q["gpu_upscale"].as_str().unwrap_or("off"), q["css_filter"].as_str().unwrap_or("off"), q["integer_scale"].as_bool() == Some(true)) {
            ("anime4k_cnn", _, false) => Some(0),
            ("cas", _, false) => Some(1),
            ("off", "pixelated", true) => Some(2),
            ("off", "off", false) => Some(3),
            _ => None,
        };
        let labels: Vec<&str> = presets.iter().map(|p| p.0).collect();
        let (pick, _) = ui.choice_row(x, y, w, &labels, cur, 34.0);
        if let Some(i) = pick {
            let mut m = presets[i].1.clone();
            m["t"] = json!("display");
            ui.send(m);
            ui.send_t("launcher_ready");
        }
        y + 50.0
    }

    fn game_card(&mut self, ui: &mut Ui, r: Rect, g: &Value, running: &[Value], new_win: bool, can_drag: bool) {
        let key = game_key(g);
        let run = running.iter().find(|x| x["key"].as_str() == Some(key.as_str()));
        let fav = g["favorite"].as_bool() == Some(true);
        let dragging = self.drag_key.as_deref() == Some(key.as_str());
        let hov = ui.hover(r);
        ui.round(r, 10.0, if dragging { theme::hex(0x223055) } else if hov { theme::PANEL_HOVER } else { theme::PANEL });
        ui.stroke(r, 10.0, if run.is_some() { theme::hex(0x3ECF8E) } else { theme::BORDER }, if run.is_some() { 2.0 } else { 1.0 });
        let icon_r = Rect::new(r.x + 12.0, r.y + 12.0, 112.0, 112.0);
        self.icon(ui, icon_r, g);
        let bx = r.x + 136.0;
        let bw = r.w - 148.0;
        let name = g["name"].as_str().unwrap_or("");
        ui.text(Rect::new(bx, r.y + 10.0, bw - 34.0, 24.0), name, theme::FS_MID + 0.5, theme::TEXT, true, 0);
        let fr = Rect::new(r.right() - 42.0, r.y + 8.0, 30.0, 28.0);
        if ui.button_sz(fr, if fav { "★" } else { "☆" }, if fav { Btn::On } else { Btn::Normal }, theme::FS_MID) {
            ui.send(json!({ "t": "launcher_fav", "id": g["id"], "host": g["host"] }));
        }
        ui.tip(fr, "お気に入り固定（一覧の先頭・お気に入り一括起動の対象）");
        ui.tip(Rect::new(bx, r.y + 10.0, bw - 34.0, 24.0), name);
        // バッジ
        let mut hs = HStack::new(Rect::new(bx, r.y + 38.0, bw, 20.0), 20.0, 4.0);
        let host_s = g["host"].as_str().unwrap_or("");
        let is_dmm = host_s == "play.games.dmm.co.jp" || host_s == "play.games.dmm.com";
        let fanza = host_s == "play.games.dmm.co.jp";
        // (文字, 背景, 文字色, 説明)
        let mut badges: Vec<(String, theme::Rgba, theme::Rgba, String)> = Vec::new();
        let sub = theme::hex(0x283142);
        if run.is_some() {
            badges.push(("● 起動中".into(), theme::CHIP_ON, theme::hex(0xC9FFE5), "このゲームは起動中です".into()));
        }
        if is_dmm {
            badges.push((if fanza { "FANZA R18" } else { "DMM 一般" }.into(), sub, theme::TEXT, String::new()));
        } else {
            badges.push(("外部 Web".into(), sub, theme::TEXT, "DMM 以外の外部 Web ゲーム".into()));
            if !host_s.is_empty() {
                badges.push((host_s.into(), sub, theme::SUB, g["url"].as_str().unwrap_or(host_s).into()));
            }
        }
        let (gw, gh) = (g["width"].as_u64().unwrap_or(0), g["height"].as_u64().unwrap_or(0));
        let asp = g["aspect_label"].as_str().filter(|a| !a.is_empty() && *a != "自動").map(|a| format!(" ({a})")).unwrap_or_default();
        badges.push((if gw > 0 && gh > 0 { format!("{gw}×{gh}{asp}") } else { "解像度：自動".into() }, sub, theme::SUB, "ゲーム本来の解像度（⚙ 設定で変更）".into()));
        if let (Some(ow), Some(oh)) = (g["optimal_w"].as_u64().filter(|v| *v > 0), g["optimal_h"].as_u64().filter(|v| *v > 0)) {
            let rl = self.data["res_target_label"].as_str().unwrap_or("FHD基準");
            badges.push((format!("最適 {ow}×{oh}"), sub, theme::SUB, format!("{rl}の最適ウィンドウ解像度（ゲーム中は F9 →「★ このゲームの最適解像度」で合わせられます）")));
        }
        if let Some(q) = qual_short(g) {
            badges.push((q.into(), sub, theme::SUB, "このゲーム専用の画質設定".into()));
        }
        if let Some(f) = g["fps_limit"].as_u64() {
            badges.push((if f == 0 { "∞fps".into() } else { format!("{f} fps") }, sub, theme::SUB, "このゲーム専用の FPS 上限".into()));
        }
        if g["keep_bg_active"].as_bool() == Some(false) {
            badges.push(("💤省負荷".into(), sub, theme::SUB, "裏に回ったら止める（このゲームだけ常時動作 OFF）".into()));
        }
        let pt = g["play_secs_total"].as_u64().unwrap_or(0);
        if pt > 0 {
            // 最後に遊んだ日が今日でなければ「今日」は 0（前の日の時間がそのまま出ていた）
            let today = if g["play_today_date"].as_str().is_some_and(|d| d != crate::watch::now_local().0) {
                0
            } else {
                g["play_secs_today"].as_u64().unwrap_or(0)
            };
            let t = format!("⏱ 累計 {}{}", fmt_playtime(pt), if today > 0 { format!(" / 今日 {}", fmt_playtime(today)) } else { String::new() });
            badges.push((t.clone(), sub, theme::SUB, t));
        }
        if g["muted"].as_bool() == Some(true) {
            badges.push(("🔇 消音既定".into(), sub, theme::SUB, "起動時はミュート（消音）で始まります".into()));
        }
        for t in g["tags"].as_str().unwrap_or("").split([',', '、', ' ', '　']).map(str::trim).filter(|t| !t.is_empty()).take(4) {
            badges.push((format!("#{t}"), sub, theme::SUB, String::new()));
        }
        let has_memo = g["memo"].as_str().map(|m| !m.is_empty()).unwrap_or(false);
        let badge_bottom = r.bottom() - if has_memo { 74.0 } else { 52.0 };
        for (t, bg, fg, tip) in &badges {
            let w = ui.measure(t, theme::FS_SMALL, true) + 12.0;
            let br = hs.next(w);
            if br.bottom() > badge_bottom {
                break;
            }
            ui.badge(br.x, br.y, t, *bg, *fg);
            if !tip.is_empty() {
                ui.tip(br, tip);
            }
        }
        if let Some(memo) = g["memo"].as_str().filter(|m| !m.is_empty()) {
            let mr = Rect::new(bx, r.bottom() - 72.0, bw, 18.0);
            ui.text(mr, &format!("📝 {memo}"), theme::FS_SMALL, theme::SUB, false, 0);
            ui.tip(mr, memo);
        }
        // 操作ボタン
        let mut hs = HStack::new(Rect::new(r.x + 12.0, r.bottom() - 44.0, r.w - 24.0, 32.0), 32.0, 6.0);
        let id = g["id"].clone();
        let host = g["host"].clone();
        if let Some(run) = run {
            let sid = run["sid"].as_u64().unwrap_or(0);
            let muted = run["muted"].as_bool() == Some(true);
            let items: [(&str, Btn); 4] =
                [("▶ 画面へ戻る", Btn::Green), (if muted { "🔇 消音中" } else { "🔊 音" }, if muted { Btn::Danger } else { Btn::Normal }), ("🔄 再起動", Btn::Normal), ("■ 停止", Btn::Danger)];
            const TIPS: [&str; 4] = ["このゲームの画面へ戻る", "このゲームのミュート切替", "停止して起動し直す", "裏で起動中のゲームを停止"];
            for (i, (l, k)) in items.iter().enumerate() {
                let bw = ui.btn_w(l, theme::FS);
                let br = hs.next(bw);
                ui.tip(br, TIPS[i]);
                if ui.button(br, l, *k) {
                    let t = ["launcher_switch_session", "mv_toggle_session_mute", "launcher_restart_session", "launcher_close_session"][i];
                    ui.send(json!({ "t": t, "sid": sid }));
                }
            }
        } else {
            let play = if new_win { "⧉ 別枠で遊ぶ" } else if !running.is_empty() { "▶ 同時起動" } else { "▶ 遊ぶ" };
            let bw = ui.btn_w(play, theme::FS);
            if ui.button(hs.next(bw), play, Btn::Normal) {
                ui.send(json!({ "t": "launcher_play", "id": id, "host": host }));
            }
            let bw = ui.btn_w("⧉ 別枠", theme::FS);
            let br = hs.next(bw);
            ui.tip(br, "このゲームを独立した別ウィンドウで同時起動");
            if ui.button(br, "⧉ 別枠", Btn::Normal) {
                ui.send(json!({ "t": "launcher_play", "id": id, "host": host, "new_window": true }));
            }
        }
        let bw = ui.btn_w("⚙ 設定", theme::FS);
        let br = hs.next(bw);
        ui.tip(br, "このゲームの解像度・余白・専用画質・アイコン・タグ・メモ・描画方式");
        if ui.button(br, "⚙ 設定", Btn::Normal) {
            ui.send_kv("open_game_settings", "key", json!(key));
        }
        if run.is_none() {
            let bw = ui.btn_w("削除", theme::FS);
            if ui.button(hs.next(bw), "削除", Btn::Danger) {
                ui.send(json!({
                    "t": "confirm",
                    "title": "マイゲームから削除",
                    "body": format!("「{name}」をマイゲーム一覧から削除しますか？（DMM のゲームデータやログイン情報は消えません）"),
                    "ok": { "t": "launcher_remove", "id": g["id"], "host": g["host"] },
                }));
            }
        }
        // カードの並べ替え（手動並びのとき、ボタン以外を押してドラッグ）
        if can_drag && self.drag_key.is_none() && ui.pressed_in(Rect::new(r.x, r.y, r.w, r.h - 50.0)) && !ui.pressed_in(Rect::new(r.right() - 44.0, r.y, 44.0, 40.0)) {
            self.drag_key = Some(key.clone());
            ui.set_active(Some(0xCA4D));
        }
        if dragging && !ui.dragging_moved() && !ui.mouse_down() {
            // 押しただけ（動かしていない）なら並べ替えにしない
        }
    }

    fn groups_bar(&mut self, ui: &mut Ui, x: f32, y: f32, w: f32, games: &[Value], running: &[Value]) -> f32 {
        let groups = self.data["groups"].as_array().cloned().unwrap_or_default();
        ui.text(Rect::new(x, y, LABEL_W, 28.0), "📁 起動グループ：", theme::FS, theme::TEXT, true, 0);
        let mut hs = HStack::new(Rect::new(x + LABEL_W, y, w - LABEL_W, 28.0), 28.0, 6.0);
        for gr in &groups {
            let name = gr["name"].as_str().unwrap_or("");
            let n = gr["keys"].as_array().map(|a| a.len()).unwrap_or(0);
            let l = format!("▶ {name}（{n}）");
            let bw = ui.btn_w(&l, theme::FS).min(240.0);
            if ui.button(hs.next(bw), &l, Btn::Normal) {
                ui.send_kv("group_launch", "name", json!(name));
            }
            if ui.button(hs.next(48.0), "編集", Btn::Normal) {
                let picked = gr["keys"].as_array().map(|a| a.iter().filter_map(|k| k.as_str().map(str::to_string)).collect()).unwrap_or_default();
                let layout = ["auto", "cols2", "cols3", "spotlight"].iter().position(|l| Some(*l) == gr["layout"].as_str()).unwrap_or(0);
                self.group = Some(GroupEdit { orig: name.to_string(), layout, picked, first: true });
            }
            if ui.button(hs.next(48.0), "削除", Btn::Danger) {
                ui.send_kv("group_delete", "name", json!(name));
            }
        }
        let bw = ui.btn_w("＋ グループ作成", theme::FS);
        if ui.button(hs.next(bw), "＋ グループ作成", Btn::Normal) {
            self.group = Some(GroupEdit { orig: String::new(), layout: 0, picked: HashSet::new(), first: true });
        }
        if groups.is_empty() {
            let r = hs.next(380.0).pad(6.0, 0.0);
            ui.text(r, "選んだゲームの組み合わせを保存して、まとめて起動できます", theme::FS_SMALL, theme::SUB, false, 0);
        }
        if running.len() >= 2 {
            let bw = ui.btn_w("💾 起動中を保存", theme::FS);
            if ui.button(hs.next(bw), "💾 起動中を保存", Btn::Normal) {
                let picked = running.iter().filter_map(|r| r["key"].as_str()).filter(|k| !k.starts_with("browse:")).map(str::to_string).collect();
                self.group = Some(GroupEdit { orig: String::new(), layout: 0, picked, first: true });
            }
        }
        let _ = games;
        y + hs.height() + 8.0
    }

    fn ws_bar(&mut self, ui: &mut Ui, x: f32, y: f32, w: f32) -> f32 {
        let list = self.workspaces.as_array().cloned().unwrap_or_default();
        ui.text(Rect::new(x, y, LABEL_W, 28.0), "🗂 ワークスペース（窓の配置）：", theme::FS, theme::TEXT, true, 0);
        let mut hs = HStack::new(Rect::new(x + LABEL_W, y, w - LABEL_W, 28.0), 28.0, 6.0);
        for ws in &list {
            let name = ws["name"].as_str().unwrap_or("");
            let l = format!("▶ {name}（ゲーム {}・分離 {}）", ws["games"].as_u64().unwrap_or(0), ws["detached"].as_u64().unwrap_or(0));
            let bw = ui.btn_w(&l, theme::FS).min(320.0);
            if ui.button(hs.next(bw), &l, Btn::Normal) {
                ui.send_kv("ws_apply", "name", json!(name));
            }
            if ui.button(hs.next(48.0), "削除", Btn::Danger) {
                ui.send(json!({ "t": "confirm", "title": "ワークスペースの削除", "body": format!("ワークスペース「{name}」を削除しますか？"), "ok": { "t": "ws_delete", "name": name } }));
            }
        }
        let er = hs.next(180.0);
        let nm = if self.has_modal() {
            ui.round(er, 6.0, theme::hex(0x232A34));
            String::new()
        } else {
            ui.edit(ID_WS_NAME, er, "", "配置の名前（例：周回用）")
        };
        let bw = ui.btn_w("💾 今の配置を保存", theme::FS);
        if ui.button(hs.next(bw), "💾 今の配置を保存", Btn::Normal) {
            let n = nm.trim();
            let n = if n.is_empty() { "配置1".to_string() } else { n.to_string() };
            ui.send_kv("ws_save", "name", json!(n));
            ui.set_edit(ID_WS_NAME, "");
        }
        y + hs.height() + 10.0
    }

    fn search(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        let q = ui.edit(ID_SEARCH, Rect::new(x, y, w, 34.0), "", "ゲーム名・ひらがな・略称・ID で検索（例：あいぎす / 艦これ / 城プロ）");
        y += 42.0;
        let (s, h1) = ui.choice_row(x, y, w * 0.5, &["すべて", "DMM 一般", "FANZA R18"], Some(self.site), 28.0);
        if let Some(i) = s {
            self.site = i;
        }
        let genres = ["全ジャンル", "TD・戦略", "RPG", "育成・SLG"];
        let (g, h2) = ui.choice_row(x + w * 0.5, y, w * 0.5, &genres, Some(self.genre), 28.0);
        if let Some(i) = g {
            self.genre = i;
        }
        y += h1.max(h2) + 10.0;
        let br = Rect::new(x, y, w, 70.0);
        ui.panel(br);
        const NOTE: &str = "カタログに無いゲームは、公式一覧でゲームを開くと上に出る「＋ マイゲームに追加」から登録できます。";
        let nh = ui.measure_wrap(NOTE, theme::FS_SMALL + 0.5, false, w - 576.0);
        ui.text_wrap(br.x + 12.0, br.y + (br.h - nh) / 2.0, w - 576.0, NOTE, theme::FS_SMALL + 0.5, theme::SUB, false);
        if ui.button(Rect::new(br.right() - 540.0, br.y + 18.0, 260.0, 34.0), "🌐 DMM GAMES 公式一覧から探す", Btn::Normal) {
            ui.send_kv("launcher_browse", "url", json!("https://games.dmm.com/list/pc/"));
        }
        if ui.button(Rect::new(br.right() - 272.0, br.y + 18.0, 260.0, 34.0), "🌐 FANZA GAMES 公式一覧から探す", Btn::Normal) {
            ui.send_kv("launcher_browse", "url", json!("https://games.dmm.co.jp/list/pc/"));
        }
        y += 80.0;
        // v1.5.0（F-10）カタログを JSON で足す（新作・URL の変わったゲームをアプリの更新なしで）
        let (ci, ch) = ui.button_row(x, y, w, &[("📥 カタログ JSON を読み込む", Btn::Normal), ("↺ 内蔵のカタログに戻す", Btn::Normal), ("📥 推奨設定パックで追加", Btn::Normal)], 30.0);
        match ci {
            Some(0) => ui.send_t("catalog_import"),
            Some(1) => ui.send_t("catalog_reset"),
            Some(2) => ui.send_t("game_pack_import"),
            _ => {}
        }
        y += ch + 8.0;
        let catalog = self.data["catalog"].as_array().cloned().unwrap_or_default();
        let mine: HashSet<String> = self.games().iter().map(game_key).collect();
        let qn = norm_kana(q.trim());
        let site = ["", "play.games.dmm.com", "play.games.dmm.co.jp"][self.site];
        let hits: Vec<&Value> = catalog
            .iter()
            .filter(|c| site.is_empty() || c["host"].as_str() == Some(site))
            .filter(|c| self.genre == 0 || c["genre"].as_str() == Some(genres[self.genre]))
            .filter(|c| {
                qn.is_empty()
                    || norm_kana(&format!("{} {} {} {}", c["name"].as_str().unwrap_or(""), c["kana"].as_str().unwrap_or(""), c["id"].as_str().unwrap_or(""), c["genre"].as_str().unwrap_or("")))
                        .contains(&qn)
            })
            .collect();
        ui.text(Rect::new(x, y, w, 24.0), &format!("検索結果（{} 件）", hits.len()), theme::FS_MID, theme::TEXT, true, 0);
        ui.text(Rect::new(x + LABEL_W, y, w - LABEL_W, 24.0), "ゲームを起動すると公式アイコンも自動取得されます", theme::FS_SMALL, theme::SUB, false, 0);
        y += 30.0;
        let grid = Grid::fit(Rect::new(x, y, w, 0.0), 330.0, 108.0, 12.0);
        for (i, c) in hits.iter().enumerate() {
            let r = grid.cell(i);
            let added = mine.contains(&game_key(c));
            ui.panel_row(r);
            let ir = Rect::new(r.x + 12.0, r.y + 12.0, 84.0, 84.0);
            let saved = self.games().into_iter().find(|g| game_key(g) == game_key(c));
            match saved {
                Some(sg) => self.icon(ui, ir, &sg),
                None => {
                    ui.round(ir, 12.0, theme::hex(0x0D1018));
                    let url = c["icon_url"].as_str().unwrap_or("");
                    if !(url.starts_with("https://") && ui.image(ir.pad(2.0, 2.0), url)) {
                        ui.emblem(ir, c["name"].as_str().unwrap_or(""), site_tag(c["host"].as_str()));
                    }
                }
            }
            let bx = r.x + 108.0;
            ui.text(Rect::new(bx, r.y + 10.0, r.w - 120.0, 22.0), c["name"].as_str().unwrap_or(""), theme::FS_MID, theme::TEXT, true, 0);
            let fanza = c["host"].as_str() == Some("play.games.dmm.co.jp");
            let sub = theme::BTN;
            let mut bxx = bx;
            bxx += ui.badge(bxx, r.y + 36.0, if fanza { "FANZA R18" } else { "DMM 一般" }, sub, theme::TEXT) + 4.0;
            if let Some(gn) = c["genre"].as_str() {
                bxx += ui.badge(bxx, r.y + 36.0, gn, sub, theme::SUB) + 4.0;
            }
            if let (Some(cw), Some(chh)) = (c["width"].as_u64().filter(|v| *v > 0), c["height"].as_u64().filter(|v| *v > 0)) {
                bxx += ui.badge(bxx, r.y + 36.0, &format!("{cw}×{chh}"), sub, theme::SUB) + 4.0;
            }
            let _ = bxx;
            ui.tip(Rect::new(bx, r.y + 10.0, r.w - 120.0, 22.0), c["name"].as_str().unwrap_or(""));
            let label = if added { "▶ 遊ぶ" } else { "＋ 追加" };
            if ui.button(Rect::new(bx, r.bottom() - 42.0, 120.0, 30.0), label, Btn::Normal) {
                if added {
                    ui.send(json!({ "t": "launcher_play", "id": c["id"], "host": c["host"] }));
                } else {
                    ui.send(json!({
                        "t": "launcher_add", "input": c["id"], "name": c["name"], "host": c["host"],
                        "width": c["width"], "height": c["height"], "offset_x": c["offset_x"], "icon_url": c["icon_url"],
                    }));
                }
            }
        }
        if hits.is_empty() {
            ui.text(Rect::new(x, y, w, 24.0), "内蔵カタログに見つかりませんでした。公式一覧または下の URL / ID 登録から追加できます。", theme::FS, theme::SUB, false, 0);
            y += 30.0;
        } else {
            y += grid.height(hits.len()) + 14.0;
        }
        // URL / ID で追加
        let pr = Rect::new(x, y, w, 120.0);
        ui.panel(pr);
        ui.text(Rect::new(pr.x + 12.0, pr.y + 8.0, w, 22.0), "URL / ゲーム ID を直接指定して追加（DMM・FANZA の URL / ID、または 非 DMM の https://... URL）", theme::FS, theme::TEXT, true, 0);
        let input = ui.edit(ID_ADD_INPUT, Rect::new(pr.x + 12.0, pr.y + 38.0, w * 0.42, 30.0), "", "URL (https://...) または DMM ゲームID");
        let nm = ui.edit(ID_ADD_NAME, Rect::new(pr.x + 20.0 + w * 0.42, pr.y + 38.0, w * 0.32, 30.0), "", "表示名（空欄ならタイトルを自動取得）");
        let trimmed_in = input.trim();
        let is_ext_input = (trimmed_in.starts_with("https://") || trimmed_in.starts_with("http://"))
            && !trimmed_in.to_ascii_lowercase().contains("dmm.com")
            && !trimmed_in.to_ascii_lowercase().contains("dmm.co.jp");
        if trimmed_in.contains("dmm.co.jp") {
            self.add_host = 1;
        } else if trimmed_in.contains("dmm.com") {
            self.add_host = 0;
        }
        if is_ext_input {
            ui.text(Rect::new(pr.x + 12.0, pr.y + 82.0, 260.0, 24.0), "🌐 外部 Web ゲーム（非 DMM）として追加", theme::FS, theme::TEXT, true, 0);
        } else {
            let (h, _) = ui.choice_row(pr.x + 12.0, pr.y + 78.0, 260.0, &["DMM 一般", "FANZA R18"], Some(self.add_host), 28.0);
            if let Some(i) = h {
                self.add_host = i;
            }
        }
        let res = [
            ("解像度：自動検出", 0, 0),
            ("1280×720 (16:9)", 1280, 720),
            ("1200×720 (5:3)", 1200, 720),
            ("1136×640 (16:9)", 1136, 640),
            ("960×640 (3:2)", 960, 640),
            ("1600×900 (16:9)", 1600, 900),
        ];
        let labels: Vec<&str> = res.iter().map(|r| r.0).collect();
        let (rs, _) = ui.choice_row(pr.x + 280.0, pr.y + 78.0, w - 420.0, &labels, Some(self.add_res), 28.0);
        if let Some(i) = rs {
            self.add_res = i;
        }
        if ui.button(Rect::new(pr.right() - 120.0, pr.y + 38.0, 108.0, 30.0), "＋ 追加", Btn::Primary) && !input.trim().is_empty() {
            let (_, rw, rh) = res[self.add_res];
            ui.send(json!({
                "t": "launcher_add", "input": input.trim(), "name": nm.trim(),
                "host": (["play.games.dmm.com", "play.games.dmm.co.jp"][self.add_host]),
                "width": rw, "height": rh, "offset_x": 0,
            }));
            ui.set_edit(ID_ADD_INPUT, "");
            ui.set_edit(ID_ADD_NAME, "");
        }
        y + 130.0
    }

    fn gallery(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        let kinds = ["all", "recording", "replay", "clip", "shot"];
        let (f, h) = ui.choice_row(x, y, w * 0.5, &["すべて", "録画", "リプレイ", "GIF", "スクショ"], Some(self.gal_filter), 28.0);
        if let Some(i) = f {
            self.gal_filter = i;
        }
        let (b, _) = ui.button_row(x + w * 0.5, y, w * 0.5, &[("🧩 選んだスクショを縦につなぐ", Btn::Normal), ("🔄 読み直す", Btn::Normal)], 28.0);
        match b {
            Some(0) => {
                if self.gal_picks.len() < 2 {
                    self.gallery_status = "つなぐスクショを 2 枚以上「つなぐ」にチェックしてください".into();
                } else {
                    self.gallery_status = "つないでいます…".into();
                    let names: Vec<String> = self.gal_picks.iter().cloned().collect();
                    ui.send_kv("gallery_stitch", "names", json!(names));
                    self.gal_picks.clear();
                }
            }
            Some(_) => ui.send_t("gallery_list"),
            None => {}
        }
        y += h + 6.0;
        let ff = self.gallery["ffmpeg"].as_bool() == Some(true);
        let status = if !ff && self.gallery_status.is_empty() { "切り出し・圧縮には ffmpeg.exe が必要です（F9 → 🎬 録画 で場所を指定）".to_string() } else { self.gallery_status.clone() };
        if !status.is_empty() {
            ui.text(Rect::new(x, y, w, 22.0), &status, theme::FS, theme::WARN, true, 0);
            y += 26.0;
        }
        let items: Vec<Value> = self.gallery["items"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|it| self.gal_filter == 0 || it["kind"].as_str() == Some(kinds[self.gal_filter]))
            .collect();
        if items.is_empty() {
            ui.text(Rect::new(x, y, w, 24.0), "まだありません（F10 でスクショ、Shift+F10 で録画、Ctrl+F10 で GIF）", theme::FS, theme::SUB, false, 0);
            return y + 30.0;
        }
        let grid = Grid::fit(Rect::new(x, y, w, 0.0), 280.0, 300.0, 12.0);
        for (i, it) in items.iter().enumerate() {
            let r = grid.cell(i);
            ui.panel_row(r);
            let kind = it["kind"].as_str().unwrap_or("");
            let name = it["name"].as_str().unwrap_or("");
            let path = it["path"].as_str().unwrap_or("");
            let tr = Rect::new(r.x + 8.0, r.y + 8.0, r.w - 16.0, (r.w - 16.0) * 10.0 / 16.0);
            ui.fill(tr, theme::hex(0x000000));
            if !ui.image(tr, path) {
                ui.text(tr, "読み込み中…", theme::FS_SMALL, theme::SUB, false, 1);
            }
            let my = tr.bottom() + 6.0;
            ui.text(Rect::new(r.x + 10.0, my, r.w - 20.0, 18.0), name, theme::FS_SMALL, theme::TEXT, true, 0);
            let label = match kind {
                "recording" => "録画",
                "replay" => "リプレイ",
                "clip" => "GIF",
                _ => "スクショ",
            };
            let size = it["size"].as_u64().unwrap_or(0);
            let sz = format!("{:.1} MB", (size as f64 / 1048576.0).max(0.1));
            let dt = fmt_local_time(it["mtime"].as_i64().unwrap_or(0));
            ui.text(Rect::new(r.x + 10.0, my + 18.0, r.w - 20.0, 18.0), &format!("{label} ・ {sz} ・ {dt}"), theme::FS_SMALL, theme::SUB, false, 0);
            ui.tip(Rect::new(r.x + 10.0, my, r.w - 20.0, 18.0), name);
            let mut hs = HStack::new(Rect::new(r.x + 8.0, my + 42.0, r.w - 16.0, 26.0), 26.0, 4.0);
            let mut btn = |ui: &mut Ui, l: &str, k: Btn| -> bool {
                let bw = ui.measure(l, theme::FS_SMALL, true) + 14.0;
                ui.button_sz(hs.next(bw), l, k, theme::FS_SMALL)
            };
            if btn(ui, "開く", Btn::Normal) {
                ui.send(json!({ "t": "gallery_open", "kind": kind, "name": name }));
            }
            if btn(ui, "フォルダ", Btn::Normal) {
                ui.send_kv("gallery_folder", "kind", json!(kind));
            }
            if it["type"].as_str() == Some("video") && ff {
                if btn(ui, "✂ 切り出し", Btn::Normal) {
                    let dur = self.duration_of(path);
                    self.gal_trim = Some((kind.to_string(), name.to_string(), 0.0, dur.min(10.0), dur));
                }
                if btn(ui, "Discord 用に圧縮", Btn::Normal) {
                    let dur = match self.duration_of(path) {
                        d if d > 0.0 => d,
                        _ => 30.0,
                    };
                    ui.send(json!({ "t": "gallery_compress", "kind": kind, "name": name, "duration": dur }));
                    self.gallery_status = "圧縮しています…（終わると一覧に出ます）".into();
                }
            }
            if kind == "shot" {
                let on = self.gal_picks.contains(name);
                if btn(ui, if on { "✓ つなぐ" } else { "つなぐ" }, if on { Btn::On } else { Btn::Normal }) {
                    if on {
                        self.gal_picks.remove(name);
                    } else {
                        self.gal_picks.insert(name.to_string());
                    }
                }
            }
            let fav = it["fav"].as_bool() == Some(true);
            if btn(ui, if fav { "★ 保護中" } else { "☆ 保護" }, if fav { Btn::On } else { Btn::Normal }) {
                ui.send_kv("gallery_fav", "name", json!(name));
            }
            if btn(ui, "削除", Btn::Danger) {
                ui.send(json!({ "t": "confirm", "title": "ファイルの削除", "body": format!("「{name}」を削除しますか？（元に戻せません）"), "ok": { "t": "gallery_delete", "kind": kind, "name": name } }));
            }
        }
        y + grid.height(items.len()) + 10.0
    }

    /// 切り出し範囲のパネル（画面の一番上に重ねる）
    fn trim_panel(&mut self, ui: &mut Ui) {
        let Some((kind, name, mut a, mut b, mut dur)) = self.gal_trim.clone() else { return };
        let path_key = self.gallery["items"]
            .as_array()
            .and_then(|a| a.iter().find(|i| i["name"].as_str() == Some(name.as_str())).and_then(|i| i["path"].as_str().map(str::to_string)))
            .unwrap_or_default();
        if dur <= 0.0 {
            if let Some(d) = self.durations.get(&path_key) {
                dur = *d;
                b = dur.min(10.0);
            }
        }
        let full = ui.full();
        ui.fill(full, theme::hexa(0x000000, 0.55));
        let r = full.center_in(560.0, 210.0);
        ui.panel(r);
        ui.text(Rect::new(r.x + 16.0, r.y + 12.0, r.w - 32.0, 24.0), &format!("✂ 切り出し：{name}"), theme::FS_MID, theme::TEXT, true, 0);
        if dur <= 0.0 {
            ui.text(Rect::new(r.x + 16.0, r.y + 60.0, r.w - 32.0, 24.0), "長さを調べています…", theme::FS, theme::SUB, false, 0);
        } else {
            let (na, nb, _) = ui.range2(0x7A11, Rect::new(r.x + 16.0, r.y + 56.0, r.w - 32.0, 30.0), a, b, dur);
            a = na;
            b = nb;
            ui.text(Rect::new(r.x + 16.0, r.y + 92.0, r.w - 32.0, 22.0), &format!("開始 {a:.1} 秒 〜 終了 {b:.1} 秒（全体 {dur:.1} 秒）"), theme::FS, theme::TEXT, false, 0);
            ui.text(Rect::new(r.x + 16.0, r.y + 116.0, r.w - 32.0, 20.0), "※ 無劣化のため、開始は少し前のキーフレームからになることがあります", theme::FS_SMALL, theme::SUB, false, 0);
            // v1.6.0（⑦）しおり：押すと前後 10 秒を選ぶ
            let mtime = self.gallery["items"]
                .as_array()
                .and_then(|a| a.iter().find(|i| i["name"].as_str() == Some(name.as_str())).and_then(|i| i["mtime"].as_i64()))
                .unwrap_or(0);
            let marks = if mtime > 0 { crate::features::marks::for_video(mtime, dur) } else { Vec::new() };
            let mut mx = r.x + 16.0;
            for t in marks.iter().take(5) {
                let lbl = format!("🔖 {:02}:{:02}", (*t as u32) / 60, (*t as u32) % 60);
                if ui.button_sz(Rect::new(mx, r.y + 140.0, 84.0, 22.0), &lbl, Btn::Normal, theme::FS_SMALL) {
                    let (na, nb) = crate::features::marks::around(*t, dur);
                    a = na;
                    b = nb;
                }
                mx += 90.0;
            }
        }
        if ui.button(Rect::new(r.right() - 330.0, r.bottom() - 46.0, 200.0, 32.0), "この範囲を切り出す", Btn::Primary) && dur > 0.0 {
            ui.send(json!({ "t": "gallery_trim", "kind": kind, "name": name, "start": a, "end": b }));
            self.gallery_status = "切り出しています…（終わると一覧に出ます）".into();
            self.gal_trim = None;
            return;
        }
        if ui.button(Rect::new(r.right() - 120.0, r.bottom() - 46.0, 104.0, 32.0), "閉じる", Btn::Normal) {
            self.gal_trim = None;
            return;
        }
        self.gal_trim = Some((kind, name, a, b, dur));
    }

    fn pc_games(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32, steam_only: bool) -> f32 {
        let pd = self.pc_data.clone();
        let modal_open = self.has_modal();
        let games: Vec<Value> = pd["games"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|g| (g["game_type"].as_str() == Some("STEAM")) == steam_only)
            .collect();
        let groups = pd["groups"].as_array().cloned().unwrap_or_default();
        let total_n = games.len() as u64;
        let installed_n = games.iter().filter(|g| g["installed"].as_bool() == Some(true)).count() as u64;
        let running_n = games.iter().filter(|g| g["running"].as_bool() == Some(true)).count() as u64;
        let show_uninst = pd["show_uninstalled"].as_bool().unwrap_or(false);
        let sort = pd["sort_mode"].as_str().unwrap_or("favorite");
        let ext_exe = pd["external"]["exe_path"].as_str().unwrap_or("");

        // 上段アクションバー
        let mut hs = HStack::new(Rect::new(x, y, w, 30.0), 30.0, 6.0);
        if steam_only {
            let lbl = "🔄 Steam ゲームを再検出";
            let br = hs.next(ui.btn_w(lbl, theme::FS));
            ui.tip(br, "インストール済みの Steam ゲーム（libraryfolders.vdf / appmanifest）を再スキャンします");
            if ui.button(br, lbl, Btn::Normal) {
                ui.send_t("steam_rescan");
            }
            let info = format!("Steam：インストール済み {installed_n} / 全 {total_n} 件 ・ 起動中 {running_n} 件");
            let ir = hs.next(ui.measure(&info, theme::FS_SMALL, false) + 12.0);
            ui.text(ir, &info, theme::FS_SMALL, theme::SUB, false, 0);
        } else {
            for (lbl, kind, tip, act) in [
                ("🔄 自動検出（dmmgame.cnf）", Btn::Normal, "DMM Game Player のインストール済み PC ゲームを再スキャンします", 0u8),
                ("＋ PCゲーム手動追加", Btn::Normal, "任意の PC ゲーム（.exe）を手動登録します", 1),
                ("⚙ 外部コマンド連携設定", Btn::Normal, "任意の外部起動ツール・ラッパーの実行ファイルと引数テンプレートを設定します", 2),
            ] {
                let bw = ui.btn_w(lbl, theme::FS);
                let br = hs.next(bw);
                ui.tip(br, tip);
                if ui.button(br, lbl, kind) {
                    match act {
                        0 => ui.send_t("pc_rescan"),
                        1 => {
                            self.pc_edit = Some(PcEditModal {
                                is_new: true,
                                orig_id: String::new(),
                                exe_path: String::new(),
                                name: String::new(),
                                launch_mode: 1,
                                launch_args: String::new(),
                                external_args: String::new(),
                                run_as_admin: false,
                                priority_boost: false,
                                remember_pos: true,
                                tags: String::new(),
                                memo: String::new(),
                                first: true,
                                pending_exe: None,
                            });
                        }
                        _ => {
                            self.pc_ext_modal = Some(PcExtModal {
                                exe_path: ext_exe.to_string(),
                                args_template: pd["external"]["args_template"].as_str().unwrap_or("{product_id}").to_string(),
                                first: true,
                                pending_exe: None,
                            });
                        }
                    }
                }
            }
            let info = format!("検出：インストール済み {installed_n} / 全 {total_n} 件 ・ 起動中 {running_n} 件{}", if ext_exe.is_empty() { "" } else { " ・ 外部連携可" });
            let ir = hs.next(ui.measure(&info, theme::FS_SMALL, false) + 12.0);
            ui.text(ir, &info, theme::FS_SMALL, theme::SUB, false, 0);
        }
        y += hs.height() + 8.0;

        // 起動グループバー（PC版ゲームタブのみ）
        if !steam_only {
            let gr_r0 = y;
            ui.text(Rect::new(x, y, LABEL_W, 28.0), "📁 PC起動グループ：", theme::FS, theme::TEXT, true, 0);
            let mut ghs = HStack::new(Rect::new(x + LABEL_W, y, w - LABEL_W, 28.0), 28.0, 6.0);
            for gr in &groups {
                let name = gr["name"].as_str().unwrap_or("");
                let n = gr["ids"].as_array().map(|a| a.len()).unwrap_or(0);
                let lbl = format!("▶ {name}（{n}）");
                let bw = ui.btn_w(&lbl, theme::FS).min(240.0);
                if ui.button(ghs.next(bw), &lbl, Btn::Normal) {
                    ui.send_kv("pc_group_launch", "name", json!(name));
                }
                if ui.button(ghs.next(48.0), "編集", Btn::Normal) {
                    let picked = gr["ids"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
                    let d_ms = gr["delay_ms"].as_u64().unwrap_or(2000);
                    let delay_idx = [1000u64, 2000, 3000, 5000].iter().position(|&v| v == d_ms).unwrap_or(1);
                    self.pc_group_edit = Some(PcGroupEdit { orig: name.to_string(), delay_idx, picked, first: true });
                }
                if ui.button(ghs.next(48.0), "削除", Btn::Danger) {
                    ui.send_kv("pc_group_delete", "name", json!(name));
                }
            }
            let gbw = ui.btn_w("＋ グループ作成", theme::FS);
            if ui.button(ghs.next(gbw), "＋ グループ作成", Btn::Normal) {
                self.pc_group_edit = Some(PcGroupEdit { orig: String::new(), delay_idx: 1, picked: HashSet::new(), first: true });
            }
            if groups.is_empty() {
                ui.text(ghs.next(380.0).pad(6.0, 0.0), "選んだ PC ゲームの組み合わせを保存して、順番に起動できます", theme::FS_SMALL, theme::SUB, false, 0);
            }
            y = gr_r0 + ghs.height() + 8.0;
        }

        // 検索・並び替え・未インストール表示
        let sb_w = (w * 0.45).clamp(180.0, (w - 560.0).max(180.0));
        let search_ph = if steam_only {
            "Steam ゲームを絞り込み（名前・AppID・タグ・メモ）"
        } else {
            "PC ゲームを絞り込み（名前・ID・タグ・メモ）"
        };
        let query = if modal_open {
            ui.round(Rect::new(x, y, sb_w, 30.0), 6.0, theme::hex(0x232A34));
            String::new()
        } else {
            ui.edit(ID_PC_SEARCH, Rect::new(x, y, sb_w, 30.0), "", search_ph)
        };
        let mut sx = x + sb_w + 10.0;
        let sort_i = ["favorite", "recent", "playtime", "name"].iter().position(|&s| s == sort).unwrap_or(0);
        for (i, lbl) in ["お気に入り", "最近遊んだ順", "プレイ時間順", "名前順"].iter().enumerate() {
            let bw = ui.btn_w(lbl, theme::FS);
            if ui.button(Rect::new(sx, y, bw, 30.0), lbl, if sort_i == i { Btn::On } else { Btn::Normal }) {
                let s = ["favorite", "recent", "playtime", "name"][i];
                ui.send_kv("pc_set_sort", "sort", json!(s));
            }
            sx += bw + 6.0;
        }
        let cw = (x + w - sx - 6.0).max(120.0);
        let (chk, _) = ui.check(sx + 4.0, y + 4.0, cw, "未インストールも表示", show_uninst, None);
        if chk {
            ui.send_kv("pc_show_uninstalled", "value", json!(!show_uninst));
        }
        y += 40.0;

        // 絞り込み
        let qk = norm_kana(query.trim());
        let filtered: Vec<Value> = games
            .into_iter()
            .filter(|g| {
                if qk.is_empty() {
                    return true;
                }
                let hay = format!(
                    "{} {} {} {}",
                    g["name"].as_str().unwrap_or(""),
                    g["id"].as_str().unwrap_or(""),
                    g["tags"].as_str().unwrap_or(""),
                    g["memo"].as_str().unwrap_or("")
                );
                norm_kana(&hay).contains(&qk)
            })
            .collect();

        if filtered.is_empty() {
            let msg = if total_n == 0 {
                if steam_only {
                    "インストール済みの Steam ゲームが見つかりませんでした。\nSteam でゲームをインストールして「🔄 Steam ゲームを再検出」を押してください。"
                } else {
                    "インストール済みの DMM PC 版ゲームが見つかりませんでした。\nDMM Game Player でゲームをインストールして「🔄 自動検出」を押すか、「＋ PCゲーム手動追加」から登録できます。"
                }
            } else {
                "条件に一致する PC ゲームがありません（「未インストールも表示」または検索文字をご確認ください）。"
            };
            ui.text(Rect::new(x, y + 8.0, w, 60.0), msg, theme::FS_MID, theme::SUB, false, 0);
            return y + 80.0;
        }

        let grid = Grid::fit(Rect::new(x, y, w, 100.0), 460.0, 210.0, 12.0);
        for (idx, g) in filtered.iter().enumerate() {
            let r = grid.cell(idx);
            let running = g["running"].as_bool() == Some(true);
            let installed = g["installed"].as_bool() == Some(true);
            let fav = g["favorite"].as_bool() == Some(true);
            let id = g["id"].as_str().unwrap_or("").to_string();
            let name = g["name"].as_str().unwrap_or("");
            let exe = g["exe_path"].as_str().unwrap_or("");
            ui.panel_row(r);
            if running {
                ui.stroke(r, 10.0, theme::hex(0x3ECF8E), 2.0);
            }

            let icon_r = Rect::new(r.x + 12.0, r.y + 12.0, 92.0, 92.0);
            ui.round(icon_r, 12.0, theme::hex(0x0D1018));
            let icon_path = g["icon_path"].as_str().unwrap_or("");
            let (img_src, pad) = if !icon_path.is_empty() { (icon_path, 2.0) } else { (exe, 6.0) };
            if img_src.is_empty() || !ui.image(icon_r.pad(pad, pad), img_src) {
                let tag = match g["game_type"].as_str().unwrap_or("") {
                    "ACL" => "FANZA",
                    "GCL" => "DMM",
                    "STEAM" => "Steam",
                    "EPIC" => "Epic",
                    _ => "PC",
                };
                ui.emblem(icon_r, name, tag);
            }

            let bx = r.x + 116.0;
            let bw = r.w - 128.0;
            ui.text(Rect::new(bx, r.y + 10.0, bw - 34.0, 24.0), name, theme::FS_MID + 0.5, theme::TEXT, true, 0);
            let fr = Rect::new(r.right() - 42.0, r.y + 8.0, 30.0, 28.0);
            if ui.button_sz(fr, if fav { "★" } else { "☆" }, if fav { Btn::On } else { Btn::Normal }, theme::FS_MID) {
                ui.send_kv("pc_fav", "id", json!(id));
            }

            let mut bhs = HStack::new(Rect::new(bx, r.y + 38.0, bw, 20.0), 20.0, 4.0);
            let sub = theme::hex(0x283142);
            let mut badges: Vec<(String, theme::Rgba, theme::Rgba)> = Vec::new();
            if running {
                badges.push(("● 起動中".into(), theme::CHIP_ON, theme::hex(0xC9FFE5)));
            } else if !installed {
                badges.push(("未導入".into(), theme::hex(0x523A16), theme::hex(0xFFD27F)));
            }
            let gt = g["game_type"].as_str().unwrap_or("CUSTOM");
            let gt_s = match gt {
                "ACL" => "FANZA R18",
                "GCL" => "DMM 一般",
                "STEAM" => "Steam",
                "EPIC" => "Epic Games",
                _ => "手動 .exe",
            };
            badges.push((gt_s.into(), sub, theme::TEXT));
            badges.push((g["launch_mode_label"].as_str().unwrap_or("公式スキーム").into(), sub, theme::SUB));
            if let Some(ver) = g["version"].as_str().filter(|s| !s.is_empty()) {
                badges.push((format!("v{ver}"), sub, theme::SUB));
            }
            if g["priority_boost"].as_bool() == Some(true) {
                badges.push(("⚡ 優先度高".into(), sub, theme::SUB));
            }
            if g["run_as_admin"].as_bool() == Some(true) {
                badges.push(("🛡 管理者".into(), sub, theme::SUB));
            }
            if !g["launch_args"].as_str().unwrap_or("").trim().is_empty() {
                badges.push(("⌨ 引数あり".into(), sub, theme::SUB));
            }
            let pt = g["play_secs_total"].as_u64().unwrap_or(0);
            if pt > 0 {
                let today = g["play_secs_today"].as_u64().unwrap_or(0);
                badges.push((
                    format!("⏱ 累計 {}{}", fmt_playtime(pt), if today > 0 { format!(" / 今日 {}", fmt_playtime(today)) } else { String::new() }),
                    sub,
                    theme::SUB,
                ));
            }
            for t in g["tags"].as_str().unwrap_or("").split([',', '、', ' ']).map(str::trim).filter(|t| !t.is_empty()).take(3) {
                badges.push((format!("#{t}"), sub, theme::SUB));
            }
            let badge_bottom = r.bottom() - 80.0;
            for (t, bbg, bfg) in &badges {
                let tw = ui.measure(t, theme::FS_SMALL, true) + 12.0;
                let br = bhs.next(tw);
                if br.bottom() > badge_bottom {
                    break;
                }
                ui.badge(br.x, br.y, t, *bbg, *bfg);
            }

            if let Some(memo) = g["memo"].as_str().filter(|m| !m.is_empty()) {
                ui.text(Rect::new(bx, r.bottom() - 74.0, bw, 18.0), &format!("📝 {memo}"), theme::FS_SMALL, theme::SUB, false, 0);
            } else if !exe.is_empty() {
                ui.text(Rect::new(bx, r.bottom() - 74.0, bw, 18.0), exe, theme::FS_SMALL, theme::SUB, false, 0);
            }

            let mut ahs = HStack::new(Rect::new(r.x + 12.0, r.bottom() - 44.0, r.w - 24.0, 32.0), 32.0, 6.0);
            if running {
                let rec = g["recording"].as_bool() == Some(true);
                let up = g["upscaling"].as_bool() == Some(true);
                let btns: [(&str, Btn, &str); 6] = [
                    ("🪟 前面", Btn::Normal, "pc_focus"),
                    (if rec { "⏹ 録画停止" } else { "● 録画" }, if rec { Btn::Rec } else { Btn::Normal }, "pc_toggle_rec"),
                    (if up { "超解像中" } else { "超解像" }, if up { Btn::On } else { Btn::Normal }, "pc_toggle_upscale"),
                    ("📐 位置保存", Btn::Normal, "pc_save_pos"),
                    ("■ 終了", Btn::Normal, "pc_close"),
                    ("✕ 強制終了", Btn::Danger, "pc_kill"),
                ];
                for (lbl, kind, act) in btns {
                    let bbw = ui.btn_w(lbl, theme::FS_SMALL);
                    if ui.button_sz(ahs.next(bbw), lbl, kind, theme::FS_SMALL) {
                        if act == "pc_kill" {
                            ui.send(json!({
                                "t": "confirm",
                                "title": "PC ゲームの強制終了",
                                "body": format!("「{name}」のプロセスを強制終了しますか？（未保存のデータは失われる場合があります。通常は「■ 終了」を先に試してください）"),
                                "ok": { "t": "pc_kill", "id": id },
                            }));
                        } else {
                            ui.send_kv(act, "id", json!(id));
                        }
                    }
                }
            } else {
                let lw = ui.btn_w("▶ 起動", theme::FS);
                if ui.button(ahs.next(lw), "▶ 起動", Btn::Normal) {
                    ui.send_kv("pc_launch", "id", json!(id));
                }
                let sw = ui.btn_w("⚙ 設定・引数", theme::FS);
                if ui.button(ahs.next(sw), "⚙ 設定・引数", Btn::Normal) {
                    let lm = match g["launch_mode"].as_str().unwrap_or("scheme") {
                        "direct" => 1,
                        "external" => 2,
                        _ => 0,
                    };
                    self.pc_edit = Some(PcEditModal {
                        is_new: false,
                        orig_id: id.clone(),
                        exe_path: exe.to_string(),
                        name: name.to_string(),
                        launch_mode: lm,
                        launch_args: g["launch_args"].as_str().unwrap_or("").to_string(),
                        external_args: g["external_args"].as_str().unwrap_or("").to_string(),
                        run_as_admin: g["run_as_admin"].as_bool() == Some(true),
                        priority_boost: g["priority_boost"].as_bool() == Some(true),
                        remember_pos: g["remember_window_pos"].as_bool() != Some(false),
                        tags: g["tags"].as_str().unwrap_or("").to_string(),
                        memo: g["memo"].as_str().unwrap_or("").to_string(),
                        first: true,
                        pending_exe: None,
                    });
                }
                let fw = ui.btn_w("📁 フォルダ", theme::FS);
                if ui.button(ahs.next(fw), "📁 フォルダ", Btn::Normal) {
                    ui.send_kv("pc_open_dir", "id", json!(id));
                }
                let kw = ui.btn_w("🔗 ショートカット", theme::FS);
                if ui.button(ahs.next(kw), "🔗 ショートカット", Btn::Normal) {
                    ui.send_kv("pc_shortcut", "id", json!(id));
                }
            }
        }
        y + grid.height(filtered.len()) + 10.0
    }

    fn pc_edit_modal(&mut self, ui: &mut Ui) {
        let Some(mut em) = self.pc_edit.take() else { return };
        if self.preset_pick.is_some() {
            self.pc_edit = Some(em);
            return;
        }
        let full = ui.full();
        ui.fill(full, theme::hexa(0x000000, 0.58));
        let r = full.center_in(620.0, if em.is_new { 562.0 } else { 522.0 });
        ui.panel(r);
        let heading = if em.is_new { "＋ PC ゲームを手動追加".to_string() } else { format!("⚙ PC ゲーム設定：{}", em.name) };
        ui.text(Rect::new(r.x + 16.0, r.y + 12.0, r.w - 32.0, 24.0), &heading, theme::FS_MID, theme::TEXT, true, 0);

        let mut cy = r.y + 44.0;
        let lw = 116.0;
        let fw = r.w - lw - 32.0;
        let mut custom_id = em.orig_id.clone();
        if em.is_new {
            ui.text(Rect::new(r.x + 16.0, cy + 4.0, lw, 22.0), "ゲームID：", theme::FS, theme::SUB, false, 0);
            custom_id = ui.edit(ID_PC_ID, Rect::new(r.x + 16.0 + lw, cy, fw, 28.0), "", "半角英数字・_・-（例：my_pc_game）");
            if em.first {
                ui.set_edit(ID_PC_ID, "");
            }
            cy += 34.0;
        }
        ui.text(Rect::new(r.x + 16.0, cy + 4.0, lw, 22.0), "表示名：", theme::FS, theme::SUB, false, 0);
        let init_n = if em.first { em.name.clone() } else { String::new() };
        let name = ui.edit(ID_PC_NAME, Rect::new(r.x + 16.0 + lw, cy, fw, 28.0), &init_n, "タイトル名");
        if em.first {
            ui.set_edit(ID_PC_NAME, &em.name);
        }
        cy += 34.0;

        ui.text(Rect::new(r.x + 16.0, cy + 4.0, lw, 22.0), "実行(.exe)：", theme::FS, theme::SUB, false, 0);
        let init_e = if em.first { em.exe_path.clone() } else { String::new() };
        let pick_w = 88.0;
        let exe_val = ui.edit(ID_PC_EXE, Rect::new(r.x + 16.0 + lw, cy, fw - pick_w - 6.0, 28.0), &init_e, r"C:\...\Game.exe");
        if let Some(pe) = em.pending_exe.take() {
            ui.set_edit(ID_PC_EXE, &pe);
            em.exe_path = pe;
        } else if em.first {
            ui.set_edit(ID_PC_EXE, &em.exe_path);
        }
        if ui.button(Rect::new(r.right() - 16.0 - pick_w, cy, pick_w, 28.0), "📂 参照", Btn::Normal) {
            ui.send_t("pc_pick_exe");
        }
        cy += 36.0;

        ui.text(Rect::new(r.x + 16.0, cy + 4.0, lw, 22.0), "起動方式：", theme::FS, theme::SUB, false, 0);
        let (mhit, _) = ui.choice_row(
            r.x + 16.0 + lw,
            cy,
            fw,
            &["公式スキーム (dmmgameplayer://)", "直接 .exe 起動", "外部ランチャー連携"],
            Some(em.launch_mode),
            28.0,
        );
        if let Some(i) = mhit {
            em.launch_mode = i;
        }
        cy += 36.0;

        ui.text(Rect::new(r.x + 16.0, cy + 4.0, lw, 22.0), "起動引数：", theme::FS, theme::SUB, false, 0);
        let init_a = if em.first { em.launch_args.clone() } else { String::new() };
        let pre_w = 104.0;
        let launch_args = ui.edit(ID_PC_ARGS, Rect::new(r.x + 16.0 + lw, cy, fw - pre_w - 6.0, 28.0), &init_a, "例：-popupwindow -screen-width 1920");
        if em.first {
            ui.set_edit(ID_PC_ARGS, &em.launch_args);
        }
        let pr = Rect::new(r.right() - 16.0 - pre_w, cy, pre_w, 28.0);
        if ui.button(pr, "📋 プリセット", Btn::Normal) {
            self.preset_pick = Some(PresetPick { launch: true, field: ID_PC_ARGS, exe_field: None, text: launch_args.clone(), exe: None, cat: 0, title: "起動引数" });
        }
        ui.tip(pr, "よく使う起動引数を説明つきの一覧から選んで足せます");
        cy += 34.0;

        ui.text(Rect::new(r.x + 16.0, cy + 4.0, lw, 22.0), "外部連携引数：", theme::FS, theme::SUB, false, 0);
        let init_ea = if em.first { em.external_args.clone() } else { String::new() };
        let external_args = ui.edit(ID_PC_EXT_ARGS, Rect::new(r.x + 16.0 + lw, cy, fw - pre_w - 6.0, 28.0), &init_ea, "空欄時は共通テンプレートを使用（例：{product_id}）");
        if em.first {
            ui.set_edit(ID_PC_EXT_ARGS, &em.external_args);
        }
        let pr = Rect::new(r.right() - 16.0 - pre_w, cy, pre_w, 28.0);
        if ui.button(pr, "📋 プリセット", Btn::Normal) {
            self.preset_pick = Some(PresetPick { launch: false, field: ID_PC_EXT_ARGS, exe_field: None, text: external_args.clone(), exe: None, cat: 0, title: "外部連携引数" });
        }
        ui.tip(pr, "外部ランチャーへ渡す引数の形を、説明つきの一覧から選べます");
        cy += 36.0;

        let cw = (r.w - 40.0) / 3.0;
        let r1 = Rect::new(r.x + 16.0, cy, cw, 26.0);
        let (c1, _) = ui.check(r1.x, r1.y, r1.w, "🛡 管理者として起動", em.run_as_admin, None);
        ui.tip(r1, "信頼できる実行ファイルのみ指定してください（UAC 昇格ダイアログが表示されます）");
        if c1 { em.run_as_admin = !em.run_as_admin; }
        let r2 = Rect::new(r.x + 16.0 + cw + 4.0, cy, cw, 26.0);
        let (c2, _) = ui.check(r2.x, r2.y, r2.w, "⚡ 優先度ブースト", em.priority_boost, None);
        ui.tip(r2, "他プロセスへ優先度変更を行うため、アンチチート搭載ゲームでは OFF にしてください");
        if c2 { em.priority_boost = !em.priority_boost; }
        let (c3, _) = ui.check(r.x + 16.0 + (cw + 4.0) * 2.0, cy, cw, "📐 ウィンドウ位置記憶", em.remember_pos, None);
        if c3 { em.remember_pos = !em.remember_pos; }
        cy += 28.0;
        ui.text(
            Rect::new(r.x + 16.0, cy, r.w - 32.0, 18.0),
            "※ 管理者起動は信頼できるゲームのみ／優先度ブーストはアンチチート搭載ゲームでは OFF 推奨",
            theme::FS_SMALL,
            theme::WARN,
            false,
            0,
        );
        cy += 24.0;

        ui.text(Rect::new(r.x + 16.0, cy + 4.0, lw, 22.0), "タグ：", theme::FS, theme::SUB, false, 0);
        let init_t = if em.first { em.tags.clone() } else { String::new() };
        let tags = ui.edit(ID_PC_TAGS, Rect::new(r.x + 16.0 + lw, cy, fw, 28.0), &init_t, "日課, 放置 など");
        if em.first {
            ui.set_edit(ID_PC_TAGS, &em.tags);
        }
        cy += 34.0;

        ui.text(Rect::new(r.x + 16.0, cy + 4.0, lw, 22.0), "メモ：", theme::FS, theme::SUB, false, 0);
        let init_m = if em.first { em.memo.clone() } else { String::new() };
        let memo = ui.edit(ID_PC_MEMO, Rect::new(r.x + 16.0 + lw, cy, fw, 28.0), &init_m, "イベント時刻・引数の控え等");
        if em.first {
            ui.set_edit(ID_PC_MEMO, &em.memo);
        }
        em.first = false;

        let by = r.bottom() - 46.0;
        if !em.is_new {
            if ui.button(Rect::new(r.x + 16.0, by, 130.0, 32.0), "🔗 ショートカット作成", Btn::Normal) {
                ui.send_kv("pc_shortcut", "id", json!(em.orig_id));
            }
            if ui.button(Rect::new(r.x + 154.0, by, 76.0, 32.0), "削除", Btn::Danger) {
                ui.send(json!({
                    "t": "confirm",
                    "title": "PC ゲームを一覧から削除",
                    "body": format!("「{}」を一覧から削除しますか？（ゲーム本体はアンインストールされません）", em.name),
                    "ok": { "t": "pc_delete_game", "id": em.orig_id },
                }));
                return;
            }
        }
        if ui.button(Rect::new(r.right() - 270.0, by, 140.0, 32.0), "💾 設定を保存", Btn::Primary) {
            let mode = ["scheme", "direct", "external"][em.launch_mode];
            ui.send(json!({
                "t": "pc_save_game",
                "is_new": em.is_new,
                "id": if em.is_new { custom_id.trim().to_string() } else { em.orig_id.clone() },
                "name": name.trim(),
                "exe_path": exe_val.trim(),
                "launch_mode": mode,
                "launch_args": launch_args,
                "external_args": external_args,
                "run_as_admin": em.run_as_admin,
                "priority_boost": em.priority_boost,
                "remember_window_pos": em.remember_pos,
                "tags": tags.trim(),
                "memo": memo.trim(),
            }));
            return;
        }
        if ui.button(Rect::new(r.right() - 120.0, by, 104.0, 32.0), "キャンセル", Btn::Normal) {
            return;
        }
        self.pc_edit = Some(em);
    }

    fn pc_group_modal(&mut self, ui: &mut Ui) {
        let Some(mut ge) = self.pc_group_edit.take() else { return };
        let games = self.pc_data["games"].as_array().cloned().unwrap_or_default();
        let full = ui.full();
        ui.fill(full, theme::hexa(0x000000, 0.58));
        let h = (170.0 + (games.len() as f32 / 2.0).ceil() * 30.0).min(full.h - 40.0);
        let r = full.center_in(580.0, h);
        ui.panel(r);
        let title = if ge.orig.is_empty() { "📁 PC起動グループを作成".to_string() } else { format!("📁 PCグループ編集：{}", ge.orig) };
        ui.text(Rect::new(r.x + 16.0, r.y + 12.0, r.w - 32.0, 24.0), &title, theme::FS_MID, theme::TEXT, true, 0);
        let init = if ge.first { ge.orig.clone() } else { String::new() };
        let name = ui.edit(ID_PC_GRP_NAME, Rect::new(r.x + 16.0, r.y + 44.0, 240.0, 30.0), &init, "グループ名（例：毎日周回PC）");
        if ge.first {
            ui.set_edit(ID_PC_GRP_NAME, &ge.orig);
            ge.first = false;
        }
        let (dh, _) = ui.choice_row(r.x + 266.0, r.y + 44.0, r.w - 282.0, &["1 秒間隔", "2 秒間隔", "3 秒間隔", "5 秒間隔"], Some(ge.delay_idx), 30.0);
        if let Some(i) = dh {
            ge.delay_idx = i;
        }
        let view = Rect::new(r.x + 8.0, r.y + 84.0, r.w - 16.0, (r.bottom() - 54.0 - (r.y + 84.0)).max(60.0));
        let off = ui.scroll_begin(SCROLL_GRP, view);
        let mut y = view.y + 4.0 - off;
        let cw = (view.w - 24.0) / 2.0;
        for (i, g) in games.iter().enumerate() {
            let gid = g["id"].as_str().unwrap_or("").to_string();
            let on = ge.picked.contains(&gid);
            let cx = view.x + 8.0 + (i % 2) as f32 * (cw + 8.0);
            let (c, _) = ui.check(cx, y, cw, g["name"].as_str().unwrap_or(""), on, None);
            if c {
                if on { ge.picked.remove(&gid); } else { ge.picked.insert(gid); }
            }
            if i % 2 == 1 {
                y += 30.0;
            }
        }
        let end_y = if games.len() % 2 == 1 { y + 30.0 } else { y };
        ui.scroll_end(SCROLL_GRP, view, end_y + 6.0, off);
        let by = r.bottom() - 46.0;
        if ui.button(Rect::new(r.right() - 330.0, by, 200.0, 32.0), "💾 グループ保存", Btn::Primary) && !name.trim().is_empty() && !ge.picked.is_empty() {
            let ids: Vec<String> = ge.picked.iter().cloned().collect();
            let delay_ms = [1000u32, 2000, 3000, 5000][ge.delay_idx];
            ui.send(json!({ "t": "pc_group_save", "orig_name": ge.orig, "name": name.trim(), "delay_ms": delay_ms, "ids": ids }));
            return;
        }
        if ui.button(Rect::new(r.right() - 120.0, by, 104.0, 32.0), "キャンセル", Btn::Normal) {
            return;
        }
        self.pc_group_edit = Some(ge);
    }

    fn pc_ext_modal(&mut self, ui: &mut Ui) {
        let Some(mut em) = self.pc_ext_modal.take() else { return };
        if self.preset_pick.is_some() {
            self.pc_ext_modal = Some(em);
            return;
        }
        let full = ui.full();
        ui.fill(full, theme::hexa(0x000000, 0.58));
        let r = full.center_in(600.0, 270.0);
        ui.panel(r);
        ui.text(Rect::new(r.x + 16.0, r.y + 12.0, r.w - 32.0, 24.0), "⚙ 外部コマンド連携設定", theme::FS_MID, theme::TEXT, true, 0);

        let lw = 132.0;
        let fw = r.w - lw - 32.0;
        ui.text(Rect::new(r.x + 16.0, r.y + 52.0, lw, 22.0), "ランチャー(.exe)：", theme::FS, theme::SUB, false, 0);
        let init_e = if em.first { em.exe_path.clone() } else { String::new() };
        let exe_val = ui.edit(ID_PC_EXT_EXE, Rect::new(r.x + 16.0 + lw, r.y + 48.0, fw - 86.0, 28.0), &init_e, r"C:\path\to\tool.exe");
        if let Some(pe) = em.pending_exe.take() {
            ui.set_edit(ID_PC_EXT_EXE, &pe);
            em.exe_path = pe;
        } else if em.first {
            ui.set_edit(ID_PC_EXT_EXE, &em.exe_path);
        }
        if ui.button(Rect::new(r.right() - 94.0, r.y + 48.0, 78.0, 28.0), "📂 参照", Btn::Normal) {
            ui.send_t("pc_pick_ext_exe");
        }

        ui.text(Rect::new(r.x + 16.0, r.y + 92.0, lw, 22.0), "引数テンプレート：", theme::FS, theme::SUB, false, 0);
        let init_t = if em.first { em.args_template.clone() } else { String::new() };
        let tpl = ui.edit(ID_PC_EXT_TPL, Rect::new(r.x + 16.0 + lw, r.y + 88.0, fw - 110.0, 28.0), &init_t, "{product_id}");
        if em.first {
            ui.set_edit(ID_PC_EXT_TPL, &em.args_template);
            em.first = false;
        }
        let pr = Rect::new(r.right() - 120.0, r.y + 88.0, 104.0, 28.0);
        if ui.button(pr, "📋 プリセット", Btn::Normal) {
            self.preset_pick = Some(PresetPick {
                launch: false,
                field: ID_PC_EXT_TPL,
                exe_field: Some(ID_PC_EXT_EXE),
                text: tpl.clone(),
                exe: None,
                cat: 0,
                title: "引数テンプレート",
            });
        }
        ui.tip(pr, "引数の形を説明つきの一覧から選べます（必要ならランチャーも一緒に入ります）");

        ui.text(
            Rect::new(r.x + 16.0, r.y + 128.0, r.w - 32.0, 56.0),
            "利用可能な変数：{product_id}（製品ID） / {game_type}（ACL/GCL） / {exe} / {dir} / {args}\nゲームごとの設定で「外部ランチャー連携」を選んだ場合にこのプログラムへ引数を渡して起動します。",
            theme::FS_SMALL,
            theme::SUB,
            false,
            0,
        );

        let by = r.bottom() - 46.0;
        if ui.button(Rect::new(r.right() - 270.0, by, 140.0, 32.0), "💾 設定を保存", Btn::Primary) {
            ui.send(json!({ "t": "pc_save_ext", "exe_path": exe_val.trim(), "args_template": tpl }));
            return;
        }
        if ui.button(Rect::new(r.right() - 120.0, by, 104.0, 32.0), "キャンセル", Btn::Normal) {
            return;
        }
        self.pc_ext_modal = Some(em);
    }

    /// 引数のプリセットを選ぶ画面（説明つき）
    fn preset_modal(&mut self, ui: &mut Ui) {
        use crate::features::arg_presets as ap;
        let Some(mut pk) = self.preset_pick.take() else { return };
        let cats = if pk.launch { ap::LAUNCH } else { ap::TEMPLATE };
        let full = ui.full();
        ui.fill(full, theme::hexa(0x000000, 0.62));
        let r = full.center_in((full.w - 40.0).min(780.0), (full.h - 40.0).min(700.0));
        ui.panel(r);
        ui.text(Rect::new(r.x + 16.0, r.y + 12.0, r.w - 32.0, 24.0), &format!("📋 {}のプリセット", pk.title), theme::FS_MID, theme::TEXT, true, 0);
        let names: Vec<&str> = cats.iter().map(|c| c.name).collect();
        let (hit, _) = ui.choice_row(r.x + 16.0, r.y + 44.0, r.w - 32.0, &names, Some(pk.cat), 28.0);
        if let Some(i) = hit {
            if i != pk.cat {
                pk.cat = i;
                ui.scroll_to_top(SCROLL_PRESET);
            }
        }
        let cat = &cats[pk.cat.min(cats.len() - 1)];
        let mut y = r.y + 80.0;
        y += ui.note(r.x + 16.0, y, r.w - 32.0, cat.note);
        let how = if cat.replace { "「入れ替える」で欄の中身をまるごと置き換えます。" } else { "「＋ 足す」で今の内容の後ろに足します。同じ種類（解像度どうしなど）は入れ替わります。" };
        y += ui.note(r.x + 16.0, y, r.w - 32.0, how);

        let foot_h = 118.0;
        let view = Rect::new(r.x + 8.0, y + 4.0, r.w - 16.0, (r.bottom() - foot_h - y - 10.0).max(60.0));
        let off = ui.scroll_begin(SCROLL_PRESET, view);
        let mut cy = view.y + 4.0 - off;
        let bw = 112.0;
        for it in cat.items {
            let card_w = view.w - 24.0;
            let tw = card_w - bw - 34.0;
            let dh = ui.measure_wrap(it.desc, theme::FS_SMALL + 0.5, false, tw);
            let h = 54.0 + dh + 10.0;
            let card = Rect::new(view.x + 8.0, cy, card_w, h);
            let on = !cat.replace && ap::contains(&pk.text, it.text);
            let same = cat.replace && pk.text.trim() == it.text;
            let hov = ui.hover(card);
            ui.round(card, 8.0, if on || same { theme::hex(0x274679) } else if hov { theme::BTN_HOVER } else { theme::BTN });
            ui.text(Rect::new(card.x + 12.0, cy + 8.0, tw, 20.0), it.label, theme::FS, theme::TEXT, true, 0);
            ui.text(Rect::new(card.x + 12.0, cy + 30.0, tw, 18.0), it.text, theme::FS_SMALL, theme::SUB, false, 0);
            ui.text_wrap(card.x + 12.0, cy + 52.0, tw, it.desc, theme::FS_SMALL + 0.5, theme::SUB, false);
            let label = if cat.replace {
                if same { "✓ 入っています" } else { "入れ替える" }
            } else if on {
                "✓ 外す"
            } else {
                "＋ 足す"
            };
            let br = Rect::new(card.right() - bw - 10.0, cy + (h - 30.0) / 2.0, bw, 30.0);
            if ui.button(br, label, Btn::Normal) {
                if on {
                    pk.text = ap::remove(&pk.text, it.text);
                } else {
                    pk.text = ap::apply(&pk.text, cat, it);
                    if !it.exe.is_empty() {
                        pk.exe = Some(it.exe.to_string());
                    }
                }
            }
            cy += h + 8.0;
        }
        ui.scroll_end(SCROLL_PRESET, view, cy, off);

        let fy = r.bottom() - foot_h;
        ui.hline(r.x + 16.0, fy, r.w - 32.0, theme::BORDER);
        ui.text(Rect::new(r.x + 16.0, fy + 8.0, 90.0, 20.0), "入る内容：", theme::FS_SMALL + 0.5, theme::SUB, false, 0);
        let shown = if pk.text.trim().is_empty() { "（空）".to_string() } else { pk.text.clone() };
        let th = ui.text_wrap(r.x + 100.0, fy + 8.0, r.w - 116.0, &shown, theme::FS_SMALL + 0.5, theme::TEXT, false);
        if let Some(e) = pk.exe.clone() {
            let msg = if pk.exe_field.is_some() {
                format!("ランチャー（.exe）も {e} にします")
            } else {
                format!("ランチャー（.exe）を {e} にしてください（PC版ゲームのタブの「⚙ 外部コマンド連携設定」）")
            };
            ui.text(Rect::new(r.x + 16.0, fy + 12.0 + th.max(18.0), r.w - 32.0, 18.0), &msg, theme::FS_SMALL, theme::WARN, false, 0);
        }
        let by = r.bottom() - 46.0;
        if ui.button(Rect::new(r.x + 16.0, by, 110.0, 32.0), "空にする", Btn::Normal) {
            pk.text.clear();
            pk.exe = None;
        }
        if ui.button(Rect::new(r.right() - 270.0, by, 140.0, 32.0), "決定", Btn::Primary) {
            ui.set_edit(pk.field, &pk.text);
            if let (Some(f), Some(e)) = (pk.exe_field, pk.exe.as_ref()) {
                ui.set_edit(f, e);
            }
            return;
        }
        if ui.button(Rect::new(r.right() - 120.0, by, 104.0, 32.0), "キャンセル", Btn::Normal) {
            return;
        }
        self.preset_pick = Some(pk);
    }

    fn group_modal(&mut self, ui: &mut Ui) {
        let Some(mut ge) = self.group.take() else { return };
        let games = self.games();
        let full = ui.full();
        ui.fill(full, theme::hexa(0x000000, 0.55));
        let h = (150.0 + (games.len() as f32 / 2.0).ceil() * 30.0).min(full.h - 40.0);
        let r = full.center_in(560.0, h);
        ui.panel(r);
        let title = if ge.orig.is_empty() { "📁 起動グループを作成".to_string() } else { format!("📁 グループ編集：{}", ge.orig) };
        ui.text(Rect::new(r.x + 16.0, r.y + 12.0, r.w - 32.0, 24.0), &title, theme::FS_MID, theme::TEXT, true, 0);
        let init = if ge.first { ge.orig.clone() } else { String::new() };
        let name = ui.edit(ID_GRP_NAME, Rect::new(r.x + 16.0, r.y + 44.0, 260.0, 30.0), &init, "グループ名（例：日課セット）");
        if ge.first {
            ui.set_edit(ID_GRP_NAME, &ge.orig);
            ge.first = false;
        }
        let (l, _) = ui.choice_row(r.x + 286.0, r.y + 44.0, r.w - 300.0, &["自動格子", "2列", "3列", "主画面+一覧"], Some(ge.layout), 30.0);
        if let Some(i) = l {
            ge.layout = i;
        }
        let view = Rect::new(r.x + 8.0, r.y + 80.0, r.w - 16.0, (r.bottom() - 54.0 - (r.y + 80.0)).max(60.0));
        let off = ui.scroll_begin(SCROLL_GRP, view);
        let mut y = view.y + 4.0 - off;
        let cw = (view.w - 24.0) / 2.0;
        for (i, g) in games.iter().enumerate() {
            let k = game_key(g);
            let on = ge.picked.contains(&k);
            let cx = view.x + 8.0 + (i % 2) as f32 * (cw + 8.0);
            let (c, _) = ui.check(cx, y, cw, g["name"].as_str().unwrap_or(""), on, None);
            if c {
                if on {
                    ge.picked.remove(&k);
                } else {
                    ge.picked.insert(k);
                }
            }
            if i % 2 == 1 {
                y += 30.0;
            }
        }
        let end_y = if games.len() % 2 == 1 { y + 30.0 } else { y };
        ui.scroll_end(SCROLL_GRP, view, end_y + 6.0, off);
        let by = r.bottom() - 46.0;
        if ui.button(Rect::new(r.right() - 330.0, by, 200.0, 32.0), "💾 グループ保存", Btn::Primary) && !name.trim().is_empty() && !ge.picked.is_empty() {
            let keys: Vec<String> = ge.picked.iter().cloned().collect();
            ui.send(json!({ "t": "group_save", "orig_name": ge.orig, "name": name.trim(), "layout": (["auto", "cols2", "cols3", "spotlight"][ge.layout]), "keys": keys }));
            return;
        }
        if ui.button(Rect::new(r.right() - 120.0, by, 104.0, 32.0), "キャンセル", Btn::Normal) {
            return;
        }
        self.group = Some(ge);
    }
}

impl View for Launcher {
    fn frame(&mut self, ui: &mut Ui) {
        if self.data["multi_view"].as_bool() == Some(true) {
            multiview_bar::frame(self, ui);
            return;
        }
        let full = ui.full();
        // 画面を覆う小窓（設定・プリセットなど）が開いている間は、後ろの画面にクリックを渡さない
        let modal = self.has_modal();
        let held = modal.then(|| ui.hold_input());
        let bar_h = self.data["bar_h"].as_f64().unwrap_or(30.0) as f32;
        let area = Rect::new(0.0, 0.0, full.w, (full.h - bar_h).max(100.0)).pad(18.0, 12.0);
        let mut y = area.y;
        // スクロールバーの分を除いた幅。見出し・タブ・お知らせ・一覧の全部で同じ幅を使う
        let cw = area.w - 10.0;
        y += self.header(ui, Rect::new(area.x, y, cw, 60.0));
        if let Some(rel) = self.data["latest_release"].as_object().filter(|_| !self.upd_dismissed) {
            let r = Rect::new(area.x, y, cw, 40.0);
            ui.panel(r);
            let tag = rel.get("tag").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let url = rel.get("url").cloned().unwrap_or(Value::Null);
            ui.text(Rect::new(r.x + 12.0, r.y, r.w - 344.0, 40.0), &format!("新バージョン {tag} が公開されています（今 v{}）", self.data["app_version"].as_str().unwrap_or("")), theme::FS, theme::hex(0xA8F5CF), true, 0);
            if ui.button(Rect::new(r.right() - 330.0, r.y + 5.0, 220.0, 30.0), "ダウンロードページを開く", Btn::Normal) {
                ui.send_kv("open_release_url", "url", json!(url));
            }
            if ui.button(Rect::new(r.right() - 108.0, r.y + 5.0, 96.0, 30.0), "閉じる", Btn::Normal) {
                self.upd_dismissed = true;
            }
            y += 48.0;
        }
        y += self.tabs(ui, area.x, y, cw);
        if !self.notice.is_empty() {
            let n = self.notice.clone();
            ui.text(Rect::new(area.x, y, area.w, 22.0), &n, theme::FS, theme::hex(0xFFD166), true, 0);
            y += 26.0;
        }
        let view = Rect::new(0.0, y, full.w, area.bottom() - y + 12.0);
        let off = ui.scroll_begin(SCROLL_MAIN, view);
        let cy = y + 4.0 - off;
        let end = match self.tab {
            Tab::PcGames => self.pc_games(ui, area.x, cy, cw, false),
            Tab::Steam => self.pc_games(ui, area.x, cy, cw, true),
            Tab::MyGames => self.my_games(ui, area.x, cy, cw),
            Tab::Search => self.search(ui, area.x, cy, cw),
            Tab::Gallery => self.gallery(ui, area.x, cy, cw),
            Tab::Stats => self.stats(ui, area.x, cy, cw),
        };
        ui.scroll_end(SCROLL_MAIN, view, end + 10.0, off);
        if let Some(h) = held {
            ui.restore_input(h);
        }
        self.group_modal(ui);
        self.trim_panel(ui);
        self.pc_edit_modal(ui);
        self.pc_group_modal(ui);
        self.pc_ext_modal(ui);
        self.preset_modal(ui);
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_times_use_one_format() {
        assert_eq!(super::num(0), "0");
        assert_eq!(super::num(999), "999");
        assert_eq!(super::num(2048), "2,048");
        assert_eq!(super::num(1_234_567), "1,234,567");
        assert_eq!(super::fmt_playtime(3900), "1 時間 5 分");
        assert_eq!(crate::sidekit::left_text(3900), super::fmt_playtime(3900));
        assert_eq!(crate::sidekit::left_text(65), "1 分 5 秒");
    }

    #[test]
    fn kana_normalization_matches_hiragana_and_katakana() {
        assert_eq!(norm_kana("アイギス"), norm_kana("あいぎす"));
        assert_eq!(norm_kana("城 プロ:RE"), "城ぷろre");
        assert_eq!(fmt_playtime(30), "1 分未満");
        assert_eq!(fmt_playtime(3660), "1 時間 1 分");
        assert_eq!(fmt_playtime(7200), "2 時間");
        assert_eq!(game_key(&json!({"host":"h","id":"a"})), "h:a");
    }
}
