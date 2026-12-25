//! ゲーム一覧（games.json）・ゲーム別解像度/画質/アイコン管理・プレイヤー設定（settings.json）・検索カタログ。

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

pub const HOST_DMM: &str = "play.games.dmm.com";
pub const HOST_FANZA: &str = "play.games.dmm.co.jp";

pub const DEFAULT_GAME_W: u32 = 1280;
pub const DEFAULT_GAME_H: u32 = 720;

/// 設定マイグレーション用バージョン
/// - 1: v0.3.9 の強制引き伸ばし既定を縦横比維持へ自動復帰
/// - 2: v0.4.0 のバックグラウンド低メモリ・GPU 15fps 抑制の既定を OFF（裏ゲーム停止/減速防止）へ移行
/// - 3: Multi-View 非アクティブタイル省負荷 30fps 上限の既定を ON へ移行
pub const SETTINGS_VER: u32 = 3;

pub fn norm_res_target(raw: &str) -> String {
    match raw {
        "wqhd" => "wqhd".to_string(),
        "4k" => "4k".to_string(),
        _ => "fhd".to_string(),
    }
}

/// 基準モニタ別の快適なウィンドウ内ゲーム領域の上限枠（基本は FHD 基準・WQHD/4K はおまけオプション）
pub fn res_target_bounds(target: &str) -> (u32, u32) {
    match target {
        "wqhd" => (2240, 1260),
        "4k" => (3200, 1800),
        _ => (1600, 900),
    }
}

pub fn res_target_label(target: &str) -> &'static str {
    match target {
        "wqhd" => "WQHD基準",
        "4k" => "4K基準",
        _ => "FHD基準",
    }
}

/// ゲームのネイティブ解像度 (gw, gh) と基準モニタから、縦横比を厳密に維持した最適解像度 (w, h) を計算する。
/// `max_work_wh` にモニタの作業領域（論理サイズ）を渡すと画面外にはみ出さないよう安全に収める。
pub fn optimal_game_resolution(
    gw: u32,
    gh: u32,
    target: &str,
    max_work_wh: Option<(u32, u32)>,
) -> (u32, u32) {
    let gw_f = gw.max(320) as f64;
    let gh_f = gh.max(240) as f64;
    let (mut bw, mut bh) = res_target_bounds(target);
    if let Some((mw, mh)) = max_work_wh {
        if mw >= 640 && mh >= 360 {
            bw = bw.min(mw);
            bh = bh.min(mh);
        }
    }
    let scale = (bw as f64 / gw_f).min(bh as f64 / gh_f).clamp(0.5, 4.0);
    let mut ow = ((gw_f * scale).round() as u32).clamp(320, bw.max(320));
    let oh = ((gh_f * scale).round() as u32).clamp(240, bh.max(240));
    let exact_w = ((oh as f64) * (gw_f / gh_f)).round() as u32;
    if exact_w >= 320 && exact_w <= bw {
        ow = exact_w;
    }
    (ow, oh)
}

/// ゲームのアスペクト比ラベルを返す
pub fn aspect_label(gw: u32, gh: u32) -> &'static str {
    if gw < 320 || gh < 240 {
        return "自動";
    }
    let r = (gw as f64) / (gh as f64);
    if (r - 16.0 / 9.0).abs() < 0.03 {
        "16:9"
    } else if (r - 5.0 / 3.0).abs() < 0.03 {
        "5:3"
    } else if (r - 16.0 / 10.0).abs() < 0.03 {
        "16:10"
    } else if (r - 3.0 / 2.0).abs() < 0.03 {
        "3:2"
    } else if (r - 4.0 / 3.0).abs() < 0.03 {
        "4:3"
    } else {
        ""
    }
}

/// 設定の JSON を読む。先頭の BOM（メモ帳で保存すると付く）は外す。
/// #28 読めないときは「<名前>.broken-<時刻>」に写して残し、`.bak.1`〜`.bak.3` の控えから読めるものを使う
/// （控えも無ければ None。空として起動して次の保存で中身が消えないように、壊れた中身は消さない）
pub fn read_json(path: &Path) -> Option<Value> {
    crate::config_store::read_with_rollback(path, parse_json)
}

/// ファイルが変わったかどうかの目印（パス・大きさ・更新時刻。無いファイルは None）
pub type FileStamp = (PathBuf, Option<(u64, std::time::SystemTime)>);

/// ファイルが変わっていなければ、前に読んで作った値をそのまま返す
pub fn cached_by_file<T: Clone>(slot: &std::sync::Mutex<Option<(FileStamp, T)>>, path: &Path, make: impl FnOnce() -> T) -> T {
    // 目印は読む前に取る（読んでいる間に変わったら、次に読み直す）
    let stamp: FileStamp = (path.to_path_buf(), fs::metadata(path).ok().and_then(|m| Some((m.len(), m.modified().ok()?))));
    if let Some((at, v)) = slot.lock().ok().as_deref().and_then(|g| g.as_ref()) {
        if *at == stamp {
            return v.clone();
        }
    }
    let v = make();
    if let Ok(mut g) = slot.lock() {
        *g = Some((stamp, v.clone()));
    }
    v
}

pub fn parse_json(bytes: &[u8]) -> Option<Value> {
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF".as_slice()).unwrap_or(bytes);
    if body.iter().all(|b| b.is_ascii_whitespace()) {
        return None;
    }
    std::str::from_utf8(body).ok().and_then(|s| serde_json::from_str::<Value>(s).ok())
}

/// 設定ファイル・タイマー等の破損を防ぐためのアトミック保存（#28：書き出しを待ってから入れ替え、`.json` は 3 世代の控えを残す）
pub fn atomic_write(path: &Path, bytes: &[u8]) -> bool {
    crate::config_store::write_atomic(path, bytes).is_ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameEntry {
    pub id: String,
    pub name: String,
    /// `"play.games.dmm.com"`（一般）・`"play.games.dmm.co.jp"`（R18 / FANZA）・外部ゲーム時はそのホスト名
    pub host: String,
    /// 非 DMM の外部 Web ゲーム URL（空のときは DMM / FANZA として扱う）
    pub custom_url: String,
    /// 0 の場合は `#game_frame` のネイティブ解像度を自動検出する
    pub width: u32,
    pub height: u32,
    pub offset_x: i32,
    pub offset_y: i32,
    pub favorite: bool,
    /// 外部アイコン URL（ローカルキャッシュがある場合はそちらを優先表示）
    pub icon_url: String,
    /// ゲーム個別の画質設定（None = 共通設定を使用）
    pub gpu_upscale: Option<String>,
    pub gpu_sharpness: Option<u8>,
    pub css_filter: Option<String>,
    pub integer_scale: Option<bool>,
    /// ゲーム個別の FPS 上限・非アクティブ常時動作・個別音量・プレイ時間記録
    pub fps_limit: Option<u32>,
    pub keep_bg_active: Option<bool>,
    pub fast_cors: Option<bool>,
    pub volume: u8,
    pub play_secs_total: u64,
    pub play_secs_today: u64,
    pub play_today_date: String,
    /// タグ・メモ・個別デフォルトミュート・最終プレイ日時・別枠ウィンドウ位置記憶
    pub tags: String,
    pub memo: String,
    /// v1.4.0（C-03）Wiki の検索 URL（{q} が読み取った文字に置き換わる。空なら Google で「ゲーム名 wiki」）
    pub wiki_search: String,
    pub muted: bool,
    pub last_played: i64,
    pub child_x: Option<i32>,
    pub child_y: Option<i32>,
    pub child_w: Option<u32>,
    pub child_h: Option<u32>,
    /// v0.7.0 省メモリのゲーム別上書き（DPI 1.0 描画・裏で完全一時停止の許可）
    pub memory_opt: crate::memory_opt::GameMemoryOpt,
    /// v1.0 8章のゲーム別設定（極小リサイズ・GPU プロセス隔離・ANGLE）
    pub runtime_opt: crate::runtime_opt::GameRuntimeOpt,
}

impl GameEntry {
    pub fn is_dmm(&self) -> bool {
        self.custom_url.is_empty() && is_supported_game_host(&self.host)
    }

    pub fn url(&self) -> String {
        if !self.custom_url.is_empty() {
            self.custom_url.clone()
        } else {
            format!("https://{}/game/{}", self.host, self.id)
        }
    }

    pub fn key(&self) -> String {
        format!("{}:{}", self.host, self.id)
    }

    pub fn safe_icon_stem(&self) -> String {
        if self.host == HOST_FANZA {
            format!("fanza_{}", self.id)
        } else if self.host == HOST_DMM {
            format!("dmm_{}", self.id)
        } else {
            let safe_host: String = self
                .host
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .take(48)
                .collect();
            format!("ext_{safe_host}_{}", self.id)
        }
    }

    pub fn effective_size(&self) -> (u32, u32) {
        if self.width >= 320 && self.height >= 240 {
            (self.width, self.height)
        } else {
            (DEFAULT_GAME_W, DEFAULT_GAME_H)
        }
    }

    pub fn has_custom_quality(&self) -> bool {
        self.gpu_upscale.is_some()
            || self.gpu_sharpness.is_some()
            || self.css_filter.is_some()
            || self.integer_scale.is_some()
    }

    pub fn clear_custom_quality(&mut self) {
        self.gpu_upscale = None;
        self.gpu_sharpness = None;
        self.css_filter = None;
        self.integer_scale = None;
    }

    pub fn add_play_secs(&mut self, secs: u64, today_date: &str) {
        if self.play_today_date != today_date {
            self.play_secs_today = 0;
            self.play_today_date = today_date.to_string();
        }
        self.play_secs_total = self.play_secs_total.saturating_add(secs);
        self.play_secs_today = self.play_secs_today.saturating_add(secs);
    }

    pub fn new_basic(id: String, name: String, host: String, width: u32, height: u32, offset_x: i32) -> Self {
        GameEntry {
            id,
            name,
            host,
            custom_url: String::new(),
            width,
            height,
            offset_x,
            offset_y: 0,
            favorite: false,
            icon_url: String::new(),
            gpu_upscale: None,
            gpu_sharpness: None,
            css_filter: None,
            integer_scale: None,
            fps_limit: None,
            keep_bg_active: None,
            fast_cors: None,
            volume: 100,
            play_secs_total: 0,
            play_secs_today: 0,
            play_today_date: String::new(),
            tags: String::new(),
            memo: String::new(),
            wiki_search: String::new(),
            muted: false,
            last_played: 0,
            child_x: None,
            child_y: None,
            child_w: None,
            child_h: None,
            memory_opt: crate::memory_opt::GameMemoryOpt::default(),
            runtime_opt: crate::runtime_opt::GameRuntimeOpt::default(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "host": self.host,
            "custom_url": self.custom_url,
            "width": self.width,
            "height": self.height,
            "offset_x": self.offset_x,
            "offset_y": self.offset_y,
            "favorite": self.favorite,
            "icon_url": self.icon_url,
            "gpu_upscale": self.gpu_upscale,
            "gpu_sharpness": self.gpu_sharpness,
            "css_filter": self.css_filter,
            "integer_scale": self.integer_scale,
            "fps_limit": self.fps_limit,
            "keep_bg_active": self.keep_bg_active,
            "fast_cors": self.fast_cors,
            "volume": self.volume,
            "play_secs_total": self.play_secs_total,
            "play_secs_today": self.play_secs_today,
            "play_today_date": self.play_today_date,
            "tags": self.tags,
            "memo": self.memo,
            "wiki_search": self.wiki_search,
            "muted": self.muted,
            "last_played": self.last_played,
            "child_x": self.child_x,
            "child_y": self.child_y,
            "child_w": self.child_w,
            "child_h": self.child_h,
            "memory_opt": self.memory_opt.to_value(),
            "runtime_opt": self.runtime_opt.to_value(),
        })
    }

    pub fn to_launcher_json(&self, icons: &IconIndex, res_target: &str) -> Value {
        let mut v = self.to_json();
        if let Some(m) = v.as_object_mut() {
            let (icon_file, icon_ver) = icons.find(self).unwrap_or_default();
            let (ew, eh) = self.effective_size();
            let (opt_w, opt_h) = optimal_game_resolution(ew, eh, res_target, None);
            m.insert("icon_file".into(), json!(icon_file));
            m.insert("icon_ver".into(), json!(icon_ver));
            m.insert("has_custom_quality".into(), json!(self.has_custom_quality()));
            m.insert("aspect_label".into(), json!(aspect_label(ew, eh)));
            m.insert("optimal_w".into(), json!(opt_w));
            m.insert("optimal_h".into(), json!(opt_h));
            m.insert("fast_cors".into(), json!(self.fast_cors));
            m.insert("is_dmm".into(), json!(self.is_dmm()));
            m.insert("url".into(), json!(self.url()));
        }
        v
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let id = v["id"].as_str()?.trim().to_string();
        if !valid_id(&id) {
            return None;
        }
        let name = v["name"].as_str().unwrap_or(&id).trim().to_string();
        let parsed_ext = v["custom_url"].as_str().and_then(sanitize_external_url);
        let (host, custom_url) = if let Some((u_host, u_url)) = parsed_ext {
            let raw_h = v["host"]
                .as_str()
                .map(normalize_game_host)
                .filter(|h| !is_supported_game_host(h))
                .unwrap_or(u_host);
            (raw_h, u_url)
        } else {
            (normalize_host(v["host"].as_str().unwrap_or(HOST_FANZA)).to_string(), String::new())
        };
        let (def_w, def_h, def_ox) = known_game_metrics(&id);
        let raw_w = v["width"].as_u64().map(|n| n as u32).unwrap_or(def_w);
        let raw_h = v["height"].as_u64().map(|n| n as u32).unwrap_or(def_h);
        let bad_aigis_raw = (id == "aigis" || id == "aigisc") && raw_w == 970 && raw_h == 720;
        let use_known = (bad_aigis_raw || raw_w < 320 || raw_h < 240) && def_w >= 320 && def_h >= 240;
        let width = if use_known { def_w } else { raw_w };
        let height = if use_known { def_h } else { raw_h };
        let raw_ox = v["offset_x"].as_i64().map(|n| n as i32).unwrap_or(def_ox);
        let offset_x = if use_known && raw_ox == 0 { def_ox } else { raw_ox };
        let offset_y = v["offset_y"].as_i64().map(|n| n as i32).unwrap_or(0);
        let favorite = v["favorite"].as_bool().unwrap_or(false);
        let icon_url = v["icon_url"].as_str().unwrap_or("").trim().to_string();
        let gpu_upscale = v["gpu_upscale"]
            .as_str()
            .filter(|m| matches!(*m, "off" | "fsr1" | "anime4k" | "cas" | "anime4k_cnn"))
            .map(str::to_string);
        let gpu_sharpness = v["gpu_sharpness"].as_u64().map(|n| n.min(100) as u8);
        let css_filter = v["css_filter"]
            .as_str()
            .filter(|m| matches!(*m, "off" | "pixelated"))
            .map(str::to_string);
        let integer_scale = v["integer_scale"].as_bool();
        let fps_limit = v["fps_limit"]
            .as_u64()
            .filter(|n| matches!(*n, 0 | 15 | 30 | 60))
            .map(|n| n as u32);
        let keep_bg_active = v["keep_bg_active"].as_bool();
        let fast_cors = v["fast_cors"].as_bool();
        let volume = v["volume"].as_u64().map(|n| n.min(100) as u8).unwrap_or(100);
        let play_secs_total = v["play_secs_total"].as_u64().unwrap_or(0);
        let play_secs_today = v["play_secs_today"].as_u64().unwrap_or(0);
        let play_today_date = v["play_today_date"].as_str().unwrap_or("").to_string();
        let tags = v["tags"].as_str().unwrap_or("").trim().to_string();
        let memo = v["memo"].as_str().unwrap_or("").trim().to_string();
        let wiki_search = crate::features::ocr::sanitize_search_url(v["wiki_search"].as_str().unwrap_or(""));
        let muted = v["muted"].as_bool().unwrap_or(false);
        let last_played = v["last_played"].as_i64().unwrap_or(0);
        let child_x = v["child_x"].as_i64().map(|n| n as i32);
        let child_y = v["child_y"].as_i64().map(|n| n as i32);
        let child_w = v["child_w"].as_u64().map(|n| n as u32);
        let child_h = v["child_h"].as_u64().map(|n| n as u32);
        let display_name = if name.is_empty() { id.clone() } else { name };
        Some(GameEntry {
            id,
            name: display_name,
            host,
            custom_url,
            width,
            height,
            offset_x,
            offset_y,
            favorite,
            icon_url,
            gpu_upscale,
            gpu_sharpness,
            css_filter,
            integer_scale,
            fps_limit,
            keep_bg_active,
            fast_cors,
            volume,
            play_secs_total,
            play_secs_today,
            play_today_date,
            tags,
            memo,
            wiki_search,
            muted,
            last_played,
            child_x,
            child_y,
            child_w,
            child_h,
            memory_opt: crate::memory_opt::GameMemoryOpt::from_json(&v["memory_opt"]),
            runtime_opt: crate::runtime_opt::GameRuntimeOpt::from_json(&v["runtime_opt"]),
        })
    }
}

/// よく遊ばれる DMM / FANZA ブラウザゲームの標準寸法・余白ヒント（未登録ゲームは 0=自動検出）
pub fn known_game_metrics(id: &str) -> (u32, u32, i32) {
    match id {
        "aigis" | "aigisc" => (960, 640, 5),
        // 実測（2026-12-11）：作品ごとの本体の大きさ
        "kamipror" => (960, 640, 0),
        "angelicr" => (1136, 640, 0),
        "kancolle" => (1200, 720, 0),
        "flower" | "flower-x" | "tohken" | "bungo" | "kamipro" | "taimanin_rpg" | "taimanin_rpgx"
        | "MistTrainGirls" | "MistTrainGirlsX" => {
            (1136, 640, 0)
        }
        "oshirore" | "monmusutd" | "monmusutdx" | "ayarabu"
        | "ayarabux" | "twinklestarknights" | "twinklestarknightsx" | "legeclo" | "girlscreation"
        | "girlscreationr" | "sweethomemaid" | "sweethomemaid_r" | "angelic"
        | "muvluv_gg_879524" | "muvluv_ggx_538269" | "escalationheroines" | "minashigo_x" | "deeponer" => {
            (1280, 720, 0)
        }
        _ => (0, 0, 0),
    }
}

/// ランチャーの検索＆ワンクリック追加用カタログ（実測検証済みゲームID・公式アイコンURL・ひらがな・略称・推奨解像度付き）
/// コンパクトな静的テーブルから構築してバイナリサイズ（.text / .rdata）を最小化している。
fn for_each_preset(mut f: impl FnMut(&str, &str, &str, &str, bool, u16, u16, i8, &str)) {
    let raw = crate::codec::asset_str(crate::codec::ASSET_PRESET_CATALOG_TSV);
    for line in raw.lines() {
        let mut cols = line.split('\t');
        let (Some(id), Some(name), Some(kana), Some(genre)) = (cols.next(), cols.next(), cols.next(), cols.next()) else {
            continue;
        };
        let fanza = cols.next() == Some("1");
        let w = cols.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let h = cols.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let ox = cols.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let Some(icon_tail) = cols.next() else { continue };
        f(id, name, kana, genre, fanza, w, h, ox, icon_tail);
    }
}

pub fn preset_catalog_json() -> Value {
    let mut items = Vec::new();
    for_each_preset(|id, name, kana, genre, fanza, width, height, offset_x, icon_tail| {
        let host = if fanza { HOST_FANZA } else { HOST_DMM };
        let media = if fanza { "media.games.dmm.co.jp" } else { "media.games.dmm.com" };
        items.push(json!({
            "id": id,
            "name": name,
            "kana": kana,
            "genre": genre,
            "host": host,
            "width": width,
            "height": height,
            "offset_x": offset_x,
            "icon_url": format!("https://{media}/freegame/app/{icon_tail}"),
        }));
    });
    Value::Array(items)
}

// ---- v1.5.0（F-10）カタログの外部 JSON（catalog.json）----

/// 外から来たカタログの 1 件を確かめて整える（おかしなものは None）
pub fn sanitize_catalog_entry(v: &Value) -> Option<Value> {
    let id = v["id"].as_str()?.trim();
    if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return None;
    }
    let host = v["host"].as_str().unwrap_or(HOST_FANZA);
    if host != HOST_FANZA && host != HOST_DMM {
        return None;
    }
    let name: String = v["name"].as_str()?.trim().chars().filter(|c| !c.is_control()).take(60).collect();
    if name.is_empty() {
        return None;
    }
    let text = |k: &str, n: usize| -> String { v[k].as_str().unwrap_or("").trim().chars().filter(|c| !c.is_control()).take(n).collect() };
    let w = v["width"].as_u64().unwrap_or(0);
    let h = v["height"].as_u64().unwrap_or(0);
    let (w, h) = if (320..=2560).contains(&w) && (240..=1440).contains(&h) { (w, h) } else { (0, 0) };
    let icon = v["icon_url"].as_str().filter(|u| u.starts_with("https://") && !u.contains(char::is_whitespace) && u.len() <= 300).unwrap_or("");
    Some(json!({
        "id": id,
        "name": name,
        "kana": text("kana", 120),
        "genre": text("genre", 20),
        "host": host,
        "width": w,
        "height": h,
        "offset_x": v["offset_x"].as_i64().unwrap_or(0).clamp(-100, 200),
        "icon_url": icon,
    }))
}

/// 外のカタログを内蔵に重ねる（同じゲームは上書き、新しいゲームは後ろに足す）
pub fn merge_catalog(base: &mut Vec<Value>, extra: &Value) -> usize {
    let mut n = 0;
    let list = if extra["games"].is_array() { &extra["games"] } else { extra };
    for e in list.as_array().cloned().unwrap_or_default().iter().take(500) {
        let Some(e) = sanitize_catalog_entry(e) else { continue };
        n += 1;
        match base.iter_mut().find(|b| b["id"] == e["id"] && b["host"] == e["host"]) {
            Some(b) => *b = e,
            None => base.push(e),
        }
    }
    n
}

/// 検索に出すカタログ：内蔵＋（あれば）catalog.json
pub fn catalog_json(dir: &Path) -> Value {
    static LAST: std::sync::Mutex<Option<(FileStamp, Value)>> = std::sync::Mutex::new(None);
    let path = dir.join("catalog.json");
    cached_by_file(&LAST, &path, || {
        let mut base = preset_catalog_json().as_array().cloned().unwrap_or_default();
        if let Some(v) = read_json(&path) {
            merge_catalog(&mut base, &v);
        }
        Value::Array(base)
    })
}

pub fn lookup_catalog_name(dir: &Path, id: &str, host: &str) -> Option<String> {
    if let Some(v) = read_json(&dir.join("catalog.json")) {
        if let Some(arr) = v["games"].as_array() {
            for raw in arr {
                if let Some(e) = sanitize_catalog_entry(raw) {
                    if e["id"].as_str() == Some(id) && e["host"].as_str() == Some(host) {
                        if let Some(nm) = e["name"].as_str().filter(|s| !is_placeholder_title(s)) {
                            return Some(nm.to_string());
                        }
                    }
                }
            }
        }
    }
    let mut found = None;
    for_each_preset(|cid, name, _, _, fanza, _, _, _, _| {
        if found.is_none() && cid == id && (if fanza { HOST_FANZA } else { HOST_DMM }) == host && !is_placeholder_title(name) {
            found = Some(name.to_string());
        }
    });
    found
}

/// 読み込んだ JSON を catalog.json に足して保存する。足した数（0 ならエラー）
pub fn import_catalog(dir: &Path, text: &str) -> Result<usize, String> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| "JSON として読めませんでした".to_string())?;
    let mut cur: Vec<Value> = read_json(&dir.join("catalog.json"))
        .and_then(|v| v["games"].as_array().cloned())
        .unwrap_or_default();
    let n = merge_catalog(&mut cur, &v);
    if n == 0 {
        return Err("使えるゲームが入っていませんでした（id・name・host が必要です）".into());
    }
    let out = serde_json::to_string_pretty(&json!({ "play_cockpit_catalog": 1, "games": cur })).unwrap_or_default();
    crate::config_store::write_atomic(&dir.join("catalog.json"), out.as_bytes()).map_err(|e| e.to_string())?;
    Ok(n)
}

fn icons_dir(dir: &Path) -> PathBuf {
    dir.join("icons")
}

/// 生バイト列をローカルの icons フォルダへ保存する（gif/png/jpg/webp・最大 2 MB）
pub fn save_game_icon_bytes(dir: &Path, entry: &GameEntry, ext: &str, bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
        return false;
    }
    if !matches!(ext, "gif" | "png" | "jpg" | "webp") {
        return false;
    }
    let idir = icons_dir(dir);
    let _ = fs::create_dir_all(&idir);
    remove_game_icon(dir, entry);
    fs::write(idir.join(format!("{}.{ext}", entry.safe_icon_stem())), bytes).is_ok()
}

/// data:image/(png|jpeg|webp|gif);base64,... をローカルの icons フォルダへ保存する（最大 1 MB）
pub fn save_game_icon_data_uri(dir: &Path, entry: &GameEntry, data_uri: &str) -> bool {
    let Some((hdr, b64)) = data_uri.split_once(',') else {
        return false;
    };
    let ext = if hdr.starts_with("data:image/png;base64") {
        "png"
    } else if hdr.starts_with("data:image/jpeg;base64") || hdr.starts_with("data:image/jpg;base64") {
        "jpg"
    } else if hdr.starts_with("data:image/webp;base64") {
        "webp"
    } else if hdr.starts_with("data:image/gif;base64") {
        "gif"
    } else {
        return false;
    };
    let Some(bytes) = crate::codec::base64_decode(b64.trim()) else {
        return false;
    };
    save_game_icon_bytes(dir, entry, ext, &bytes)
}

/// 保存済みアイコンのファイル（ネイティブ UI はファイルから直接読む）
const ICON_EXTS: [&str; 4] = ["gif", "png", "jpg", "webp"];

/// アイコンのフォルダの一覧（ファイル名 → 更新時刻）。ランチャーを描き直すたびにゲームの数 × 5 回ファイルを確かめるのをやめ、1 回で済ませる
#[derive(Default)]
pub struct IconIndex {
    dir: PathBuf,
    files: std::collections::HashMap<String, u64>,
}

impl IconIndex {
    pub fn scan(dir: &Path) -> Self {
        let idir = icons_dir(dir);
        let files = fs::read_dir(&idir)
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| {
                        let m = e.metadata().ok().filter(|m| m.is_file() && m.len() > 0)?;
                        let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0);
                        Some((e.file_name().to_string_lossy().to_lowercase(), t))
                    })
                    .collect()
            })
            .unwrap_or_default();
        IconIndex { dir: idir, files }
    }

    /// （ファイル, 更新時刻）。探す順は `game_icon_path` と同じ
    pub fn find(&self, entry: &GameEntry) -> Option<(String, u64)> {
        let stem = entry.safe_icon_stem();
        ICON_EXTS.iter().find_map(|ext| {
            let name = format!("{stem}.{ext}");
            let t = *self.files.get(&name.to_lowercase())?;
            Some((self.dir.join(name).to_string_lossy().into_owned(), t))
        })
    }
}

pub fn game_icon_path(dir: &Path, entry: &GameEntry) -> Option<PathBuf> {
    let idir = icons_dir(dir);
    let stem = entry.safe_icon_stem();
    ICON_EXTS
        .iter()
        .map(|ext| idir.join(format!("{stem}.{ext}")))
        .find(|p| fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false))
}

/// 画像ファイルを data URI に（個別設定でファイルからアイコンを選んだとき）
pub fn image_file_data_uri(p: &Path) -> Option<String> {
    let bytes = fs::read(p).ok().filter(|b| !b.is_empty() && b.len() <= 2 * 1024 * 1024)?;
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return None,
    };
    Some(format!("data:{mime};base64,{}", crate::codec::base64_encode(&bytes)))
}

pub fn load_game_icon_data_uri(dir: &Path, entry: &GameEntry) -> Option<String> {
    let idir = icons_dir(dir);
    let stem = entry.safe_icon_stem();
    for (ext, mime) in [
        ("gif", "image/gif"),
        ("png", "image/png"),
        ("jpg", "image/jpeg"),
        ("webp", "image/webp"),
    ] {
        let p = idir.join(format!("{stem}.{ext}"));
        if let Ok(bytes) = fs::read(&p) {
            if !bytes.is_empty() && bytes.len() <= 2 * 1024 * 1024 {
                let b64 = crate::codec::base64_encode(&bytes);
                return Some(format!("data:{mime};base64,{b64}"));
            }
        }
    }
    None
}

pub fn remove_game_icon(dir: &Path, entry: &GameEntry) {
    let idir = icons_dir(dir);
    let stem = entry.safe_icon_stem();
    for ext in ["gif", "png", "jpg", "webp"] {
        let p = idir.join(format!("{stem}.{ext}"));
        if p.exists() {
            let _ = fs::remove_file(p);
        }
    }
}

pub fn normalize_host(raw: &str) -> &'static str {
    let s = raw.trim().to_ascii_lowercase();
    if s == HOST_DMM || s == "dmm" || s == "general" || s.contains("dmm.com") {
        HOST_DMM
    } else {
        HOST_FANZA
    }
}

pub fn is_valid_external_host(host: &str) -> bool {
    let h = host.trim();
    if h.is_empty() || h.len() > 128 {
        return false;
    }
    let name = match h.split_once(':') {
        Some((n, p)) => {
            if p.is_empty() || p.len() > 5 || !p.chars().all(|c| c.is_ascii_digit()) {
                return false;
            }
            n
        }
        None => h,
    };
    !name.is_empty()
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains("..")
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

pub fn normalize_game_host(raw: &str) -> String {
    let s = raw.trim().to_ascii_lowercase();
    if s == HOST_DMM || s == "dmm" || s == "general" || s == "games.dmm.com" || s.ends_with(".dmm.com") {
        HOST_DMM.to_string()
    } else if s == HOST_FANZA || s == "fanza" || s == "games.dmm.co.jp" || s.ends_with(".dmm.co.jp") {
        HOST_FANZA.to_string()
    } else if is_valid_external_host(&s) {
        s
    } else {
        HOST_FANZA.to_string()
    }
}

pub fn is_placeholder_title(s: &str) -> bool {
    let t = s
        .trim()
        .trim_end_matches(['.', '。', '…', '!', '！', ' ', '\t'])
        .trim();
    if t.is_empty() {
        return true;
    }
    let low = t.to_ascii_lowercase();
    matches!(
        low.as_str(),
        "now loading"
            | "nowloading"
            | "loading"
            | "prev"
            | "dmm games"
            | "fanza games"
            | "dmm"
            | "fanza"
            | "untitled"
            | "about:blank"
    ) || matches!(t, "読み込み中" | "ロード中" | "無題")
        // FANZA のページは、確認前だと「年齢認証 - FANZA」という案内のページになる（ゲームの題名ではない）
        || t.starts_with("年齢認証")
}

pub fn simplify_game_title(raw: &str) -> String {
    let mut s = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    loop {
        let t = s.trim_start();
        let next = if let Some(r) = t.strip_prefix('【') {
            r.split_once('】').map(|(_, a)| a.trim()).filter(|a| !a.is_empty())
        } else if let Some(r) = t.strip_prefix('[') {
            r.split_once(']').map(|(_, a)| a.trim()).filter(|a| !a.is_empty())
        } else {
            None
        };
        match next {
            Some(a) => s = a.to_string(),
            None => {
                s = t.to_string();
                break;
            }
        }
    }
    for sep in [
        "｜", " | ", " │ ", " - オンラインゲーム", " - DMM", " | DMM",
        " - FANZA", " | FANZA", " - 公式", " - ブラウザゲーム", " - 基本無料", " - Official",
    ] {
        if let Some(i) = s.to_ascii_lowercase().find(&sep.to_ascii_lowercase()) {
            if s[..i].trim().chars().count() >= 2 {
                s.truncate(i);
            }
        }
    }
    for tail in ["公式サイト", "公式ページ", "オフィシャルサイト"] {
        if let Some(left) = s.trim_end().strip_suffix(tail) {
            let l = left.trim_end_matches([' ', '-', '–', '—', '/', '／', '|', '｜', ':', '：']);
            if l.chars().count() >= 2 {
                s = l.to_string();
            }
        }
    }
    let trimmed = s.trim_end();
    for (op, cl) in [("〜", "〜"), ("～", "～"), (" ~", "~")] {
        if let Some(before_cl) = trimmed.strip_suffix(cl) {
            if let Some(idx) = before_cl.rfind(op) {
                let left = before_cl[..idx].trim();
                if left.chars().count() >= 4 {
                    s = left.to_string();
                    break;
                }
            }
        }
    }
    let mut out = s.trim().trim_end_matches(['|', '｜', '/', '／', ':', '：', ' ']);
    for d in [" -", " –", " —"] {
        out = out.trim_end_matches(d).trim_end();
    }
    out.chars().take(40).collect()
}

pub fn looks_verbose_title(s: &str) -> bool {
    let t = s.trim();
    if t.starts_with("【公式")
        || t.contains("｜")
        || t.contains(" | ")
        || t.contains("X(旧Twitter)")
        || t.contains("キャラ・ストーリー")
        || t.contains("公式サイト")
        || t.contains("公式ページ")
    {
        return true;
    }
    let lc = t.to_ascii_lowercase();
    lc.contains(" - dmm")
        || lc.contains(" - fanza")
        || ((t.contains('〜') || t.contains('～')) && t.chars().count() > 18)
}

pub fn sanitize_external_url(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        ("https://", r)
    } else {
        ("http://", trimmed.strip_prefix("http://")?)
    };
    let (host_part, tail) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let host_lc = host_part.to_ascii_lowercase();
    if !is_valid_external_host(&host_lc) {
        return None;
    }
    let clean_url = if tail.is_empty() {
        format!("{scheme}{host_lc}/")
    } else {
        format!("{scheme}{host_lc}{tail}")
    };
    Some((host_lc, clean_url))
}

fn external_game_id(url: &str) -> String {
    let mut hash: u32 = 0x811c9dc5;
    for &b in url.as_bytes() {
        hash ^= b as u32;
        hash = hash.wrapping_mul(0x01000193);
    }
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let path_clean = rest.split_once('/').map(|(_, p)| p).unwrap_or("").split(['?', '#']).next().unwrap_or("");
    let mut slug: String = path_clean
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    while slug.contains("__") {
        slug = slug.replace("__", "_");
    }
    let slug: String = slug.trim_matches('_').chars().take(24).collect();
    if slug.is_empty() {
        format!("web_{hash:08x}")
    } else {
        format!("{slug}_{hash:08x}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedGameInput {
    pub host: String,
    pub id: String,
    pub custom_url: String,
}

pub fn parse_any_game_input(raw: &str, default_host: &str) -> Option<ParsedGameInput> {
    if let Some((host, id)) = parse_game_input(raw, default_host) {
        return Some(ParsedGameInput {
            host: host.to_string(),
            id,
            custom_url: String::new(),
        });
    }
    let trimmed = raw.trim();
    if trimmed.contains("://") {
        let (host_lc, clean_url) = sanitize_external_url(trimmed)?;
        if host_lc == HOST_DMM || host_lc == HOST_FANZA {
            return None;
        }
        let id = external_game_id(&clean_url);
        if valid_id(&id) {
            return Some(ParsedGameInput {
                host: host_lc,
                id,
                custom_url: clean_url,
            });
        }
    }
    None
}

pub fn is_supported_game_host(host: &str) -> bool {
    host.eq_ignore_ascii_case(HOST_DMM) || host.eq_ignore_ascii_case(HOST_FANZA)
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn parse_game_input(raw: &str, default_host: &str) -> Option<(&'static str, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((_, rest)) = trimmed.split_once("://") {
        let (host_part, path_part) = rest.split_once('/')?;
        let host_lc = host_part.to_ascii_lowercase();
        let host = if host_lc == HOST_DMM || host_lc.ends_with(".dmm.com") {
            HOST_DMM
        } else if host_lc == HOST_FANZA || host_lc.ends_with(".dmm.co.jp") {
            HOST_FANZA
        } else {
            return None;
        };
        let path_clean = path_part.split(['?', '#']).next().unwrap_or("");
        let segs: Vec<&str> = path_clean.split('/').filter(|s| !s.is_empty()).collect();
        let id = if let Some(pos) = segs
            .iter()
            .position(|&s| s.eq_ignore_ascii_case("game") || s.eq_ignore_ascii_case("detail"))
        {
            segs.get(pos + 1).copied().unwrap_or("")
        } else {
            segs.last().copied().unwrap_or("")
        };
        if valid_id(id) {
            return Some((host, id.to_string()));
        }
        return None;
    }
    if valid_id(trimmed) {
        Some((normalize_host(default_host), trimmed.to_string()))
    } else {
        None
    }
}

pub fn load_games(dir: &Path) -> Vec<GameEntry> {
    let p = dir.join("games.json");
    if let Some(Value::Array(arr)) = read_json(&p) {
        return arr.iter().filter_map(GameEntry::from_json).collect();
    }
    Vec::new()
}

/// ゲーム一覧を、今のファイルの中身に重ねる（shared_save::Merge）。
/// 本体と別ウィンドウのどちらが書いても、もう一方が足した・直した分を古い中身で消さない
fn merge_games(base: &Value, ours: &Value, disk: Value) -> Value {
    let list = |v: &Value| -> Vec<(String, Value)> {
        v.as_array().into_iter().flatten().filter_map(|x| Some((GameEntry::from_json(x)?.key(), x.clone()))).collect()
    };
    let find = |l: &[(String, Value)], k: &str| l.iter().find(|x| x.0 == k).map(|x| x.1.clone());
    let (base, ours, disk) = (list(base), list(ours), list(&disk));
    let row = |k: &str| -> Option<Value> {
        match (find(&base, k), find(&ours, k), find(&disk, k)) {
            (Some(b), Some(o), Some(d)) => Some(merge_game(&b, &o, d)),
            // この窓で足した
            (None, Some(o), _) => Some(o),
            // ほかの窓が足した
            (None, None, d) => d,
            // どちらかの窓が消した
            _ => None,
        }
    };
    // 並びは、この窓で並べ替えていなければファイルのとおり
    let same_order = ours.iter().map(|x| &x.0).filter(|k| base.iter().any(|b| b.0 == **k)).eq(base.iter().map(|x| &x.0).filter(|k| ours.iter().any(|o| o.0 == **k)));
    let (first, second) = if same_order { (&disk, &ours) } else { (&ours, &disk) };
    let mut keys: Vec<&String> = Vec::new();
    for (k, _) in first.iter().chain(second) {
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    Value::Array(keys.into_iter().filter_map(|k| row(k)).collect())
}

fn merge_game(base: &Value, ours: &Value, mut disk: Value) -> Value {
    let n = |v: &Value, f: &str| v[f].as_u64().unwrap_or(0);
    let day = |v: &Value| v["play_today_date"].as_str().unwrap_or("").to_string();
    let (Some(o), before) = (ours.as_object(), disk.clone()) else { return disk };
    if let Some(d) = disk.as_object_mut() {
        for (f, x) in o {
            if base.get(f) != Some(x) {
                d.insert(f.clone(), x.clone());
            }
        }
    }
    // プレイ時間は、この窓で増えた分だけを足す
    let grown = n(ours, "play_secs_total").saturating_sub(n(base, "play_secs_total"));
    disk["play_secs_total"] = json!(n(&before, "play_secs_total") + grown);
    let since = if day(base) == day(ours) { n(base, "play_secs_today") } else { 0 };
    let today = n(ours, "play_secs_today").saturating_sub(since);
    let (date, secs) = match day(&before).cmp(&day(ours)) {
        std::cmp::Ordering::Equal => (day(ours), n(&before, "play_secs_today") + today),
        std::cmp::Ordering::Greater => (day(&before), n(&before, "play_secs_today")),
        std::cmp::Ordering::Less => (day(ours), n(ours, "play_secs_today")),
    };
    disk["play_today_date"] = json!(date);
    disk["play_secs_today"] = json!(secs);
    disk
}

fn games_value(games: &[GameEntry]) -> Value {
    Value::Array(games.iter().map(GameEntry::to_json).collect())
}

/// 起動時に 1 回呼ぶ。以後の保存は、ほかの窓が書いた分を残す
pub fn track_shared(dir: &Path, settings: &Settings, games: &[GameEntry]) {
    crate::shared_save::track(dir.join("settings.json"), settings.to_value(), crate::shared_save::merge_object);
    crate::shared_save::track(dir.join("games.json"), games_value(games), merge_games);
}

/// ほかの窓がゲーム一覧を書き換えていたら取り込む（取り込んだら true）
pub fn pull_games(dir: &Path, games: &mut Vec<GameEntry>) -> bool {
    let norm = |v: Value| games_value(&v.as_array().into_iter().flatten().filter_map(GameEntry::from_json).collect::<Vec<_>>());
    let Some((base, disk)) = crate::shared_save::take_changes(&dir.join("games.json"), norm) else {
        return false;
    };
    let next: Vec<GameEntry> =
        merge_games(&base, &games_value(games), disk).as_array().into_iter().flatten().filter_map(GameEntry::from_json).collect();
    let changed = next != *games;
    *games = next;
    changed
}

pub fn save_games(dir: &Path, games: &[GameEntry]) {
    crate::shared_save::save(dir.join("games.json"), games_value(games));
}

/// 複数ゲーム一括起動用グループ / プリセット（groups.json）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameGroup {
    pub name: String,
    pub keys: Vec<String>,
    pub layout: String,
}

impl GameGroup {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "keys": self.keys,
            "layout": self.layout,
        })
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let name = v["name"].as_str()?.trim().to_string();
        if name.is_empty() {
            return None;
        }
        let keys: Vec<String> = v["keys"]
            .as_array()?
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect();
        if keys.is_empty() {
            return None;
        }
        let layout = norm_mv_layout(v["layout"].as_str().unwrap_or("auto"));
        Some(GameGroup { name, keys, layout })
    }
}

pub fn load_groups(dir: &Path) -> Vec<GameGroup> {
    let p = dir.join("groups.json");
    let Some(Value::Array(arr)) = read_json(&p) else {
        return Vec::new();
    };
    arr.iter().filter_map(GameGroup::from_json).collect()
}

pub fn save_groups(dir: &Path, groups: &[GameGroup]) {
    let arr = Value::Array(groups.iter().map(GameGroup::to_json).collect());
    if let Ok(text) = serde_json::to_string_pretty(&arr) {
        crate::bg_worker::write(dir.join("groups.json"), text.into_bytes());
    }
}

/// マルチアカウント / プロファイル名を安全なフォルダ名へ正規化する（`"default"` や不正文字は `None`）
pub fn sanitize_profile_name(raw: &str) -> Option<String> {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.is_empty() || clean == "default" || clean.len() > 32 {
        return None;
    }
    if clean.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        Some(clean)
    } else {
        None
    }
}

pub fn list_profiles(dir: &Path) -> Vec<String> {
    let pdir = dir.join("profiles");
    let Ok(rd) = fs::read_dir(&pdir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = rd
        .flatten()
        .filter(|e| e.metadata().map(|m| m.is_dir()).unwrap_or(false))
        .filter_map(|e| sanitize_profile_name(&e.file_name().to_string_lossy()))
        .collect();
    out.ssort();
    out.dedup();
    out
}

pub fn norm_mv_layout(raw: &str) -> String {
    match raw {
        "cols2" => "cols2".to_string(),
        "cols3" => "cols3".to_string(),
        "spotlight" => "spotlight".to_string(),
        _ => "auto".to_string(),
    }
}

pub fn norm_sort_mode(raw: &str) -> String {
    match raw {
        "recent" => "recent".to_string(),
        "name" => "name".to_string(),
        "playtime" => "playtime".to_string(),
        _ => "manual".to_string(),
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub settings_ver: u32,
    pub split_services: bool,
    pub split_renderer: bool,
    pub no_cdp_watch: bool,
    pub runtime_log: bool,
    pub hide_outer_dom: bool,
    pub no_clip_path: bool,
    pub strip_outer_iframes: bool,
    pub auto_reload_secs: u64,
    // メモリリーク対策
    pub mem_gc_mins: u64,
    pub mem_limit_mb: u64,
    pub mem_auto_reload: bool,
    pub bg_low_memory: bool,
    pub keep_bg_active: bool,
    pub gpu_vram_offload: bool,
    // 共通の画質・表示・音声設定
    pub gpu_upscale: String,
    pub gpu_sharpness: u8,
    pub gpu_compare: bool,
    pub gpu_fps_limit: u32,
    pub gpu_bg_throttle: bool,
    pub color_brightness: i8,
    pub color_contrast: i8,
    pub color_saturation: i8,
    pub color_warmth: u8,
    pub css_filter: String,
    pub integer_scale: bool,
    pub stretch_fill: bool,
    /// ゲーム起動・切替時にそのゲームの最適ウィンドウ解像度へ自動調整する（おすすめ設定に含まれる）
    pub auto_optimal_res: bool,
    /// 最適解像度の基準モニタ（"fhd" が既定。"wqhd" / "4k" はおまけオプション）
    pub res_target: String,
    pub muted: bool,
    /// v1.0.2：全体音量をアプリの中（ゲームごとの音量に掛ける）だけで調整する。
    /// false のときは自分のプロセスの音声セッションへ WASAPI で掛ける（Windows がその値を
    /// msedgewebview2.exe 単位で覚え、他アプリの WebView2 に残ることがあるので既定は true）
    pub master_volume_internal: bool,
    pub volume: u8,
    pub auto_mute_bg: bool,
    pub mute_inactive_games: bool,
    /// v1.6.0（①）選んでいないゲームを消さずにこの % まで下げる（0 = 今までどおり消音）
    pub duck_inactive_pct: u32,
    /// v1.6.0（⑩）縦横比を固定したときの余白の色（"#rrggbb"。空 = 黒）
    pub bar_color: String,
    /// v1.6.0（②）GPU が重いときだけ外部シェーダーを FP16 にする
    pub adaptive_fp16: bool,
    /// v1.6.0（③）全体管理ビューでタイルの静止・大きな変化を枠で知らせる
    pub tile_watch: bool,
    /// v1.6.0（④）分離ウィンドウを画面の端・ほかの分離ウィンドウに吸着させる
    pub snap_detached: bool,
    /// v1.6.0（⑨）Alt 長押しのルーペ
    pub loupe: bool,
    /// ボタンの反応を速くする（確認の通信を PC で返す）
    pub fast_cors: bool,
    pub hotkeys: crate::features::hotkeys::HotkeyMap,
    /// コントローラー・キーの割り当て（ゲームごと）
    pub padmap: crate::features::padmap::PadMap,
    pub storage_rot: crate::features::storage_rot::StorageRotConfig,
    pub notify: crate::features::notify_cfg::NotifyConfig,
    pub auto_restore_last_session: bool,
    /// v1.6.0（⑥）夜のプロファイル（時間帯・入る前の値（暖色, 音量, 裏の FPS））
    pub night_on: bool,
    pub night_start: u8,
    pub night_end: u8,
    pub night_saved: Option<(u8, u8, u32)>,
    pub always_on_top: bool,
    pub show_keybar: bool,
    // ウィンドウ位置・サイズ記憶
    pub win_x: Option<i32>,
    pub win_y: Option<i32>,
    pub win_w: Option<u32>,
    pub win_h: Option<u32>,
    pub win_maximized: bool,
    // ツール・Discord・トレイ・全体管理ビュー・操作
    pub minimize_to_tray: bool,
    /// 表示の言語（"auto" は Windows に合わせる / "ja" / "en"）
    pub lang: String,
    /// v1.4.0（F-07）いつもタスクトレイにアイコンを出す（左クリックで音量ミキサー）
    pub tray_always: bool,
    pub shot_to_clipboard: bool,
    /// v1.3.1（C-01）スクショを shots\<ゲーム ID>\<年-月>\ に分けて保存
    pub shot_by_game: bool,
    pub shot_upscaled: bool,
    pub clear_cache_next_boot: bool,
    /// v1.1.0：次の起動で IndexedDB / WebStorage / Cache を消す（ログインの Cookie は残す）
    pub clear_storage_next_boot: bool,
    /// 保存データを消すプロファイル（空 = 標準）。別のプロファイルの起動で消さないように
    pub clear_storage_profile: String,
    /// v1.1.0 ブラウザ高速化（再起動で反映）
    pub bs_disable_occlusion: bool,
    pub bs_quic: bool,
    pub bs_zero_copy: bool,
    pub bs_media_cache_mb: u32,
    /// v1.1.0 超解像の前処理でバンディング（縞）を除く
    pub deband: bool,
    /// v1.1.0 外部シェーダー（shaders フォルダの .hlsl のファイル名。空なら内蔵）
    pub external_shader: String,
    /// v1.1.1 外部シェーダーの前処理（元の大きさのまま）・縮小（画面の大きさへ）の枠
    pub external_shader_pre: String,
    /// v1.4.0（F-04）前面の分離ウィンドウにも超解像をかける（1 つの窓だけ・既定 OFF）
    pub gpu_follow_detached: bool,
    /// v1.4.0（F-03）外部シェーダーを半精度（FP16）で動かす
    pub ext_fp16: bool,
    /// v1.5.0（B-03）キーバーに FPS・GPU 時間のミニグラフ
    pub perf_graph: bool,
    /// 読み込み中の進捗ゲージ＋数値 HUD（例：40 / 100）を出してフリーズと見分けやすくする
    pub show_loading_gauge: bool,
    /// 読み込み進捗 HUD の表示位置（クライアント左上からの論理 px）
    pub loading_hud_pos: Option<[i32; 2]>,
    /// v1.5.0（B-05）HDR 向けの補正（明るさ %・ガンマ %。100 = 補正なし）
    pub hdr_gain: u32,
    pub hdr_gamma: u32,
    /// v1.4.0（B-02）名前付きの画質プリセット
    pub quality_presets: Vec<(String, Value)>,
    pub external_shader_down: String,
    pub launch_new_window: bool,
    pub discord_rpc: bool,
    pub discord_app_id: String,
    pub last_game_key: String,
    pub mv_layout: String,
    pub mv_inactive_fps: u32,
    pub mv_tile_order: Vec<String>,
    pub gpu_mv_spotlight: bool,
    pub win_opacity: u8,
    pub sort_mode: String,
    pub disabled_fkeys: u16,
    pub check_updates: bool,
    pub recording: crate::recorder::RecordingConfig,
    pub memory_opt: crate::memory_opt::MemoryOptConfig,
    pub window_detach: crate::window_detach::DetachConfig,
    pub v08: crate::features::V08Config,
    pub freeze_guard: crate::freeze_guard::FreezeGuardConfig,
    pub runtime_opt: crate::runtime_opt::RuntimeOptConfig,
    /// v1.3.0 専ブラ機能（DoH・通知のおやすみ・縦横比・同期フォルダ・サイドパネル）
    pub kit: crate::sidekit::KitConfig,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            settings_ver: SETTINGS_VER,
            split_services: true,
            split_renderer: true,
            no_cdp_watch: false,
            runtime_log: false,
            hide_outer_dom: true,
            no_clip_path: true,
            strip_outer_iframes: true,
            auto_reload_secs: 0,
            mem_gc_mins: 10,
            mem_limit_mb: 4000,
            mem_auto_reload: false,
            bg_low_memory: false,
            keep_bg_active: true,
            gpu_vram_offload: true,
            gpu_upscale: "off".to_string(),
            gpu_sharpness: 60,
            gpu_compare: false,
            gpu_fps_limit: 0,
            gpu_bg_throttle: false,
            color_brightness: 0,
            color_contrast: 0,
            color_saturation: 0,
            color_warmth: 0,
            css_filter: "off".to_string(),
            integer_scale: false,
            stretch_fill: false,
            auto_optimal_res: true,
            res_target: "fhd".to_string(),
            muted: false,
            volume: 100,
            master_volume_internal: true,
            auto_mute_bg: false,
            mute_inactive_games: false,
            duck_inactive_pct: 0,
            bar_color: String::new(),
            adaptive_fp16: false,
            tile_watch: false,
            snap_detached: true,
            loupe: true,
            fast_cors: true,
            hotkeys: crate::features::hotkeys::HotkeyMap::default(),
            padmap: crate::features::padmap::PadMap::default(),
            storage_rot: crate::features::storage_rot::StorageRotConfig::default(),
            notify: crate::features::notify_cfg::NotifyConfig::default(),
            auto_restore_last_session: false,
            night_on: false,
            night_start: 23,
            night_end: 6,
            night_saved: None,
            always_on_top: false,
            show_keybar: true,
            win_x: None,
            win_y: None,
            win_w: None,
            win_h: None,
            win_maximized: false,
            minimize_to_tray: false,
            lang: "auto".into(),
            tray_always: false,
            shot_to_clipboard: true,
            shot_by_game: true,
            shot_upscaled: true,
            clear_cache_next_boot: false,
            clear_storage_next_boot: false,
            clear_storage_profile: String::new(),
            bs_disable_occlusion: true,
            bs_quic: true,
            bs_zero_copy: false,
            bs_media_cache_mb: 1024,
            deband: true,
            external_shader: String::new(),
            external_shader_pre: String::new(),
            gpu_follow_detached: false,
            ext_fp16: false,
            perf_graph: false,
            show_loading_gauge: true,
            loading_hud_pos: None,
            hdr_gain: 100,
            hdr_gamma: 100,
            quality_presets: Vec::new(),
            external_shader_down: String::new(),
            launch_new_window: false,
            discord_rpc: false,
            discord_app_id: String::new(),
            last_game_key: String::new(),
            mv_layout: "auto".to_string(),
            mv_inactive_fps: 30,
            mv_tile_order: Vec::new(),
            gpu_mv_spotlight: true,
            win_opacity: 100,
            sort_mode: "manual".to_string(),
            disabled_fkeys: 0,
            check_updates: true,
            recording: crate::recorder::RecordingConfig::default(),
            memory_opt: crate::memory_opt::MemoryOptConfig::default(),
            window_detach: crate::window_detach::DetachConfig::default(),
            v08: crate::features::V08Config::default(),
            freeze_guard: crate::freeze_guard::FreezeGuardConfig::default(),
            runtime_opt: crate::runtime_opt::RuntimeOptConfig::default(),
            kit: crate::sidekit::KitConfig::default(),
        }
    }
}

impl Settings {
    pub fn load(dir: &Path) -> Self {
        let mut s = Settings::default();
        let Some(v) = read_json(&dir.join("settings.json")) else {
            return s;
        };
        let loaded_ver = v["settings_ver"].as_u64().unwrap_or(0) as u32;
        s.settings_ver = loaded_ver;
        if let Some(b) = v["split_services"].as_bool() { s.split_services = b; }
        if let Some(b) = v["split_renderer"].as_bool() { s.split_renderer = b; }
        if let Some(b) = v["no_cdp_watch"].as_bool() { s.no_cdp_watch = b; }
        if let Some(b) = v["runtime_log"].as_bool() { s.runtime_log = b; }
        if let Some(b) = v["hide_outer_dom"].as_bool() { s.hide_outer_dom = b; }
        if let Some(b) = v["no_clip_path"].as_bool() { s.no_clip_path = b; }
        if let Some(b) = v["strip_outer_iframes"].as_bool() { s.strip_outer_iframes = b; }
        if let Some(n) = v["auto_reload_secs"].as_u64() {
            if matches!(n, 0 | 30 | 60 | 120) {
                s.auto_reload_secs = n;
            }
        }
        if let Some(n) = v["mem_gc_mins"].as_u64() {
            if matches!(n, 0 | 5 | 10 | 15 | 30) {
                s.mem_gc_mins = n;
            }
        }
        if let Some(n) = v["mem_limit_mb"].as_u64() {
            s.mem_limit_mb = match n {
                0 => 0,
                1500 | 2000 => 2000,
                2500 | 3000 => 3000,
                4000 => 4000,
                5000 | 6000 => 6000,
                8000 => 8000,
                10000 => 10000,
                12000 => 12000,
                16000 => 16000,
                _ => s.mem_limit_mb,
            };
        }
        if let Some(b) = v["mem_auto_reload"].as_bool() { s.mem_auto_reload = b; }
        if let Some(b) = v["bg_low_memory"].as_bool() { s.bg_low_memory = b; }
        if let Some(b) = v["keep_bg_active"].as_bool() { s.keep_bg_active = b; }
        if let Some(b) = v["gpu_vram_offload"].as_bool() { s.gpu_vram_offload = b; }
        if let Some(m) = v["gpu_upscale"].as_str() {
            if matches!(m, "off" | "fsr1" | "anime4k" | "cas" | "anime4k_cnn") {
                s.gpu_upscale = m.to_string();
            }
        }
        if let Some(n) = v["gpu_sharpness"].as_u64() { s.gpu_sharpness = n.min(100) as u8; }
        if let Some(b) = v["gpu_compare"].as_bool() { s.gpu_compare = b; }
        if let Some(n) = v["gpu_fps_limit"].as_u64() {
            if matches!(n, 0 | 15 | 30 | 60) {
                s.gpu_fps_limit = n as u32;
            }
        }
        if let Some(b) = v["gpu_bg_throttle"].as_bool() { s.gpu_bg_throttle = b; }
        if let Some(n) = v["color_brightness"].as_i64() { s.color_brightness = n.clamp(-30, 30) as i8; }
        if let Some(n) = v["color_contrast"].as_i64() { s.color_contrast = n.clamp(-30, 30) as i8; }
        if let Some(n) = v["color_saturation"].as_i64() { s.color_saturation = n.clamp(-50, 50) as i8; }
        if let Some(n) = v["color_warmth"].as_u64() { s.color_warmth = n.min(100) as u8; }
        if let Some(m) = v["css_filter"].as_str() {
            if matches!(m, "off" | "pixelated") {
                s.css_filter = m.to_string();
            }
        }
        if let Some(b) = v["integer_scale"].as_bool() { s.integer_scale = b; }
        if let Some(b) = v["stretch_fill"].as_bool() { s.stretch_fill = b; }
        if let Some(b) = v["auto_optimal_res"].as_bool() { s.auto_optimal_res = b; }
        if let Some(t) = v["res_target"].as_str() { s.res_target = norm_res_target(t); }
        if let Some(b) = v["muted"].as_bool() { s.muted = b; }
        if let Some(n) = v["volume"].as_u64() { s.volume = n.min(100) as u8; }
        s.master_volume_internal = v["audio"]["master_volume_mode"].as_str() != Some("wasapi_own_pids");
        if let Some(b) = v["auto_mute_bg"].as_bool() { s.auto_mute_bg = b; }
        if let Some(b) = v["mute_inactive_games"].as_bool() { s.mute_inactive_games = b; }
        if let Some(n) = v["duck_inactive_pct"].as_u64() { s.duck_inactive_pct = (n as u32).min(80); }
        if let Some(c) = v["bar_color"].as_str() { s.bar_color = sanitize_color(c); }
        if let Some(b) = v["adaptive_fp16"].as_bool() { s.adaptive_fp16 = b; }
        if let Some(b) = v["tile_watch"].as_bool() { s.tile_watch = b; }
        if let Some(b) = v["snap_detached"].as_bool() { s.snap_detached = b; }
        if let Some(b) = v["loupe"].as_bool() { s.loupe = b; }
        if let Some(b) = v["fast_cors"].as_bool() { s.fast_cors = b; }
        s.hotkeys = crate::features::hotkeys::HotkeyMap::from_json(&v["hotkeys"]);
        s.padmap = crate::features::padmap::PadMap::from_json(&v["padmap"]);
        s.storage_rot = crate::features::storage_rot::StorageRotConfig::from_json(&v["storage_rot"]);
        s.notify = crate::features::notify_cfg::NotifyConfig::from_json(&v["notify"]);
        if let Some(b) = v["auto_restore_last_session"].as_bool() { s.auto_restore_last_session = b; }
        let np = &v["night_profile"];
        if let Some(b) = np["on"].as_bool() { s.night_on = b; }
        if let Some(n) = np["start"].as_u64() { s.night_start = n.min(23) as u8; }
        if let Some(n) = np["end"].as_u64() { s.night_end = n.min(23) as u8; }
        if let Some(a) = np["saved"].as_array() {
            if a.len() == 3 {
                s.night_saved = Some((a[0].as_u64().unwrap_or(0).min(100) as u8, a[1].as_u64().unwrap_or(100).min(100) as u8, a[2].as_u64().unwrap_or(30) as u32));
            }
        }
        if let Some(b) = v["always_on_top"].as_bool() { s.always_on_top = b; }
        if let Some(b) = v["show_keybar"].as_bool() { s.show_keybar = b; }
        if let Some(n) = v["win_x"].as_i64() { s.win_x = Some(n as i32); }
        if let Some(n) = v["win_y"].as_i64() { s.win_y = Some(n as i32); }
        if let Some(n) = v["win_w"].as_u64() { s.win_w = Some(n as u32); }
        if let Some(n) = v["win_h"].as_u64() { s.win_h = Some(n as u32); }
        if let Some(b) = v["win_maximized"].as_bool() { s.win_maximized = b; }
        if let Some(b) = v["minimize_to_tray"].as_bool() { s.minimize_to_tray = b; }
        if let Some(x) = v["lang"].as_str() { s.lang = x.to_string(); }
        if let Some(b) = v["tray_always"].as_bool() { s.tray_always = b; }
        if let Some(b) = v["shot_to_clipboard"].as_bool() { s.shot_to_clipboard = b; }
        if let Some(b) = v["shot_by_game"].as_bool() { s.shot_by_game = b; }
        if let Some(b) = v["shot_upscaled"].as_bool() { s.shot_upscaled = b; }
        if let Some(b) = v["clear_cache_next_boot"].as_bool() { s.clear_cache_next_boot = b; }
        if let Some(b) = v["clear_storage_next_boot"].as_bool() { s.clear_storage_next_boot = b; }
        if let Some(p) = v["clear_storage_profile"].as_str() { s.clear_storage_profile = p.to_string(); }
        let bs = &v["browser_speed"];
        if let Some(b) = bs["disable_win_occlusion"].as_bool() { s.bs_disable_occlusion = b; }
        if let Some(b) = bs["enable_quic"].as_bool() { s.bs_quic = b; }
        if let Some(b) = bs["enable_zero_copy"].as_bool() { s.bs_zero_copy = b; }
        if let Some(n) = bs["media_cache_mb"].as_u64() { s.bs_media_cache_mb = (n as u32).clamp(0, 4096); }
        if let Some(b) = v["quality"]["deband_enabled"].as_bool() { s.deband = b; }
        if let Some(n) = v["quality"]["external_shader_name"].as_str() { s.external_shader = n.to_string(); }
        if let Some(n) = v["quality"]["external_shader_pre_name"].as_str() { s.external_shader_pre = n.to_string(); }
        if let Some(b) = v["quality"]["gpu_follow_detached"].as_bool() { s.gpu_follow_detached = b; }
        if let Some(b) = v["quality"]["ext_fp16"].as_bool() { s.ext_fp16 = b; }
        if let Some(b) = v["quality"]["perf_graph"].as_bool() { s.perf_graph = b; }
        if let Some(b) = v["show_loading_gauge"].as_bool() { s.show_loading_gauge = b; }
        if let Some(a) = v["loading_hud_pos"].as_array().filter(|a| a.len() == 2) {
            if let (Some(x), Some(y)) = (a[0].as_i64(), a[1].as_i64()) {
                s.loading_hud_pos = Some([x.clamp(-4000, 4000) as i32, y.clamp(-4000, 4000) as i32]);
            }
        }
        if let Some(n) = v["quality"]["hdr_gain"].as_u64() { s.hdr_gain = (n as u32).clamp(50, 150); }
        if let Some(n) = v["quality"]["hdr_gamma"].as_u64() { s.hdr_gamma = (n as u32).clamp(70, 130); }
        s.quality_presets = crate::features::qpreset::from_json(&v["quality"]["presets"]);
        if let Some(n) = v["quality"]["external_shader_down_name"].as_str() { s.external_shader_down = n.to_string(); }
        if let Some(b) = v["launch_new_window"].as_bool() { s.launch_new_window = b; }
        if let Some(b) = v["discord_rpc"].as_bool() { s.discord_rpc = b; }
        if let Some(id) = v["discord_app_id"].as_str() { s.discord_app_id = id.trim().to_string(); }
        if let Some(k) = v["last_game_key"].as_str() { s.last_game_key = k.to_string(); }
        if let Some(l) = v["mv_layout"].as_str() { s.mv_layout = norm_mv_layout(l); }
        if let Some(n) = v["mv_inactive_fps"].as_u64() {
            if matches!(n, 0 | 15 | 30) {
                s.mv_inactive_fps = n as u32;
            }
        }
        if let Some(arr) = v["mv_tile_order"].as_array() {
            s.mv_tile_order = arr
                .iter()
                .filter_map(|x| x.as_str().map(|t| t.trim().to_string()))
                .filter(|t| !t.is_empty())
                .collect();
        }
        if let Some(b) = v["gpu_mv_spotlight"].as_bool() { s.gpu_mv_spotlight = b; }
        if let Some(n) = v["win_opacity"].as_u64() { s.win_opacity = n.clamp(30, 100) as u8; }
        if let Some(sm) = v["sort_mode"].as_str() { s.sort_mode = norm_sort_mode(sm); }
        if let Some(n) = v["disabled_fkeys"].as_u64() { s.disabled_fkeys = (n as u16) & 0x0FFF; }
        if let Some(b) = v["check_updates"].as_bool() { s.check_updates = b; }
        if v["recording"].is_object() {
            s.recording = crate::recorder::RecordingConfig::from_json(&v["recording"]);
        }
        s.memory_opt = crate::memory_opt::MemoryOptConfig::from_json(&v["memory_opt"]);
        s.window_detach = crate::window_detach::DetachConfig::from_json(&v["window_detach"]);
        s.v08 = crate::features::V08Config::from_json(&v["v08_features"]);
        s.freeze_guard = crate::freeze_guard::FreezeGuardConfig::from_json(&v["freeze_guard"]);
        s.runtime_opt = crate::runtime_opt::RuntimeOptConfig::from_json(&v["runtime_opt"]);
        s.kit = crate::sidekit::KitConfig::from_json(&v["v13"]);
        // v0.3.9 以前からの自動移行：引き伸ばし既定を縦横比維持（黒枠あり・通常ブラウザ比率）へ戻す
        if s.settings_ver < 1 {
            s.stretch_fill = false;
            s.auto_optimal_res = true;
        }
        // v0.4.0 からの自動移行：裏ゲームの低メモリ休止と非アクティブ時 15fps 抑制を既定 OFF へ戻す
        if s.settings_ver < 2 {
            s.bg_low_memory = false;
            s.gpu_bg_throttle = false;
        }
        // v0.4.1 からの自動移行：Multi-View 非アクティブタイルを既定 30fps 上限にする（項目未指定時）
        if s.settings_ver < 3 && v.get("mv_inactive_fps").is_none() {
            s.mv_inactive_fps = 30;
        }
        if s.settings_ver < SETTINGS_VER {
            s.settings_ver = SETTINGS_VER;
            s.save(dir);
        }
        s
    }

    pub fn to_value(&self) -> Value {
        let mut m = Map::with_capacity(64);
        m.insert("settings_ver".into(), json!(self.settings_ver));
        m.insert("split_services".into(), json!(self.split_services));
        m.insert("split_renderer".into(), json!(self.split_renderer));
        m.insert("no_cdp_watch".into(), json!(self.no_cdp_watch));
        m.insert("runtime_log".into(), json!(self.runtime_log));
        m.insert("hide_outer_dom".into(), json!(self.hide_outer_dom));
        m.insert("no_clip_path".into(), json!(self.no_clip_path));
        m.insert("strip_outer_iframes".into(), json!(self.strip_outer_iframes));
        m.insert("auto_reload_secs".into(), json!(self.auto_reload_secs));
        m.insert("mem_gc_mins".into(), json!(self.mem_gc_mins));
        m.insert("mem_limit_mb".into(), json!(self.mem_limit_mb));
        m.insert("mem_auto_reload".into(), json!(self.mem_auto_reload));
        m.insert("bg_low_memory".into(), json!(self.bg_low_memory));
        m.insert("keep_bg_active".into(), json!(self.keep_bg_active));
        m.insert("gpu_vram_offload".into(), json!(self.gpu_vram_offload));
        m.insert("gpu_upscale".into(), json!(self.gpu_upscale));
        m.insert("gpu_sharpness".into(), json!(self.gpu_sharpness));
        m.insert("gpu_compare".into(), json!(self.gpu_compare));
        m.insert("gpu_fps_limit".into(), json!(self.gpu_fps_limit));
        m.insert("gpu_bg_throttle".into(), json!(self.gpu_bg_throttle));
        m.insert("color_brightness".into(), json!(self.color_brightness));
        m.insert("color_contrast".into(), json!(self.color_contrast));
        m.insert("color_saturation".into(), json!(self.color_saturation));
        m.insert("color_warmth".into(), json!(self.color_warmth));
        m.insert("css_filter".into(), json!(self.css_filter));
        m.insert("integer_scale".into(), json!(self.integer_scale));
        m.insert("stretch_fill".into(), json!(self.stretch_fill));
        m.insert("auto_optimal_res".into(), json!(self.auto_optimal_res));
        m.insert("res_target".into(), json!(self.res_target));
        m.insert("muted".into(), json!(self.muted));
        m.insert("volume".into(), json!(self.volume));
        m.insert(
            "audio".into(),
            json!({
                "master_volume_mode": if self.master_volume_internal { "app_internal_only" } else { "wasapi_own_pids" },
                "strict_own_pid_wasapi": true,
            }),
        );
        m.insert("auto_mute_bg".into(), json!(self.auto_mute_bg));
        m.insert("mute_inactive_games".into(), json!(self.mute_inactive_games));
        m.insert("duck_inactive_pct".into(), json!(self.duck_inactive_pct));
        m.insert("bar_color".into(), json!(self.bar_color));
        m.insert("adaptive_fp16".into(), json!(self.adaptive_fp16));
        m.insert("tile_watch".into(), json!(self.tile_watch));
        m.insert("snap_detached".into(), json!(self.snap_detached));
        m.insert("loupe".into(), json!(self.loupe));
        m.insert("fast_cors".into(), json!(self.fast_cors));
        m.insert("hotkeys".into(), self.hotkeys.to_value());
        m.insert("padmap".into(), self.padmap.to_value());
        m.insert("storage_rot".into(), self.storage_rot.to_value());
        m.insert("notify".into(), self.notify.to_value());
        m.insert("auto_restore_last_session".into(), json!(self.auto_restore_last_session));
        m.insert(
            "night_profile".into(),
            json!({
                "on": self.night_on,
                "start": self.night_start,
                "end": self.night_end,
                "saved": self.night_saved.map(|(w, v, f)| json!([w, v, f])).unwrap_or(Value::Null),
            }),
        );
        m.insert("always_on_top".into(), json!(self.always_on_top));
        m.insert("show_keybar".into(), json!(self.show_keybar));
        m.insert("win_x".into(), json!(self.win_x));
        m.insert("win_y".into(), json!(self.win_y));
        m.insert("win_w".into(), json!(self.win_w));
        m.insert("win_h".into(), json!(self.win_h));
        m.insert("win_maximized".into(), json!(self.win_maximized));
        m.insert("minimize_to_tray".into(), json!(self.minimize_to_tray));
        m.insert("lang".into(), json!(self.lang));
        m.insert("tray_always".into(), json!(self.tray_always));
        m.insert("shot_to_clipboard".into(), json!(self.shot_to_clipboard));
        m.insert("shot_by_game".into(), json!(self.shot_by_game));
        m.insert("shot_upscaled".into(), json!(self.shot_upscaled));
        m.insert("clear_cache_next_boot".into(), json!(self.clear_cache_next_boot));
        m.insert("clear_storage_next_boot".into(), json!(self.clear_storage_next_boot));
        m.insert("clear_storage_profile".into(), json!(self.clear_storage_profile));
        m.insert(
            "browser_speed".into(),
            json!({
                "disable_win_occlusion": self.bs_disable_occlusion,
                "enable_quic": self.bs_quic,
                "enable_zero_copy": self.bs_zero_copy,
                "media_cache_mb": self.bs_media_cache_mb,
            }),
        );
        m.insert(
            "quality".into(),
            json!({
                "deband_enabled": self.deband,
                "external_shader_name": self.external_shader,
                "external_shader_pre_name": self.external_shader_pre,
                "external_shader_down_name": self.external_shader_down,
                "presets": crate::features::qpreset::to_json(&self.quality_presets),
                "gpu_follow_detached": self.gpu_follow_detached,
                "ext_fp16": self.ext_fp16,
                "perf_graph": self.perf_graph,
                "hdr_gain": self.hdr_gain,
                "hdr_gamma": self.hdr_gamma,
            }),
        );
        m.insert("show_loading_gauge".into(), json!(self.show_loading_gauge));
        if let Some([x, y]) = self.loading_hud_pos {
            m.insert("loading_hud_pos".into(), json!([x, y]));
        }
        m.insert("launch_new_window".into(), json!(self.launch_new_window));
        m.insert("discord_rpc".into(), json!(self.discord_rpc));
        m.insert("discord_app_id".into(), json!(self.discord_app_id));
        m.insert("last_game_key".into(), json!(self.last_game_key));
        m.insert("mv_layout".into(), json!(self.mv_layout));
        m.insert("mv_inactive_fps".into(), json!(self.mv_inactive_fps));
        m.insert("mv_tile_order".into(), json!(self.mv_tile_order));
        m.insert("gpu_mv_spotlight".into(), json!(self.gpu_mv_spotlight));
        m.insert("win_opacity".into(), json!(self.win_opacity));
        m.insert("sort_mode".into(), json!(self.sort_mode));
        m.insert("disabled_fkeys".into(), json!(self.disabled_fkeys));
        m.insert("check_updates".into(), json!(self.check_updates));
        m.insert("recording".into(), self.recording.to_value());
        m.insert("memory_opt".into(), self.memory_opt.to_value());
        m.insert("window_detach".into(), self.window_detach.to_value());
        m.insert("v08_features".into(), self.v08.to_value());
        m.insert("freeze_guard".into(), self.freeze_guard.to_value());
        m.insert("runtime_opt".into(), self.runtime_opt.to_value());
        m.insert("v13".into(), self.kit.to_value());
        Value::Object(m)
    }

    pub fn save(&self, dir: &Path) {
        crate::shared_save::save(dir.join("settings.json"), self.to_value());
    }

    /// ゲーム画面を描画倍率 1.0 で描くか（ゲーム別上書き＞全体設定）
    pub fn effective_force_dpi_1x(&self, game: Option<&GameEntry>) -> bool {
        game.and_then(|g| g.memory_opt.force_dpi_1x).unwrap_or(self.memory_opt.force_dpi_1x)
    }

    pub fn effective_allow_bg_suspend(&self, game: Option<&GameEntry>) -> bool {
        game.map(|g| g.memory_opt.allow_background_suspend).unwrap_or(false)
    }

    pub fn effective_fast_cors(&self, game: Option<&GameEntry>) -> bool {
        game.and_then(|g| g.fast_cors).unwrap_or(self.fast_cors)
    }

    pub fn any_fast_cors(&self, games: &[GameEntry]) -> bool {
        self.fast_cors || games.iter().any(|g| g.fast_cors == Some(true))
    }

    pub fn effective_keep_bg_active(&self, game: Option<&GameEntry>) -> bool {
        game.and_then(|g| g.keep_bg_active).unwrap_or(self.keep_bg_active)
    }

    pub fn effective_session_fps(&self, game: Option<&GameEntry>, is_mv: bool, is_focused_tile: bool) -> u32 {
        self.effective_session_fps_with_recording(game, is_mv, is_focused_tile, 0)
    }

    pub fn effective_session_fps_with_recording(
        &self,
        game: Option<&GameEntry>,
        is_mv: bool,
        is_focused_tile: bool,
        recording_min_fps: u32,
    ) -> u32 {
        let mut base = game.and_then(|g| g.fps_limit).unwrap_or(self.gpu_fps_limit);
        if recording_min_fps > 0 && self.recording.override_game_fps_limit && base > 0 && base < recording_min_fps {
            base = recording_min_fps;
        }
        if is_mv && !is_focused_tile && self.mv_inactive_fps > 0 && recording_min_fps == 0 {
            if base == 0 {
                self.mv_inactive_fps
            } else {
                base.min(self.mv_inactive_fps)
            }
        } else {
            base
        }
    }

    pub fn effective_gpu_upscale<'a>(&'a self, game: Option<&'a GameEntry>) -> &'a str {
        game.and_then(|g| g.gpu_upscale.as_deref()).unwrap_or(&self.gpu_upscale)
    }

    pub fn effective_gpu_sharpness(&self, game: Option<&GameEntry>) -> u8 {
        game.and_then(|g| g.gpu_sharpness).unwrap_or(self.gpu_sharpness)
    }

    pub fn effective_css_filter<'a>(&'a self, game: Option<&'a GameEntry>) -> &'a str {
        game.and_then(|g| g.css_filter.as_deref()).unwrap_or(&self.css_filter)
    }

    pub fn effective_integer_scale(&self, game: Option<&GameEntry>) -> bool {
        game.and_then(|g| g.integer_scale).unwrap_or(self.integer_scale)
    }

    pub fn effective_quality_modified(&self, game: Option<&GameEntry>) -> bool {
        self.effective_gpu_upscale(game) != "off"
            || self.effective_css_filter(game) != "off"
            || self.effective_integer_scale(game)
    }

    pub fn apply_preset(&mut self, name: &str) {
        self.memory_opt.apply_preset(name);
        match name {
            "recommended" => {
                self.split_services = true;
                self.split_renderer = true;
                self.no_cdp_watch = false;
                self.runtime_log = false;
                self.hide_outer_dom = true;
                self.no_clip_path = true;
                self.strip_outer_iframes = true;
                self.stretch_fill = false;
                self.auto_optimal_res = true;
                self.res_target = "fhd".to_string();
            }
            "ultra_light" => {
                self.split_services = true;
                self.split_renderer = true;
                self.no_cdp_watch = true;
                self.runtime_log = false;
                self.hide_outer_dom = true;
                self.no_clip_path = true;
                self.strip_outer_iframes = true;
                self.stretch_fill = false;
            }
            "low_mem" => {
                self.split_services = false;
                self.split_renderer = false;
                self.no_cdp_watch = false;
                self.runtime_log = false;
                self.hide_outer_dom = true;
                self.no_clip_path = true;
                self.strip_outer_iframes = true;
                self.stretch_fill = false;
            }
            _ => {}
        }
    }

    pub fn preset_name(&self) -> &'static str {
        if self.split_services
            && self.split_renderer
            && !self.no_cdp_watch
            && !self.runtime_log
            && self.hide_outer_dom
            && self.no_clip_path
            && self.strip_outer_iframes
        {
            "recommended"
        } else if self.split_services
            && self.split_renderer
            && self.no_cdp_watch
            && !self.runtime_log
            && self.hide_outer_dom
            && self.no_clip_path
            && self.strip_outer_iframes
        {
            "ultra_light"
        } else if !self.split_services
            && !self.split_renderer
            && !self.no_cdp_watch
            && !self.runtime_log
            && self.hide_outer_dom
            && self.no_clip_path
            && self.strip_outer_iframes
        {
            "low_mem"
        } else {
            "custom"
        }
    }

    pub fn preset_label(&self) -> &'static str {
        match self.preset_name() {
            "recommended" => "おすすめ",
            "ultra_light" => "超軽量",
            "low_mem" => "省メモリ",
            _ => "カスタム",
        }
    }
}

/// 設定・マイゲーム・タイマー・起動グループを1つの JSON にエクスポートする（認証 Cookie は安全のため除外）
pub fn export_backup_json(
    games: &[GameEntry],
    settings: &Settings,
    timers: &crate::timer::TimerStore,
    groups: &[GameGroup],
) -> Value {
    json!({
        "format": "play-cockpit-backup",
        "version": 1,
        "settings": settings.to_value(),
        "games": games.iter().map(GameEntry::to_json).collect::<Vec<_>>(),
        "timers": timers.items.iter().map(|t| t.to_json(0)).collect::<Vec<_>>(),
        "groups": groups.iter().map(GameGroup::to_json).collect::<Vec<_>>(),
    })
}

/// バックアップ JSON から設定・マイゲーム・タイマー・起動グループを復元し、保存する
pub fn import_backup_json(
    dir: &Path,
    v: &Value,
) -> Option<(Vec<GameEntry>, Settings, crate::timer::TimerStore, Vec<GameGroup>)> {
    if !matches!(v["format"].as_str(), Some("play-cockpit-backup" | "dmm-gamedeck-backup" | "dmm-fast-player-backup")) {
        return None;
    }
    let games = v["games"]
        .as_array()
        .map(|arr| arr.iter().filter_map(GameEntry::from_json).collect::<Vec<_>>())?;
    // 設定が入っていないファイルなら、今の設定を残す
    let mut settings = Settings::load(dir);
    if let Some(sv) = v.get("settings").filter(|x| x.is_object()) {
        if let Ok(text) = serde_json::to_string(sv) {
            let _ = atomic_write(&dir.join("settings.json"), text.as_bytes());
            settings = Settings::load(dir);
        }
    }
    save_games(dir, &games);

    let mut timers = crate::timer::TimerStore::default();
    if let Some(arr) = v["timers"].as_array() {
        for item in arr {
            if let Some(t) = crate::timer::TimerItem::from_json(item) {
                timers.next_id = timers.next_id.max(t.id + 1);
                timers.items.push(t);
            }
        }
    }
    timers.save(dir);

    let groups: Vec<GameGroup> = v["groups"]
        .as_array()
        .map(|arr| arr.iter().filter_map(GameGroup::from_json).collect())
        .unwrap_or_default();
    save_groups(dir, &groups);
    Some((games, settings, timers, groups))
}


/// v1.6.0（⑩）"#rrggbb" だけを通す（それ以外は空 = 黒）
pub fn sanitize_color(c: &str) -> String {
    let c = c.trim();
    if c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|x| x.is_ascii_hexdigit()) {
        c.to_ascii_lowercase()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bar_color_only_hex() {
        assert_eq!(super::sanitize_color("#00B140"), "#00b140");
        assert_eq!(super::sanitize_color("red"), "");
        assert_eq!(super::sanitize_color("#12345g"), "");
        assert_eq!(super::sanitize_color("#000;x"), "");
    }

    /// まとめて見るアイコン一覧が、1 つずつ確かめるのと同じファイルを選ぶ
    #[test]
    fn icon_index_picks_the_same_file() {
        let dir = crate::test_util::TestTempDir::new("icon_index");
        let idir = super::icons_dir(&dir);
        std::fs::create_dir_all(&idir).unwrap();
        let g = |id: &str| super::GameEntry::new_basic(id.into(), id.into(), super::HOST_FANZA.into(), 0, 0, 0);
        let (a, b, c, d) = (g("aaa"), g("bbb"), g("ccc"), g("ddd"));
        for (e, exts) in [(&a, &["png", "gif"][..]), (&b, &["webp"][..])] {
            for ext in exts {
                std::fs::write(idir.join(format!("{}.{ext}", e.safe_icon_stem())), b"x").unwrap();
            }
        }
        // 0 バイトのファイルは無いのと同じ
        std::fs::write(idir.join(format!("{}.png", c.safe_icon_stem())), b"").unwrap();
        let ix = super::IconIndex::scan(&dir);
        for e in [&a, &b, &c, &d] {
            assert_eq!(ix.find(e).map(|f| f.0), super::game_icon_path(&dir, e).map(|p| p.to_string_lossy().into_owned()), "{}", e.id);
        }
        assert!(ix.find(&a).is_some_and(|f| f.0.ends_with(".gif") && f.1 > 0));
    }

    /// 控えは、ファイルが変わったら読み直す。変わらなければ読まない
    #[test]
    fn cached_file_is_read_again_only_when_it_changed() {
        let dir = crate::test_util::TestTempDir::new("file_cache");
        let p = dir.join("a.json");
        let slot = std::sync::Mutex::new(None);
        let made = std::cell::Cell::new(0);
        let get = || super::cached_by_file(&slot, &p, || {
            made.set(made.get() + 1);
            std::fs::read_to_string(&p).unwrap_or_default()
        });
        assert_eq!((get(), get(), made.get()), (String::new(), String::new(), 1));
        std::fs::write(&p, "one").unwrap();
        assert_eq!((get(), get(), made.get()), ("one".into(), "one".into(), 2));
        std::fs::write(&p, "three").unwrap();
        assert_eq!((get(), made.get()), ("three".into(), 3));
        std::fs::remove_file(&p).unwrap();
        assert_eq!((get(), made.get()), (String::new(), 4));
    }

    #[test]
    fn external_catalog_is_checked_and_merged() {
        let mut base = preset_catalog_json().as_array().cloned().unwrap();
        let n0 = base.len();
        assert_eq!(n0, 0);
        let extra = json!({ "games": [
            { "id": "aigis", "host": HOST_FANZA, "name": "アイギス", "width": 960, "height": 640 },
            { "id": "newgame", "host": HOST_DMM, "name": "新作", "icon_url": "javascript:alert(1)", "width": 99999 },
            { "id": "../evil", "host": HOST_DMM, "name": "x" },
            { "id": "y", "host": "evil.example.com", "name": "y" },
        ]});
        assert_eq!(merge_catalog(&mut base, &extra), 2);
        assert_eq!(base.len(), 2);
        let overwrite = json!({ "games": [
            { "id": "aigis", "host": HOST_FANZA, "name": "アイギス（上書き）", "width": 960, "height": 640 },
        ]});
        assert_eq!(merge_catalog(&mut base, &overwrite), 1);
        assert_eq!(base.len(), 2);
        assert!(base.iter().any(|g| g["name"] == "アイギス（上書き）"));
        let ng = base.iter().find(|g| g["id"] == "newgame").unwrap();
        assert_eq!(ng["icon_url"], "");
        assert_eq!(ng["width"], 0);
    }

    use super::*;

    #[test]
    fn parses_urls_and_ids() {
        assert_eq!(
            parse_game_input("https://play.games.dmm.co.jp/game/aigis", HOST_DMM),
            Some((HOST_FANZA, "aigis".to_string()))
        );
        assert_eq!(
            parse_game_input("https://play.games.dmm.com/game/kancolle?ref=top", HOST_FANZA),
            Some((HOST_DMM, "kancolle".to_string()))
        );
        assert_eq!(
            parse_game_input("oshirore", HOST_DMM),
            Some((HOST_DMM, "oshirore".to_string()))
        );
        assert_eq!(parse_game_input("https://evil.example.com/game/aigis", HOST_DMM), None);
        assert_eq!(parse_game_input("../bad", HOST_DMM), None);
    }

    #[test]
    fn per_game_quality_overrides_global_settings() {
        let s = Settings::default();
        let mut g = GameEntry::new_basic(
            "aigis".into(),
            "ためしゲーム R".into(),
            HOST_FANZA.into(),
            960,
            640,
            5,
        );
        g.favorite = true;
        assert_eq!(s.effective_gpu_upscale(Some(&g)), "off");
        assert!(!g.has_custom_quality());

        g.gpu_upscale = Some("anime4k_cnn".into());
        g.gpu_sharpness = Some(80);
        g.css_filter = Some("pixelated".into());
        g.integer_scale = Some(true);
        assert!(g.has_custom_quality());
        assert_eq!(s.effective_gpu_upscale(Some(&g)), "anime4k_cnn");
        assert_eq!(s.effective_gpu_sharpness(Some(&g)), 80);
        assert_eq!(s.effective_css_filter(Some(&g)), "pixelated");
        assert!(s.effective_integer_scale(Some(&g)));
        assert!(s.effective_quality_modified(Some(&g)));

        g.clear_custom_quality();
        assert!(!g.has_custom_quality());
        assert_eq!(s.effective_gpu_upscale(Some(&g)), "off");
    }

    #[test]
    fn icon_data_uri_roundtrip() {
        let tmp = crate::test_util::TestTempDir::new("dmm_fast_icon_test");
        let g = GameEntry::new_basic(
            "testgame".into(),
            "Test".into(),
            HOST_DMM.into(),
            1280,
            720,
            0,
        );
        let uri = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        assert!(save_game_icon_data_uri(&tmp, &g, uri));
        assert_eq!(load_game_icon_data_uri(&tmp, &g).as_deref(), Some(uri));
        remove_game_icon(&tmp, &g);
        assert!(load_game_icon_data_uri(&tmp, &g).is_none());
    }

    #[test]
    fn presets_switch_cleanly() {
        let mut s = Settings::default();
        assert!(!s.stretch_fill);
        assert!(s.auto_optimal_res);
        assert_eq!(s.res_target, "fhd");
        assert_eq!(s.preset_name(), "recommended");
        s.apply_preset("ultra_light");
        assert_eq!(s.preset_name(), "ultra_light");
        assert!(s.no_cdp_watch);
        s.apply_preset("low_mem");
        assert_eq!(s.preset_name(), "low_mem");
        assert!(!s.split_renderer);
    }

    #[test]
    fn optimal_resolution_preserves_aspect_ratios() {
        // FHD基準 (1600x900 枠)
        assert_eq!(optimal_game_resolution(1280, 720, "fhd", None), (1600, 900));
        assert_eq!(optimal_game_resolution(960, 640, "fhd", None), (1350, 900));
        assert_eq!(optimal_game_resolution(1200, 720, "fhd", None), (1500, 900));
        assert_eq!(optimal_game_resolution(800, 600, "fhd", None), (1200, 900));
        // WQHD / 4K オプション
        assert_eq!(optimal_game_resolution(1280, 720, "wqhd", None), (2240, 1260));
        assert_eq!(optimal_game_resolution(960, 640, "wqhd", None), (1890, 1260));
        assert_eq!(optimal_game_resolution(1280, 720, "4k", None), (3200, 1800));
        assert_eq!(optimal_game_resolution(960, 640, "4k", None), (2700, 1800));
        // 高DPI環境での作業領域クランプ
        assert_eq!(optimal_game_resolution(960, 640, "fhd", Some((1400, 740))), (1110, 740));
        assert_eq!(aspect_label(1280, 720), "16:9");
        assert_eq!(aspect_label(960, 640), "3:2");
        assert_eq!(aspect_label(1200, 720), "5:3");
        assert_eq!(aspect_label(800, 600), "4:3");
    }

    #[test]
    fn migrates_legacy_stretch_default() {
        let tmp = crate::test_util::TestTempDir::new("dmm_fast_settings_migrate_test");
        let _ = fs::create_dir_all(&tmp);
        let _ = fs::write(tmp.join("settings.json"), r#"{"stretch_fill":true}"#);
        let loaded = Settings::load(&tmp);
        assert!(!loaded.stretch_fill);
        assert!(!loaded.bg_low_memory);
        assert!(!loaded.gpu_bg_throttle);
        assert_eq!(loaded.settings_ver, SETTINGS_VER);

        let _ = fs::write(
            tmp.join("settings.json"),
            r#"{"settings_ver":1,"bg_low_memory":true,"gpu_bg_throttle":true}"#,
        );
        let loaded_v1 = Settings::load(&tmp);
        assert!(!loaded_v1.bg_low_memory);
        assert!(!loaded_v1.gpu_bg_throttle);
        assert_eq!(loaded_v1.settings_ver, SETTINGS_VER);
    }

    #[test]
    fn atomic_write_and_backup_roundtrip() {
        let tmp = crate::test_util::TestTempDir::new("dmm_fast_backup_test");
        let mut s = Settings::default();
        s.gpu_fps_limit = 60;
        s.color_warmth = 45;
        s.mute_inactive_games = true;
        s.disabled_fkeys = 0b101;
        s.keep_bg_active = false;
        s.gpu_vram_offload = false;
        let mut g = GameEntry::new_basic("kancolle".into(), "艦これ".into(), HOST_DMM.into(), 1200, 720, 0);
        g.tags = "日課, 育成".into();
        g.memo = "5-4周回".into();
        g.muted = true;
        let mut timers = crate::timer::TimerStore::default();
        timers.add_daily("演習更新", 3, 0);
        let grp = vec![GameGroup {
            name: "日課セット".into(),
            keys: vec!["play.games.dmm.com:kancolle".into()],
            layout: "spotlight".into(),
        }];

        let backup = export_backup_json(&[g.clone()], &s, &timers, &grp);
        let (games2, s2, t2, grp2) = import_backup_json(&tmp, &backup).expect("import backup");
        assert_eq!(games2.len(), 1);
        assert_eq!(games2[0].tags, "日課, 育成");
        assert_eq!(games2[0].memo, "5-4周回");
        assert!(games2[0].muted);
        assert_eq!(s2.gpu_fps_limit, 60);
        assert_eq!(s2.color_warmth, 45);
        assert!(s2.mute_inactive_games);
        assert_eq!(s2.disabled_fkeys, 0b101);
        assert!(!s2.keep_bg_active);
        assert!(!s2.gpu_vram_offload);
        assert_eq!(t2.items.len(), 1);
        assert_eq!(grp2.len(), 1);
        assert_eq!(grp2[0].name, "日課セット");
        assert_eq!(grp2[0].layout, "spotlight");
    }

    #[test]
    fn per_game_overrides_playtime_groups_and_profiles() {
        let mut s = Settings::default();
        assert!(s.show_loading_gauge);
        s.gpu_fps_limit = 60;
        s.mv_inactive_fps = 30;
        s.keep_bg_active = true;

        let mut g = GameEntry::new_basic("aigis".into(), "アイギス".into(), HOST_FANZA.into(), 960, 640, 5);
        assert!(s.effective_keep_bg_active(Some(&g)));
        assert_eq!(s.effective_session_fps(Some(&g), false, true), 60);
        assert_eq!(s.effective_session_fps(Some(&g), true, true), 60);
        assert_eq!(s.effective_session_fps(Some(&g), true, false), 30);

        g.fps_limit = Some(15);
        g.keep_bg_active = Some(false);
        assert!(!s.effective_keep_bg_active(Some(&g)));
        assert_eq!(s.effective_session_fps(Some(&g), true, false), 15);

        g.add_play_secs(120, "2026-11-27");
        g.add_play_secs(30, "2026-11-27");
        assert_eq!(g.play_secs_total, 150);
        assert_eq!(g.play_secs_today, 150);
        g.add_play_secs(45, "2026-11-28");
        assert_eq!(g.play_secs_total, 195);
        assert_eq!(g.play_secs_today, 45);

        assert_eq!(sanitize_profile_name("Sub_Acc-1"), Some("sub_acc-1".into()));
        assert_eq!(sanitize_profile_name("default"), None);
        assert_eq!(sanitize_profile_name("../bad"), None);

        let tmp = crate::test_util::TestTempDir::new("dmm_fast_groups_test");
        save_groups(&tmp, &[GameGroup { name: "周回".into(), keys: vec![g.key()], layout: "cols2".into() }]);
        let loaded = load_groups(&tmp);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].layout, "cols2");
    }

    #[test]
    fn load_games_starts_empty_and_persists_roundtrip() {
        let tmp = crate::test_util::TestTempDir::new("dmm_fast_empty_games_test");
        assert!(load_games(&tmp).is_empty());

        let g = GameEntry::new_basic("kancolle".into(), "艦これ".into(), HOST_DMM.into(), 1200, 720, 0);
        save_games(&tmp, std::slice::from_ref(&g));
        let loaded = load_games(&tmp);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "kancolle");
        assert_eq!(loaded[0].host, HOST_DMM);

        save_games(&tmp, &[]);
        assert!(load_games(&tmp).is_empty());
    }

    #[test]
    fn external_url_and_placeholder_title_work() {
        assert!(is_placeholder_title(""));
        assert!(is_placeholder_title("Now Loading..."));
        assert!(is_placeholder_title("nowloading"));
        assert!(is_placeholder_title("読み込み中…"));
        assert!(!is_placeholder_title("千年戦争アイギス"));

        assert_eq!(simplify_game_title("【公式ゲーム】オトギフロンティア R｜キャラ・ストーリー・X(旧Twitter)"), "オトギフロンティア R");
        assert_eq!(simplify_game_title("【公式ゲーム】邪神戦記ルルイエ少女隊 X 〜クトゥルフ神話TD〜｜キャラ・ストーリー・X(旧Twitter)"), "邪神戦記ルルイエ少女隊 X");
        assert_eq!(simplify_game_title("ためしゲーム R"), "ためしゲーム R");
        assert_eq!(simplify_game_title("艦隊これくしょん -艦これ-"), "艦隊これくしょん -艦これ-");
        assert_eq!(simplify_game_title("Shadowverse & Friends | Official Site"), "Shadowverse & Friends");
        assert!(looks_verbose_title("【公式ゲーム】オトギフロンティア R｜キャラ・ストーリー・X(旧Twitter)"));
        assert!(!looks_verbose_title("オトギフロンティア R"));

        let dmm = parse_any_game_input("https://play.games.dmm.co.jp/game/aigis", HOST_DMM).unwrap();
        assert_eq!(dmm.host, HOST_FANZA);
        assert_eq!(dmm.id, "aigis");
        assert!(dmm.custom_url.is_empty());

        let ext1 = parse_any_game_input("https://example.com/play/quest", HOST_DMM).unwrap();
        let ext2 = parse_any_game_input("https://example.com/play/arena", HOST_DMM).unwrap();
        assert_eq!(ext1.host, "example.com");
        assert_eq!(ext1.custom_url, "https://example.com/play/quest");
        assert_ne!(ext1.id, ext2.id);
        assert!(valid_id(&ext1.id));

        assert_eq!(parse_any_game_input("javascript:alert(1)", HOST_DMM), None);
        assert_eq!(parse_any_game_input("file:///C:/test.html", HOST_DMM), None);

        let mut g = GameEntry::new_basic(ext1.id.clone(), "Quest".into(), ext1.host.clone(), 0, 0, 0);
        g.custom_url = ext1.custom_url.clone();
        assert!(!g.is_dmm());
        assert_eq!(g.url(), "https://example.com/play/quest");
        assert!(g.safe_icon_stem().starts_with("ext_example_com_"));
        let back = GameEntry::from_json(&g.to_json()).unwrap();
        assert_eq!(back.custom_url, ext1.custom_url);
        assert_eq!(back.host, "example.com");
        assert!(!back.is_dmm());

        let tmp = crate::test_util::TestTempDir::new("dfp_loading_gauge_test");
        let s2 = Settings { show_loading_gauge: false, loading_hud_pos: Some([120, 80]), ..Settings::default() };
        let mut v = s2.to_value();
        v["settings_ver"] = json!(SETTINGS_VER);
        let _ = fs::create_dir_all(&tmp);
        let _ = fs::write(tmp.join("settings.json"), serde_json::to_string(&v).unwrap());
        let loaded = Settings::load(&tmp);
        assert!(!loaded.show_loading_gauge);
        assert_eq!(loaded.loading_hud_pos, Some([120, 80]));
    }
}

#[cfg(test)]
mod read_json_tests {
    use super::read_json;

    #[test]
    fn bom_is_ignored_and_broken_file_is_kept() {
        let dir = crate::test_util::TestTempDir::new("rj_test");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("games.json");
        std::fs::write(&p, b"\xEF\xBB\xBF[{\"id\":\"a\"}]").unwrap();
        assert_eq!(read_json(&p).unwrap()[0]["id"], "a");
        std::fs::write(&p, b"[{oops").unwrap();
        assert!(read_json(&p).is_none());
        let kept = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().starts_with("games.json.broken-"));
        assert!(kept);
    }
}

#[cfg(test)]
mod child_games_tests {
    use super::*;

    fn game(id: &str, name: &str) -> GameEntry {
        GameEntry::from_json(&json!({ "id": id, "name": name, "host": HOST_DMM })).unwrap()
    }

    fn names(v: &[Value]) -> Vec<String> {
        v.iter().map(|x| format!("{}={}", x["id"].as_str().unwrap(), x["name"].as_str().unwrap())).collect()
    }

    #[test]
    fn games_keep_what_the_other_window_changed() {
        let v = |l: &[GameEntry]| games_value(l);
        let base = v(&[game("a", "A"), game("b", "B"), game("c", "C")]);
        // この窓：a の音量を変え、c を消し、e を足した。ほかの窓：a の名前を直し、b を消し、d を足した
        let mut a = game("a", "A");
        a.volume = 33;
        let ours = v(&[a, game("b", "B"), game("e", "E")]);
        let out = merge_games(&base, &ours, v(&[game("a", "A2"), game("c", "C"), game("d", "D")]));
        let out = out.as_array().unwrap();
        assert_eq!(names(out), ["a=A2", "d=D", "e=E"]);
        assert_eq!(out[0]["volume"], json!(33));
        // この窓で並べ替えたら、その並びで書く
        let ours = v(&[game("c", "C"), game("a", "A"), game("b", "B")]);
        let out = merge_games(&base, &ours, v(&[game("a", "A"), game("b", "B"), game("c", "C"), game("d", "D")]));
        assert_eq!(names(out.as_array().unwrap()), ["c=C", "a=A", "b=B", "d=D"]);
    }

    #[test]
    fn play_time_of_two_windows_adds_up() {
        let played = |total: u64, today: u64, date: &str| {
            let mut g = game("a", "A");
            g.play_secs_total = total;
            g.play_secs_today = today;
            g.play_today_date = date.into();
            g.to_json()
        };
        let secs = |v: Value| (v["play_secs_total"].as_u64().unwrap(), v["play_secs_today"].as_u64().unwrap(), v["play_today_date"].as_str().unwrap().to_string());
        // 同じ日：この窓で 60 秒、ほかの窓で 300 秒
        let b = played(1000, 100, "2026-12-23");
        let out = merge_game(&b, &played(1060, 160, "2026-12-23"), played(1300, 400, "2026-12-23"));
        assert_eq!(secs(out), (1360, 460, "2026-12-23".into()));
        // この窓では遊んでいない。ほかの窓は日をまたいだ
        let out = merge_game(&b, &b, played(1010, 10, "2026-12-24"));
        assert_eq!(secs(out), (1010, 10, "2026-12-24".into()));
        // この窓で日をまたいだ
        let out = merge_game(&b, &played(1020, 20, "2026-12-24"), played(1300, 400, "2026-12-23"));
        assert_eq!(secs(out), (1320, 20, "2026-12-24".into()));
    }

    #[test]
    fn changes_of_the_other_window_reach_memory() {
        let d = crate::test_util::TestTempDir::new("pull_games");
        let mut mine = vec![game("a", "A"), game("b", "B")];
        save_games(&d, &mine);
        track_shared(&d, &Settings::default(), &mine);
        assert!(!pull_games(&d, &mut mine));
        mine[1].volume = 20; // まだ保存していない変更
        let mut other = vec![game("a", "A"), game("b", "B"), game("c", "C")];
        other[0].volume = 70;
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(d.join("games.json"), games_value(&other).to_string()).unwrap();
        assert!(pull_games(&d, &mut mine));
        assert_eq!(mine.iter().map(|g| g.volume).collect::<Vec<_>>(), [70, 20, other[2].volume]);
        save_games(&d, &mine);
        assert_eq!(load_games(&d), mine);
        assert!(!pull_games(&d, &mut mine));
    }
}
