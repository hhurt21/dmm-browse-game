//! ブラゲランチャー：DMM PC 版（クライアント版）ゲームの自動検出・起動管理・プロセス監視・プレイ時間計測。
//!
//! - `%APPDATA%\dmmgameplayer5\dmmgame.cnf` からインストール済みゲームを自動検出する（正規のローカル構成参照のみ）。
//! - DRM 回避や認証バイパスは一切行わず、以下の 3 つの正規起動方式をゲーム別に選択できる：
//!   1. `scheme`：公式プロトコル（`dmmgameplayer://play/<ACL|GCL>/<productId>/cl/win`。公式のデスクトップショートカットと同じ形で、末尾の `/cl/win` が無いと DMM GAME PLAYER は何もしない）
//!   2. `direct`：ローカル `.exe` 直接起動（コマンドライン引数・管理者昇格・優先度ブースト対応）
//!   3. `external`：ユーザーが明示指定した任意の外部コマンドへの連携

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::config::atomic_write;

pub const MODE_SCHEME: &str = "scheme";
pub const MODE_DIRECT: &str = "direct";
pub const MODE_EXTERNAL: &str = "external";

pub fn norm_launch_mode(s: &str) -> String {
    match s {
        MODE_DIRECT => MODE_DIRECT.into(),
        MODE_EXTERNAL => MODE_EXTERNAL.into(),
        _ => MODE_SCHEME.into(),
    }
}

pub fn norm_pc_sort(s: &str) -> String {
    match s {
        "recent" | "playtime" | "name" => s.into(),
        _ => "favorite".into(),
    }
}

pub fn launch_mode_label(mode: &str) -> &'static str {
    match mode {
        MODE_DIRECT => "直接 .exe 起動",
        MODE_EXTERNAL => "外部ランチャー連携",
        _ => "公式スキーム",
    }
}

/// 安全な productId か検証（スキーム URL インジェクション防止）
pub fn is_safe_product_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

#[derive(Clone, Debug, PartialEq)]
pub struct PcGame {
    pub id: String,
    pub name: String,
    /// "ACL" (FANZA R18) | "GCL" (DMM 一般) | "CUSTOM" (手動追加)
    pub game_type: String,
    pub install_dir: String,
    pub exe_path: String,
    pub version: String,
    pub installed: bool,
    pub favorite: bool,
    pub launch_mode: String,
    pub launch_args: String,
    pub external_args: String,
    pub run_as_admin: bool,
    pub priority_boost: bool,
    pub remember_window_pos: bool,
    pub win_x: Option<i32>,
    pub win_y: Option<i32>,
    pub win_w: Option<u32>,
    pub win_h: Option<u32>,
    pub play_secs_total: u64,
    pub play_secs_today: u64,
    pub play_today_date: String,
    pub last_played_unix: i64,
    pub tags: String,
    pub memo: String,
}

impl PcGame {
    pub fn new_detected(
        id: String,
        game_type: String,
        install_dir: String,
        exe_path: String,
        version: String,
        installed: bool,
    ) -> Self {
        let name = Path::new(&exe_path)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| id.clone());
        let launch_mode = if game_type == "CUSTOM" { MODE_DIRECT } else { MODE_SCHEME }.to_string();
        PcGame {
            id,
            name,
            game_type,
            install_dir,
            exe_path,
            version,
            installed,
            favorite: false,
            launch_mode,
            launch_args: String::new(),
            external_args: String::new(),
            run_as_admin: false,
            priority_boost: false,
            remember_window_pos: true,
            win_x: None,
            win_y: None,
            win_w: None,
            win_h: None,
            play_secs_total: 0,
            play_secs_today: 0,
            play_today_date: String::new(),
            last_played_unix: 0,
            tags: String::new(),
            memo: String::new(),
        }
    }

    pub fn exe_file_name_lower(&self) -> Option<String> {
        let p = self.exe_path.trim();
        if p.is_empty() {
            return None;
        }
        Path::new(p).file_name().map(|n| n.to_string_lossy().to_ascii_lowercase())
    }

    pub fn add_play_secs(&mut self, secs: u64, today_ymd: &str, now_unix: i64) {
        if secs == 0 {
            return;
        }
        if self.play_today_date != today_ymd {
            self.play_today_date = today_ymd.to_string();
            self.play_secs_today = 0;
        }
        self.play_secs_total = self.play_secs_total.saturating_add(secs);
        self.play_secs_today = self.play_secs_today.saturating_add(secs);
        self.last_played_unix = now_unix;
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "game_type": self.game_type,
            "install_dir": self.install_dir,
            "exe_path": self.exe_path,
            "version": self.version,
            "installed": self.installed,
            "favorite": self.favorite,
            "launch_mode": self.launch_mode,
            "launch_args": self.launch_args,
            "external_args": self.external_args,
            "run_as_admin": self.run_as_admin,
            "priority_boost": self.priority_boost,
            "remember_window_pos": self.remember_window_pos,
            "win_x": self.win_x,
            "win_y": self.win_y,
            "win_w": self.win_w,
            "win_h": self.win_h,
            "play_secs_total": self.play_secs_total,
            "play_secs_today": self.play_secs_today,
            "play_today_date": self.play_today_date,
            "last_played_unix": self.last_played_unix,
            "tags": self.tags,
            "memo": self.memo,
        })
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let id = v["id"].as_str()?.trim().to_string();
        if id.is_empty() {
            return None;
        }
        let raw_gt = v["game_type"].as_str().unwrap_or("CUSTOM");
        let game_type = if matches!(raw_gt, "ACL" | "GCL" | "STEAM" | "EPIC") {
            raw_gt.to_string()
        } else if id.starts_with("steam_") {
            "STEAM".to_string()
        } else if id.starts_with("epic_") {
            "EPIC".to_string()
        } else {
            "CUSTOM".to_string()
        };
        let exe_path = v["exe_path"].as_str().unwrap_or("").to_string();
        let install_dir = v["install_dir"].as_str().unwrap_or("").to_string();
        let installed = v["installed"].as_bool().unwrap_or_else(|| {
            (!exe_path.is_empty() && Path::new(&exe_path).is_file())
                || (!install_dir.is_empty() && Path::new(&install_dir).is_dir())
        });
        let name = v["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&id).to_string();
        Some(PcGame {
            id,
            name,
            game_type,
            install_dir,
            exe_path,
            version: v["version"].as_str().unwrap_or("").to_string(),
            installed,
            favorite: v["favorite"].as_bool().unwrap_or(false),
            launch_mode: norm_launch_mode(v["launch_mode"].as_str().unwrap_or(MODE_SCHEME)),
            launch_args: v["launch_args"].as_str().unwrap_or("").to_string(),
            external_args: v["external_args"].as_str().unwrap_or("").to_string(),
            run_as_admin: v["run_as_admin"].as_bool().unwrap_or(false),
            priority_boost: v["priority_boost"].as_bool().unwrap_or(false),
            remember_window_pos: v["remember_window_pos"].as_bool().unwrap_or(true),
            win_x: v["win_x"].as_i64().map(|n| n as i32),
            win_y: v["win_y"].as_i64().map(|n| n as i32),
            win_w: v["win_w"].as_u64().map(|n| n as u32),
            win_h: v["win_h"].as_u64().map(|n| n as u32),
            play_secs_total: v["play_secs_total"].as_u64().unwrap_or(0),
            play_secs_today: v["play_secs_today"].as_u64().unwrap_or(0),
            play_today_date: v["play_today_date"].as_str().unwrap_or("").to_string(),
            last_played_unix: v["last_played_unix"].as_i64().unwrap_or(0),
            tags: v["tags"].as_str().unwrap_or("").to_string(),
            memo: v["memo"].as_str().unwrap_or("").to_string(),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PcGroup {
    pub name: String,
    pub ids: Vec<String>,
    pub delay_ms: u32,
}

impl PcGroup {
    pub fn to_json(&self) -> Value {
        json!({ "name": self.name, "ids": self.ids, "delay_ms": self.delay_ms })
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let name = v["name"].as_str()?.trim().to_string();
        if name.is_empty() {
            return None;
        }
        let ids: Vec<String> = v["ids"]
            .as_array()?
            .iter()
            .filter_map(|x| x.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
            .collect();
        if ids.is_empty() {
            return None;
        }
        Some(PcGroup {
            name,
            ids,
            delay_ms: v["delay_ms"].as_u64().unwrap_or(2000).clamp(500, 15_000) as u32,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExternalLauncherCfg {
    pub exe_path: String,
    pub args_template: String,
}

impl Default for ExternalLauncherCfg {
    fn default() -> Self {
        ExternalLauncherCfg {
            exe_path: String::new(),
            args_template: "{product_id}".to_string(),
        }
    }
}

impl ExternalLauncherCfg {
    pub fn to_json(&self) -> Value {
        json!({
            "exe_path": self.exe_path,
            "args_template": self.args_template,
        })
    }

    pub fn from_json(v: &Value) -> Self {
        let mut d = Self::default();
        if let Some(s) = v["exe_path"].as_str() {
            d.exe_path = s.trim().to_string();
        }
        if let Some(s) = v["args_template"].as_str() {
            if !s.trim().is_empty() {
                d.args_template = s.to_string();
            }
        }
        d
    }
}

#[derive(Clone, Debug)]
pub struct PcStore {
    pub games: Vec<PcGame>,
    pub groups: Vec<PcGroup>,
    pub external: ExternalLauncherCfg,
    pub show_uninstalled: bool,
    pub sort_mode: String,
    /// ユーザーが一覧から消した、自動検出のゲーム。起動時の自動検出では戻さない
    pub removed_ids: Vec<String>,
}

impl Default for PcStore {
    fn default() -> Self {
        PcStore {
            games: Vec::new(),
            groups: Vec::new(),
            external: ExternalLauncherCfg::default(),
            show_uninstalled: false,
            sort_mode: "favorite".to_string(),
            removed_ids: Vec::new(),
        }
    }
}

impl PcStore {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("pc_games.json");
        let parsed = crate::config::read_json(&path);
        let mut store = if let Some(v) = parsed {
            let games = v["games"]
                .as_array()
                .map(|a| a.iter().filter_map(PcGame::from_json).collect())
                .unwrap_or_default();
            let groups = v["groups"]
                .as_array()
                .map(|a| a.iter().filter_map(PcGroup::from_json).collect())
                .unwrap_or_default();
            let ext = ExternalLauncherCfg::from_json(&v["external"]);
            PcStore {
                games,
                groups,
                external: ext,
                show_uninstalled: v["show_uninstalled"].as_bool().unwrap_or(false),
                sort_mode: norm_pc_sort(v["sort_mode"].as_str().unwrap_or("favorite")),
                removed_ids: v["removed_ids"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default(),
            }
        } else {
            PcStore::default()
        };
        // 初回または空のときは自動で dmmgame.cnf + Steam/Epic をスキャン。既存リストがある場合も Steam を自動検出する
        if store.games.is_empty() {
            let (added, _) = store.merge_auto(scan_default());
            if added > 0 {
                store.save(dir);
            }
        } else if !cfg!(test) {
            let steam = super::stores::scan_steam();
            let gone = store.refresh_installed(&steam);
            let (added, updated) = store.merge_auto(steam);
            if added > 0 || updated > 0 || gone > 0 {
                store.save(dir);
            }
        }
        store
    }

    pub fn save(&self, dir: &Path) {
        let _ = fs::create_dir_all(dir);
        let v = json!({
            "version": 1,
            "show_uninstalled": self.show_uninstalled,
            "sort_mode": self.sort_mode,
            "removed_ids": self.removed_ids,
            "external": self.external.to_json(),
            "games": self.games.iter().map(PcGame::to_json).collect::<Vec<_>>(),
            "groups": self.groups.iter().map(PcGroup::to_json).collect::<Vec<_>>(),
        });
        if let Ok(text) = serde_json::to_string_pretty(&v) {
            let _ = atomic_write(&dir.join("pc_games.json"), text.as_bytes());
        }
    }

    /// 公式の題名に置き換えてよいゲーム（DMM の PC 版で、名前が自動で付けた productId か exe 名のまま）
    pub fn auto_named_targets(&self) -> Vec<(String, String)> {
        self.games
            .iter()
            .filter(|g| matches!(g.game_type.as_str(), "ACL" | "GCL") && name_is_auto(g))
            .map(|g| (g.id.clone(), g.game_type.clone()))
            .collect()
    }

    /// 取ってきた公式の題名を入れる（ユーザーが付けた名前は変えない）。変えた件数を返す
    pub fn apply_official_titles(&mut self, titles: &[(String, String)]) -> usize {
        let mut n = 0;
        for (id, title) in titles {
            let t = title.trim();
            if t.is_empty() {
                continue;
            }
            if let Some(g) = self.games.iter_mut().find(|g| g.id.eq_ignore_ascii_case(id)) {
                if name_is_auto(g) && g.name != t {
                    g.name = t.to_string();
                    n += 1;
                }
            }
        }
        n
    }

    /// 「再検出」ボタン：前に消したゲームも、ここで見つかれば戻す
    pub fn rescan_default(&mut self) -> (usize, usize) {
        self.removed_ids.clear();
        let found = scan_default();
        let gone = self.refresh_installed(&found);
        let (added, updated) = self.merge_detected(found);
        (added, updated + gone)
    }

    pub fn rescan_steam(&mut self) -> (usize, usize) {
        self.removed_ids.retain(|id| !id.starts_with("steam_"));
        let found = super::stores::scan_steam();
        let gone = self.refresh_installed(&found);
        let (added, updated) = self.merge_detected(found);
        (added, updated + gone)
    }

    /// もう入っていないゲームの「入っている」印を外す（検出は見つかった物しか返さないので、消した物が残り続ける）。
    /// Steam は消してもフォルダに残り物があることが多いので、Steam の一覧（`found`）に無ければ外す。
    /// ほかは、入れた場所も exe も無くなっていたら外す。外した数を返す
    fn refresh_installed(&mut self, found: &[PcGame]) -> usize {
        let mut n = 0;
        for g in self.games.iter_mut().filter(|g| g.installed) {
            let here = if g.game_type == "STEAM" {
                found.iter().any(|f| f.id.eq_ignore_ascii_case(&g.id))
            } else {
                let (dir, exe) = (g.install_dir.trim(), g.exe_path.trim());
                (dir.is_empty() && exe.is_empty()) || (!dir.is_empty() && Path::new(dir).is_dir()) || (!exe.is_empty() && Path::new(exe).is_file())
            };
            if !here {
                g.installed = false;
                n += 1;
            }
        }
        n
    }

    /// 起動時の自動検出：ユーザーが消したゲームは戻さない
    fn merge_auto(&mut self, mut detected: Vec<PcGame>) -> (usize, usize) {
        detected.retain(|d| !self.removed_ids.iter().any(|id| id.eq_ignore_ascii_case(&d.id)));
        self.merge_detected(detected)
    }

    /// 一覧から消す。自動検出のゲームは、次の起動で戻らないよう覚えておく
    pub fn remove_game(&mut self, id: &str) {
        let auto = self.games.iter().any(|g| g.id == id && g.game_type != "CUSTOM");
        if auto && !self.removed_ids.iter().any(|x| x == id) {
            self.removed_ids.push(id.to_string());
        }
        self.games.retain(|g| g.id != id);
    }

    /// 検出一覧を既存リストにマージする（ユーザー設定・プレイ時間・お気に入りは上書きしない）
    pub fn merge_detected(&mut self, detected: Vec<PcGame>) -> (usize, usize) {
        let mut added = 0usize;
        let mut updated = 0usize;
        for d in detected {
            if let Some(ex) = self.games.iter_mut().find(|g| g.id.eq_ignore_ascii_case(&d.id)) {
                let mut ch = false;
                if ex.game_type != d.game_type && !d.game_type.is_empty() {
                    ex.game_type = d.game_type.clone();
                    ch = true;
                }
                if ex.install_dir != d.install_dir && !d.install_dir.is_empty() {
                    ex.install_dir = d.install_dir;
                    ch = true;
                }
                if (ex.exe_path.is_empty() || !Path::new(&ex.exe_path).is_file()) && !d.exe_path.is_empty() {
                    ex.exe_path = d.exe_path;
                    ch = true;
                }
                if ex.version != d.version && !d.version.is_empty() {
                    ex.version = d.version;
                    ch = true;
                }
                if ex.installed != d.installed {
                    ex.installed = d.installed;
                    ch = true;
                }
                if ch {
                    updated += 1;
                }
            } else {
                self.games.push(d);
                added += 1;
            }
        }
        (added, updated)
    }

    pub fn to_ui_json(
        &self,
        running: &HashMap<String, RunningPcGame>,
        recording_game_id: Option<&str>,
        upscale_game_id: Option<&str>,
        today_ymd: &str,
    ) -> Value {
        let mut list: Vec<&PcGame> = self
            .games
            .iter()
            .filter(|g| self.show_uninstalled || g.installed || running.contains_key(&g.id))
            .collect();
        match self.sort_mode.as_str() {
            "recent" => list.ssort_by(|a, b| b.last_played_unix.cmp(&a.last_played_unix).then_with(|| a.name.cmp(&b.name))),
            "playtime" => list.ssort_by(|a, b| b.play_secs_total.cmp(&a.play_secs_total).then_with(|| a.name.cmp(&b.name))),
            "name" => list.ssort_by_key(|a| a.name.to_lowercase()),
            _ => list.ssort_by(|a, b| {
                running.contains_key(&b.id).cmp(&running.contains_key(&a.id))
                    .then_with(|| b.favorite.cmp(&a.favorite))
                    .then_with(|| b.last_played_unix.cmp(&a.last_played_unix))
                    .then_with(|| a.name.cmp(&b.name))
            }),
        }
        let games_json: Vec<Value> = list
            .into_iter()
            .map(|g| {
                let mut obj = g.to_json();
                if let Some(m) = obj.as_object_mut() {
                    let today = if g.play_today_date == today_ymd { g.play_secs_today } else { 0 };
                    m.insert("play_secs_today".into(), json!(today));
                    m.insert("launch_mode_label".into(), json!(launch_mode_label(&g.launch_mode)));
                    let icon_path = (g.game_type == "STEAM")
                        .then(|| super::stores::steam_icon_path(&g.id))
                        .flatten()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    m.insert("icon_path".into(), json!(icon_path));
                    if let Some(r) = running.get(&g.id) {
                        m.insert("running".into(), json!(true));
                        m.insert("pid".into(), json!(r.pid));
                        m.insert("hwnd".into(), json!(r.hwnd));
                        m.insert("recording".into(), json!(recording_game_id == Some(g.id.as_str())));
                        m.insert("upscaling".into(), json!(upscale_game_id == Some(g.id.as_str())));
                    } else {
                        m.insert("running".into(), json!(false));
                        m.insert("recording".into(), json!(false));
                        m.insert("upscaling".into(), json!(false));
                    }
                }
                obj
            })
            .collect();
        let installed_count = self.games.iter().filter(|g| g.installed).count();
        json!({
            "games": games_json,
            "total_count": self.games.len(),
            "installed_count": installed_count,
            "running_count": running.len(),
            "groups": self.groups.iter().map(PcGroup::to_json).collect::<Vec<_>>(),
            "external": self.external.to_json(),
            "show_uninstalled": self.show_uninstalled,
            "sort_mode": self.sort_mode,
        })
    }
}

/// DMM GAME PLAYER の構成と、Steam・Epic Games のインストール済みゲームを読む（読み取り専用）
fn scan_default() -> Vec<PcGame> {
    let mut detected = default_dmm_cnf_path().map(|cnf| scan_dmm_cnf(&cnf)).unwrap_or_default();
    detected.extend(super::stores::scan_all());
    detected
}

/// `%APPDATA%\dmmgameplayer5\dmmgame.cnf` の既定パス
pub fn default_dmm_cnf_path() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    let p = PathBuf::from(appdata).join("dmmgameplayer5").join("dmmgame.cnf");
    p.is_file().then_some(p)
}

/// 除外すべき補助実行ファイル（クラッシュハンドラ・アンインストーラ等）
fn is_helper_exe(name_lower: &str) -> bool {
    name_lower.contains("crashhandler")
        || name_lower.contains("crashreport")
        || name_lower.starts_with("unins")
        || name_lower.contains("uninstall")
        || name_lower.contains("prereq")
        || name_lower.contains("vcredist")
        || name_lower.contains("vc_redist")
        || name_lower.contains("dxsetup")
        || name_lower.contains("dotnet")
        || name_lower.contains("updater")
}

/// インストールディレクトリからメインのゲーム `.exe` を選ぶ
pub fn pick_main_exe(dir: &Path, product_id: &str) -> Option<PathBuf> {
    let rd = fs::read_dir(dir).ok()?;
    let pid_low = product_id.to_ascii_lowercase().replace('_', "");
    let dir_low = dir
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase().replace('_', ""))
        .unwrap_or_default();
    let mut best: Option<(i64, u64, PathBuf)> = None;
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if ext != "exe" {
            continue;
        }
        let fname = p.file_name().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if is_helper_exe(&fname) {
            continue;
        }
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().to_ascii_lowercase().replace('_', ""))
            .unwrap_or_default();
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let mut score: i64 = 0;
        if !pid_low.is_empty() && (stem == pid_low || pid_low.contains(&stem) || stem.contains(&pid_low)) {
            score += 100;
        }
        if !dir_low.is_empty() && (stem == dir_low || dir_low.contains(&stem) || stem.contains(&dir_low)) {
            score += 60;
        }
        if fname.contains("launcher") {
            score -= 20;
        }
        let replace = match &best {
            None => true,
            Some((bs, bsz, _)) => score > *bs || (score == *bs && size > *bsz),
        };
        if replace {
            best = Some((score, size, p));
        }
    }
    best.map(|(_, _, p)| p)
}

/// 名前が自動で付けたもの（空・productId・exe のファイル名）のままか
pub fn name_is_auto(g: &PcGame) -> bool {
    let n = g.name.trim();
    let stem = Path::new(&g.exe_path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    n.is_empty() || n.eq_ignore_ascii_case(&g.id) || (!stem.is_empty() && n.eq_ignore_ascii_case(&stem))
}

/// `dmmgame.cnf` を解析してゲーム一覧を返す
pub fn scan_dmm_cnf(cnf_path: &Path) -> Vec<PcGame> {
    let Ok(text) = fs::read_to_string(cnf_path) else {
        return Vec::new();
    };
    parse_dmm_cnf_str(&text)
}

pub fn parse_dmm_cnf_str(text: &str) -> Vec<PcGame> {
    let Ok(v) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
        return Vec::new();
    };
    let Some(contents) = v["contents"].as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in contents {
        let id = item["productId"].as_str().unwrap_or("").trim().to_string();
        if !is_safe_product_id(&id) || !seen.insert(id.to_ascii_lowercase()) {
            continue;
        }
        let game_type = match item["gameType"].as_str().unwrap_or("GCL") {
            "ACL" => "ACL".to_string(),
            _ => "GCL".to_string(),
        };
        let detail = &item["detail"];
        let install_dir = detail["path"].as_str().unwrap_or("").trim().to_string();
        let version = detail["version"].as_str().unwrap_or("").trim().to_string();
        let dir_exists = !install_dir.is_empty() && Path::new(&install_dir).is_dir();
        let exe_path = if dir_exists {
            pick_main_exe(Path::new(&install_dir), &id)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let installed = dir_exists && (!exe_path.is_empty() || detail["installed"].as_bool() == Some(true));
        out.push(PcGame::new_detected(id, game_type, install_dir, exe_path, version, installed));
    }
    out
}

/// コマンドライン文字列をクォート考慮で引数ベクタに分割する
pub fn split_args(input: &str) -> Vec<String> {
    // Windows（CommandLineToArgvW）と同じ決まりで分ける：
    // ・引用符の前の \ は 2 個で 1 個。奇数個なら引用符そのもの
    // ・"" は空の引数として残す（空の値で後ろの引数がずれないように）
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut in_quote = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let mut n = 1;
                while chars.peek() == Some(&'\\') {
                    chars.next();
                    n += 1;
                }
                has = true;
                if chars.peek() == Some(&'"') {
                    cur.push_str(&"\\".repeat(n / 2));
                    if n % 2 == 1 {
                        chars.next();
                        cur.push('"');
                    }
                } else {
                    cur.push_str(&"\\".repeat(n));
                }
            }
            '"' => {
                has = true;
                in_quote = !in_quote;
            }
            c if c.is_whitespace() && !in_quote => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            _ => {
                has = true;
                cur.push(c);
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// 引用符で囲む値の中身：" は \" に、引用符の直前に来る \ は 2 個にする
fn escape_in_quotes(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    let mut bs = 0usize;
    for c in s.chars() {
        if c == '\\' {
            bs += 1;
            continue;
        }
        if c == '"' {
            out.push_str(&"\\".repeat(bs * 2 + 1));
            out.push('"');
        } else {
            out.push_str(&"\\".repeat(bs));
            out.push(c);
        }
        bs = 0;
    }
    // 末尾の \ は閉じる引用符の前に来るので 2 倍にする
    out.push_str(&"\\".repeat(bs * 2));
    out
}

/// 空白やタブを含む値を必要に応じて二重引用符で囲む
pub fn quote_arg_if_needed(s: &str) -> String {
    if s.is_empty() {
        return "\"\"".to_string();
    }
    // #29：中に " がもう 1 つある値（"a" "b" など）は囲み済みとみなさない（引数が増えないように）
    let already_quoted = s.len() >= 2 && s.starts_with('"') && s.ends_with('"') && !s[1..s.len() - 1].contains('"');
    if already_quoted {
        return s.to_string();
    }
    if s.chars().any(|c| c.is_whitespace() || c == '"') {
        format!("\"{}\"", escape_in_quotes(s))
    } else {
        s.to_string()
    }
}

/// #29：テンプレートの {exe} {dir} {product_id} {game_type} を 1 回の読み進めで置き換える。
/// 値の中に別の {…} が入っていても展開し直さず、値はかならず 1 つの引数になるよう囲む。
/// {args} はユーザーが自分で書いた起動引数なので、そのまま入れる
fn expand_placeholders(tpl: &str, vals: &[(&str, &str, bool)]) -> String {
    let mut out = String::with_capacity(tpl.len() + 64);
    let mut rest = tpl;
    'outer: while !rest.is_empty() {
        if rest.starts_with('{') {
            for (key, val, quote) in vals {
                if let Some(after) = rest.strip_prefix(key) {
                    if !quote {
                        out.push_str(val);
                    } else if out.ends_with('"') && after.starts_with('"') {
                        out.push_str(&escape_in_quotes(val));
                    } else {
                        out.push_str(&quote_arg_if_needed(val));
                    }
                    rest = after;
                    continue 'outer;
                }
            }
        }
        let ch = rest.chars().next().unwrap_or_default();
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

/// 外部ランチャーテンプレートへ変数を展開する
pub fn expand_template(tpl: &str, g: &PcGame) -> String {
    // 作品 ID・種類は英数字だけのはず。それ以外の文字が入っていたら空にする（引数の差し込みを防ぐ）
    let id = if is_safe_product_id(&g.id) { g.id.as_str() } else { "" };
    let gt = if is_safe_product_id(&g.game_type) { g.game_type.as_str() } else { "" };
    expand_placeholders(
        tpl,
        &[
            ("{product_id}", id, true),
            ("{game_type}", gt, true),
            ("{exe}", &g.exe_path, true),
            ("{dir}", &g.install_dir, true),
            ("{args}", &g.launch_args, false),
        ],
    )
}

/// 公式スキーム URL を組み立てる
pub fn build_scheme_url(g: &PcGame) -> Result<String, String> {
    if let Some(u) = super::stores::launch_url(g) {
        return u;
    }
    if !is_safe_product_id(&g.id) {
        return Err("productId が不正なため公式スキームで起動できません".into());
    }
    let gt = match g.game_type.as_str() {
        "ACL" => "ACL",
        "GCL" => "GCL",
        _ => return Err("手動追加ゲームは公式スキーム起動に対応していません（直接 .exe 起動を選んでください）".into()),
    };
    Ok(format!("dmmgameplayer://play/{gt}/{}/cl/win", g.id))
}

fn shell_execute(verb: &str, file: &str, params: Option<&str>, dir: Option<&str>) -> Result<(), String> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let v = HSTRING::from(verb);
    let f = HSTRING::from(file);
    let p = params.map(HSTRING::from);
    let d = dir.map(HSTRING::from);
    unsafe {
        let h = ShellExecuteW(
            None,
            PCWSTR(v.as_ptr()),
            PCWSTR(f.as_ptr()),
            p.as_ref().map(|x| PCWSTR(x.as_ptr())).unwrap_or(PCWSTR::null()),
            d.as_ref().map(|x| PCWSTR(x.as_ptr())).unwrap_or(PCWSTR::null()),
            SW_SHOWNORMAL,
        );
        if (h.0 as isize) <= 32 {
            return Err(format!("起動に失敗しました（ShellExecute コード {}）", h.0 as isize));
        }
    }
    Ok(())
}

/// ゲームを設定された起動方式で起動する
pub fn launch_game(g: &PcGame, ext: &ExternalLauncherCfg) -> Result<String, String> {
    match g.launch_mode.as_str() {
        MODE_SCHEME => {
            let url = build_scheme_url(g)?;
            shell_execute("open", &url, None, None)?;
            Ok(format!("「{}」を公式スキームで起動しました", g.name))
        }
        MODE_DIRECT => {
            if g.exe_path.trim().is_empty() || !Path::new(&g.exe_path).is_file() {
                return Err(format!("実行ファイルが見つかりません：{}", g.exe_path));
            }
            let work_dir = if !g.install_dir.is_empty() && Path::new(&g.install_dir).is_dir() {
                Some(g.install_dir.as_str())
            } else {
                Path::new(&g.exe_path).parent().and_then(|p| p.to_str())
            };
            if g.run_as_admin {
                if g.launch_args.chars().any(char::is_control) {
                    return Err("起動引数に制御文字が含まれているため起動できません".into());
                }
                let params = (!g.launch_args.trim().is_empty()).then_some(g.launch_args.trim());
                shell_execute("runas", &g.exe_path, params, work_dir)?;
            } else {
                let mut cmd = Command::new(&g.exe_path);
                if let Some(wd) = work_dir {
                    cmd.current_dir(wd);
                }
                let args = split_args(&g.launch_args);
                if !args.is_empty() {
                    cmd.args(args);
                }
                cmd.spawn().map_err(|e| format!("起動に失敗しました：{e}"))?;
            }
            Ok(format!("「{}」を直接起動しました", g.name))
        }
        MODE_EXTERNAL => {
            if ext.exe_path.trim().is_empty() || !Path::new(&ext.exe_path).is_file() {
                return Err("外部ランチャーの実行ファイルが設定されていないか見つかりません（「⚙ 外部ランチャー設定」で指定してください）".into());
            }
            let tpl = if g.external_args.trim().is_empty() {
                ext.args_template.as_str()
            } else {
                g.external_args.as_str()
            };
            let expanded = expand_template(tpl, g);
            let work_dir = Path::new(&ext.exe_path).parent().and_then(|p| p.to_str());
            if g.run_as_admin {
                if expanded.chars().any(char::is_control) {
                    return Err("起動引数に制御文字が含まれているため起動できません".into());
                }
                let params = (!expanded.trim().is_empty()).then_some(expanded.trim());
                shell_execute("runas", &ext.exe_path, params, work_dir)?;
            } else {
                let mut cmd = Command::new(&ext.exe_path);
                if let Some(wd) = work_dir {
                    cmd.current_dir(wd);
                }
                let args = split_args(&expanded);
                if !args.is_empty() {
                    cmd.args(args);
                }
                cmd.spawn().map_err(|e| format!("外部ランチャーの起動に失敗しました：{e}"))?;
            }
            Ok(format!("「{}」を外部ランチャー経由で起動しました", g.name))
        }
        _ => Err("未対応の起動方式です".into()),
    }
}

/// 稼働中の PC ゲーム情報
#[derive(Clone, Debug)]
pub struct RunningPcGame {
    pub pid: u32,
    pub hwnd: isize,
    pub boosted: bool,
    pub pos_restored: bool,
}

/// 登録済み PC ゲームのうち、現在起動中のプロセスとメインウィンドウを検出する
pub fn scan_running_pc_games(games: &[PcGame], prev: &HashMap<String, RunningPcGame>) -> HashMap<String, RunningPcGame> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };

    // exe ファイル名（小文字）→ game_id リスト
    let mut by_exe: HashMap<String, Vec<&PcGame>> = HashMap::new();
    for g in games {
        if let Some(fn_low) = g.exe_file_name_lower() {
            by_exe.entry(fn_low).or_default().push(g);
        }
    }
    if by_exe.is_empty() {
        return HashMap::new();
    }

    // 同じ exe をいくつも動かすゲームがある（NW.js など）。全部集めてから、窓を持つものを選ぶ
    let mut matched: HashMap<String, Vec<u32>> = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return HashMap::new();
        };
        let mut pe = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut pe).is_ok() {
            loop {
                let len = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(pe.szExeFile.len());
                let name = String::from_utf16_lossy(&pe.szExeFile[..len]).to_ascii_lowercase();
                if let Some(cands) = by_exe.get(&name) {
                    if let Some(full) = process_image_path(pe.th32ProcessID) {
                        for g in cands {
                            if is_exe_of(&g.exe_path, &full, cands.len() == 1) {
                                matched.entry(g.id.clone()).or_default().push(pe.th32ProcessID);
                            }
                        }
                    } else {
                        matched.entry(cands[0].id.clone()).or_default().push(pe.th32ProcessID);
                    }
                }
                if Process32NextW(snap, &mut pe).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }

    let mut out = HashMap::new();
    for (id, pids) in matched {
        let before = prev.get(&id).filter(|r| pids.contains(&r.pid));
        let (pid, hwnd) = match before.filter(|r| r.hwnd != 0 && is_valid_window(r.hwnd)) {
            Some(r) => (r.pid, r.hwnd),
            None => pick_pid(before.map(|r| r.pid), &pids, find_main_window_for_pid),
        };
        let old = before.filter(|r| r.pid == pid);
        out.insert(
            id,
            RunningPcGame {
                pid,
                hwnd,
                boosted: old.map(|r| r.boosted).unwrap_or(false),
                pos_restored: old.map(|r| r.pos_restored).unwrap_or(false),
            },
        );
    }
    out
}

/// 窓を持つプロセスを選ぶ（前に選んだものを先に見る）。どれも窓が無ければ、前のもの・無ければ最初のもの
fn pick_pid(before: Option<u32>, pids: &[u32], window_of: impl Fn(u32) -> isize) -> (u32, isize) {
    before
        .into_iter()
        .chain(pids.iter().copied())
        .map(|p| (p, window_of(p)))
        .find(|x| x.1 != 0)
        .unwrap_or((before.or(pids.first().copied()).unwrap_or(0), 0))
}

/// 動いている exe（`full`）が、登録した exe か。「Game.exe」のようなよくある名前の別のソフトを、このゲームと取り違えない。
/// 登録した場所に exe が無いとき（更新でフォルダが変わったなど）は、同じ名前の登録が 1 本だけなら名前で決める
fn is_exe_of(registered: &str, full: &str, only: bool) -> bool {
    if registered.eq_ignore_ascii_case(full) {
        return true;
    }
    match (fs::canonicalize(registered), fs::canonicalize(full)) {
        // 同じ名前の本体が下のフォルダ（bin など）で動くゲームもある
        (Ok(a), Ok(b)) => a == b || (only && a.parent().is_some_and(|d| b.starts_with(d))),
        (Err(_), _) => only,
        _ => false,
    }
}

fn process_image_path(pid: u32) -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn is_valid_window(hwnd: isize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{IsWindow, IsWindowVisible};
    unsafe {
        let h = HWND(hwnd as _);
        IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool()
    }
}

pub fn find_main_window_for_pid(target_pid: u32) -> isize {
    use windows_core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClientRect, GetWindowThreadProcessId, IsWindowVisible,
    };

    struct Ctx {
        target_pid: u32,
        best_hwnd: isize,
        best_area: i64,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let ctx = &mut *(lp.0 as *mut Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == ctx.target_pid && IsWindowVisible(hwnd).as_bool() {
            let mut r = RECT::default();
            if GetClientRect(hwnd, &mut r).is_ok() {
                let w = (r.right - r.left) as i64;
                let h = (r.bottom - r.top) as i64;
                if w >= 200 && h >= 150 && w * h > ctx.best_area {
                    ctx.best_area = w * h;
                    ctx.best_hwnd = hwnd.0 as isize;
                }
            }
        }
        BOOL(1)
    }

    let mut ctx = Ctx { target_pid, best_hwnd: 0, best_area: 0 };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.best_hwnd
}

/// 対象プロセスの優先度を ABOVE_NORMAL に引き上げ、EcoQoS スロットリングを解除する
pub fn boost_process_priority(pid: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
        ABOVE_NORMAL_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
        PROCESS_SET_INFORMATION,
    };
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SET_INFORMATION, false, pid) else {
            return false;
        };
        let ok = SetPriorityClass(h, ABOVE_NORMAL_PRIORITY_CLASS).is_ok();
        let throttle = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        let _ = SetProcessInformation(
            h,
            ProcessPowerThrottling,
            &throttle as *const _ as *const _,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
        let _ = CloseHandle(h);
        ok
    }
}

pub fn focus_window(hwnd: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE};
    if hwnd == 0 {
        return;
    }
    unsafe {
        let h = HWND(hwnd as _);
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        let _ = SetForegroundWindow(h);
    }
}

pub fn capture_window_rect(hwnd: isize) -> Option<(i32, i32, u32, u32)> {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic};
    if hwnd == 0 {
        return None;
    }
    unsafe {
        let h = HWND(hwnd as _);
        if IsIconic(h).as_bool() {
            return None;
        }
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).ok()?;
        let w = (r.right - r.left).max(0) as u32;
        let h = (r.bottom - r.top).max(0) as u32;
        (w >= 240 && h >= 180).then_some((r.left, r.top, w, h))
    }
}

pub fn apply_window_rect(hwnd: isize, x: i32, y: i32, w: u32, h: u32) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};
    if hwnd == 0 || w < 240 || h < 180 {
        return false;
    }
    if !crate::winutil::is_pos_on_screen(x, y, w as i32, h as i32) {
        return false;
    }
    unsafe { SetWindowPos(HWND(hwnd as _), None, x, y, w as i32, h as i32, SWP_NOZORDER | SWP_NOACTIVATE).is_ok() }
}

pub fn close_window_gracefully(hwnd: isize) -> bool {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    if hwnd == 0 || !is_valid_window(hwnd) {
        return false;
    }
    unsafe { PostMessageW(Some(HWND(hwnd as _)), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok() }
}

pub fn terminate_process(pid: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) else {
            return false;
        };
        let ok = TerminateProcess(h, 0).is_ok();
        let _ = CloseHandle(h);
        ok
    }
}

/// PC ゲーム用デスクトップショートカット（`browser-game-launcher.exe --pc-game=<id>`）を作成する
pub fn create_pc_shortcut(g: &PcGame) -> Result<PathBuf, String> {
    use windows::core::{HSTRING, Interface};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
        CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, IShellLinkW, SHGetKnownFolderPath, ShellLink, KNOWN_FOLDER_FLAG,
    };

    let exe = std::env::current_exe().map_err(|e| format!("exe取得失敗: {e}"))?;
    let exe_str = exe.to_string_lossy().to_string();
    let icon_src = if !g.exe_path.is_empty() && Path::new(&g.exe_path).is_file() {
        g.exe_path.as_str()
    } else {
        exe_str.as_str()
    };
    let safe_name: String = g
        .name
        .chars()
        .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .take(80)
        .collect();
    let stem = safe_name.trim().trim_end_matches('.');
    let file_stem = if stem.is_empty() { g.id.as_str() } else { stem };

    unsafe {
        let com_init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let res = (|| -> Result<PathBuf, String> {
            let desk_pwstr = SHGetKnownFolderPath(&FOLDERID_Desktop, KNOWN_FOLDER_FLAG(0), None)
                .map_err(|e| format!("デスクトップ取得失敗: {e}"))?;
            let desk_res = desk_pwstr.to_string().map_err(|e| format!("パス変換失敗: {e}"));
            CoTaskMemFree(Some(desk_pwstr.0 as *const core::ffi::c_void));
            let desk_str = desk_res?;

            let lnk_path = PathBuf::from(desk_str).join(format!("{file_stem}.lnk"));
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_ALL)
                .map_err(|e| format!("IShellLinkW作成失敗: {e}"))?;
            link.SetPath(&HSTRING::from(&exe_str)).map_err(|e| format!("SetPath失敗: {e}"))?;
            link.SetArguments(&HSTRING::from(format!("--pc-game={}", g.id)))
                .map_err(|e| format!("SetArguments失敗: {e}"))?;
            link.SetDescription(&HSTRING::from(format!("{file_stem} - ブラゲランチャー")))
                .map_err(|e| format!("SetDescription失敗: {e}"))?;
            link.SetIconLocation(&HSTRING::from(icon_src), 0)
                .map_err(|e| format!("SetIconLocation失敗: {e}"))?;
            let pf: IPersistFile = link.cast().map_err(|e| format!("IPersistFile失敗: {e}"))?;
            pf.Save(&HSTRING::from(lnk_path.to_string_lossy().as_ref()), true)
                .map_err(|e| format!("Save失敗: {e}"))?;
            Ok(lnk_path)
        })();
        if com_init {
            CoUninitialize();
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_process_that_has_a_window() {
        let win = |p: u32| if p == 30 { 777 } else { 0 };
        assert_eq!(pick_pid(None, &[10, 20, 30], win), (30, 777));
        assert_eq!(pick_pid(Some(20), &[10, 20], win), (20, 0));
        assert_eq!(pick_pid(None, &[10, 20], win), (10, 0));
    }

    #[test]
    fn uninstalled_games_lose_the_mark() {
        let d = crate::test_util::TestTempDir::new("pc_gone");
        let here = d.to_string_lossy().into_owned();
        let mk = |id: &str, kind: &str, dir: &str| PcGame::new_detected(id.into(), kind.into(), dir.into(), String::new(), String::new(), true);
        let mut s = PcStore {
            games: vec![mk("steam_1", "STEAM", &here), mk("steam_2", "STEAM", &here), mk("a", "GCL", "Z:/no/such/dir"), mk("b", "GCL", &here), mk("c", "CUSTOM", "")],
            ..Default::default()
        };
        assert_eq!(s.refresh_installed(&[mk("steam_1", "STEAM", &here)]), 2);
        let on: Vec<&str> = s.games.iter().filter(|g| g.installed).map(|g| g.id.as_str()).collect();
        assert_eq!(on, ["steam_1", "b", "c"]);
        assert_eq!(s.refresh_installed(&[mk("steam_1", "STEAM", &here)]), 0);
    }

    #[test]
    fn same_exe_name_elsewhere_is_not_the_game() {
        let d = crate::test_util::TestTempDir::new("pc_exe");
        let put = |p: &str| {
            let f = d.join(p);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(&f, b"x").unwrap();
            f.to_string_lossy().into_owned()
        };
        let (mine, inner, other) = (put("a/Game.exe"), put("a/bin/Game.exe"), put("b/Game.exe"));
        assert!(is_exe_of(&mine, &mine.to_uppercase(), true));
        assert!(is_exe_of(&mine, &inner, true));
        assert!(!is_exe_of(&mine, &other, true));
        assert!(!is_exe_of(&mine, &other, false));
        // 登録した場所に無くなっていたら、1 本だけのときは名前で決める
        let gone = d.join("old/Game.exe").to_string_lossy().into_owned();
        assert!(is_exe_of(&gone, &other, true));
        assert!(!is_exe_of(&gone, &other, false));
    }

    #[test]
    fn split_args_windows_rules() {
        // 末尾が \ のフォルダ（ドライブ直下など）でも引用符が閉じる
        assert_eq!(split_args(r#"--dir "D:\\" --x"#), vec!["--dir", r"D:\", "--x"]);
        // 空の値は空の引数として残る
        assert_eq!(split_args(r#"--exe "" --x"#), vec!["--exe", "", "--x"]);
        // 引用符の中の \" は引用符そのもの
        assert_eq!(split_args(r#""a \"b\" c""#), vec![r#"a "b" c"#]);
        // 普通のパスの \ はそのまま
        assert_eq!(split_args(r"C:\a\b.exe -x"), vec![r"C:\a\b.exe", "-x"]);
    }

    #[test]
    fn expand_template_does_not_inject_args() {
        let mut g = PcGame::new_detected("x".into(), "GCL".into(), String::new(), String::new(), String::new(), true);
        g.id = "abc --evil".into();
        g.install_dir = r#"C:\a" --evil "b"#.into();
        g.exe_path = "{dir}".into();
        g.launch_args = String::new();
        let e = expand_template("--id {product_id} --exe {exe} --dir {dir}", &g);
        let a = split_args(&e);
        assert_eq!(a.len(), 6, "{a:?}");
        assert_eq!(a[1], "");
        assert_eq!(a[3], "{dir}");
        assert!(!a.iter().any(|x| x == "--evil"));
    }

    #[test]
    fn expand_template_root_dir_and_empty_exe() {
        let mut g = PcGame::new_detected(
            "game".into(),
            "MANUAL".into(),
            r"D:\".into(),
            String::new(),
            "1.0".into(),
            true,
        );
        g.launch_args = String::new();
        let e = expand_template(r#"--exe {exe} --dir "{dir}" --last"#, &g);
        assert_eq!(split_args(&e), vec!["--exe", "", "--dir", r"D:\", "--last"]);
        let e = expand_template("--dir {dir} --last", &g);
        assert_eq!(split_args(&e), vec!["--dir", r"D:\", "--last"]);
        g.install_dir = r"D:\My Games\".into();
        let e = expand_template("--dir {dir} --last", &g);
        assert_eq!(split_args(&e), vec!["--dir", r"D:\My Games\", "--last"]);
    }

    #[test]
    fn official_titles_replace_only_auto_names() {
        let mut a = PcGame::new_detected("aigis_exe".into(), "GCL".into(), String::new(), r"C:\dmm\aigis_exe\Aigis.exe".into(), String::new(), true);
        let mut b = PcGame::new_detected("gakumas".into(), "GCL".into(), String::new(), String::new(), String::new(), true);
        b.name = "学マス（メイン）".into();
        let c = PcGame::new_detected("tskx".into(), "ACL".into(), String::new(), String::new(), String::new(), false);
        assert_eq!(a.name, "Aigis");
        assert!(name_is_auto(&a) && !name_is_auto(&b) && name_is_auto(&c));
        a.game_type = "GCL".into();
        let mut st = PcStore::load(Path::new("Z:\\no_such_dir_for_test"));
        st.games = vec![a, b, c];
        assert_eq!(st.auto_named_targets().len(), 2);
        let n = st.apply_official_titles(&[
            ("aigis_exe".into(), "千年戦争アイギス".into()),
            ("gakumas".into(), "学園アイドルマスター".into()),
            ("tskx".into(), "ティンクルスターナイツX".into()),
        ]);
        assert_eq!(n, 2);
        assert_eq!(st.games[0].name, "千年戦争アイギス");
        assert_eq!(st.games[1].name, "学マス（メイン）");
        assert_eq!(st.games[2].name, "ティンクルスターナイツX");
        assert!(st.auto_named_targets().is_empty());
    }

    /// 実機の確認（手で走らせる）：本物の pc_games.json から1本を公式スキームで起動し、
    /// その exe のプロセスが 45 秒以内に立ち上がるかを見る。立ち上がったら閉じる。
    /// 例：$env:PC_GAMES_DIR="$env:LOCALAPPDATA\BrowserGameLauncher"; $env:PC_GAME_ID="aigis_exe"
    ///     cargo test --release live_scheme_launch -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_scheme_launch() {
        let dir = std::env::var("PC_GAMES_DIR").expect("PC_GAMES_DIR");
        let id = std::env::var("PC_GAME_ID").expect("PC_GAME_ID");
        let store = PcStore::load(std::path::Path::new(&dir));
        let mut g = store.games.iter().find(|g| g.id == id).expect("game not found").clone();
        g.launch_mode = MODE_SCHEME.to_string();
        let exe = std::path::Path::new(&g.exe_path).file_name().unwrap().to_string_lossy().to_string();
        let msg = launch_game(&g, &ExternalLauncherCfg::default()).expect("launch_game failed");
        println!("{msg} / url = {}", build_scheme_url(&g).unwrap());
        let t = std::time::Instant::now();
        loop {
            let out = std::process::Command::new("tasklist")
                .args(["/FI", &format!("IMAGENAME eq {exe}"), "/NH"])
                .output()
                .unwrap();
            if String::from_utf8_lossy(&out.stdout).to_lowercase().contains(&exe.to_lowercase()) {
                println!("{exe} が {:.1} 秒で起動", t.elapsed().as_secs_f32());
                let _ = std::process::Command::new("taskkill").args(["/IM", &exe]).output();
                return;
            }
            assert!(t.elapsed().as_secs() < 45, "{exe} が 45 秒以内に起動しなかった");
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }

    #[test]
    fn parse_dmm_cnf_detects_acl_gcl_and_filters_crash_handlers() {
        let tmp = crate::test_util::TestTempDir::new("dmm_gd_pc_scan");
        let g1 = tmp.join("mist");
        fs::create_dir_all(&g1).unwrap();
        fs::write(g1.join("UnityCrashHandler64.exe"), b"1234567890").unwrap();
        fs::write(g1.join("MistX.exe"), b"1234").unwrap();
        let cnf = json!({
            "contents": [
                {
                    "productId": "misttraingirlsx",
                    "gameType": "ACL",
                    "detail": { "installed": true, "version": "6.1.1", "path": g1.to_string_lossy() }
                },
                {
                    "productId": "uninstalled_game",
                    "gameType": "GCL",
                    "detail": { "installed": true, "version": "1.0", "path": tmp.join("missing").to_string_lossy() }
                },
                {
                    "productId": "../evil",
                    "gameType": "GCL",
                    "detail": { "installed": true, "path": g1.to_string_lossy() }
                }
            ]
        });
        let games = parse_dmm_cnf_str(&cnf.to_string());
        assert_eq!(games.len(), 2);
        assert_eq!(games[0].id, "misttraingirlsx");
        assert_eq!(games[0].game_type, "ACL");
        assert!(games[0].installed);
        assert!(games[0].exe_path.ends_with("MistX.exe"));
        assert_eq!(games[0].name, "MistX");
        assert!(!games[0].priority_boost);
        assert_eq!(games[1].id, "uninstalled_game");
        assert!(!games[1].installed);
    }

    #[test]
    fn template_expansion_and_arg_splitting() {
        let mut g = PcGame::new_detected(
            "gakumas".into(),
            "GCL".into(),
            r"C:\My Games\gakumas".into(),
            r"C:\My Games\gakumas\gakumas.exe".into(),
            "1.0".into(),
            true,
        );
        g.launch_args = r#"-screen-width 1920 -label "My Game""#.into();
        let expanded = expand_template("--id {product_id} --type {game_type} --exe {exe} --dir \"{dir}\" {args}", &g);
        assert_eq!(
            split_args(&expanded),
            vec![
                "--id",
                "gakumas",
                "--type",
                "GCL",
                "--exe",
                r"C:\My Games\gakumas\gakumas.exe",
                "--dir",
                r"C:\My Games\gakumas",
                "-screen-width",
                "1920",
                "-label",
                "My Game",
            ]
        );
    }

    #[test]
    fn rescan_preserves_user_customizations_and_playtime() {
        let mut store = PcStore::default();
        let mut g = PcGame::new_detected("aigisr_exe".into(), "ACL".into(), "C:\\old".into(), "C:\\old\\Aigis_r.exe".into(), "0.1".into(), true);
        g.favorite = true;
        g.name = "お気に入りアイギス".into();
        g.launch_args = "-popupwindow".into();
        g.add_play_secs(120, "2026-12-10", 1_796_800_000);
        store.games.push(g);

        let detected = vec![
            PcGame::new_detected("aigisr_exe".into(), "ACL".into(), "C:\\new".into(), "C:\\new\\Aigis_r.exe".into(), "0.2".into(), true),
            PcGame::new_detected("gakumas".into(), "GCL".into(), "C:\\g".into(), "C:\\g\\gakumas.exe".into(), "1.0".into(), true),
        ];
        let (added, updated) = store.merge_detected(detected);
        assert_eq!((added, updated), (1, 1));
        assert_eq!(store.games[0].name, "お気に入りアイギス");
        assert!(store.games[0].favorite);
        assert_eq!(store.games[0].launch_args, "-popupwindow");
        assert_eq!(store.games[0].play_secs_total, 120);
        assert_eq!(store.games[0].version, "0.2");
    }

    #[test]
    fn removed_games_do_not_come_back_at_startup() {
        let steam = |n: u32| PcGame::new_detected(format!("steam_{n}"), "STEAM".into(), "C:\\s".into(), String::new(), String::new(), true);
        let tmp = crate::test_util::TestTempDir::new("dmm_gd_pc_removed");
        let mut s = PcStore::default();
        s.games = vec![steam(1), steam(2)];
        s.remove_game("steam_1");
        s.save(&tmp);
        let mut s = PcStore::load(&tmp);
        assert_eq!(s.removed_ids, vec!["steam_1".to_string()]);
        assert_eq!(s.merge_auto(vec![steam(1), steam(2), steam(3)]), (1, 0), "消した 1 は戻らず、新しい 3 だけ足す");
        assert!(!s.games.iter().any(|g| g.id == "steam_1"));
        // 手で足したゲームは自動検出の対象ではないので覚えない
        s.games.push(PcGame::new_detected("mine".into(), "CUSTOM".into(), String::new(), String::new(), String::new(), true));
        s.remove_game("mine");
        assert_eq!(s.removed_ids.len(), 1);
    }

    #[test]
    fn scheme_url_validation_blocks_injection() {
        let ok = PcGame::new_detected("aigisr_exe".into(), "ACL".into(), "".into(), "".into(), "".into(), true);
        assert_eq!(build_scheme_url(&ok).unwrap(), "dmmgameplayer://play/ACL/aigisr_exe/cl/win");
        let bad = PcGame::new_detected("aigis&cmd=calc".into(), "ACL".into(), "".into(), "".into(), "".into(), true);
        assert!(build_scheme_url(&bad).is_err());
        let custom = PcGame::new_detected("mygame".into(), "CUSTOM".into(), "".into(), "".into(), "".into(), true);
        assert!(build_scheme_url(&custom).is_err());
    }

    #[test]
    fn store_roundtrip_and_groups() {
        let tmp = crate::test_util::TestTempDir::new("dmm_gd_pc_store");
        let mut s = PcStore::default();
        s.games.push(PcGame::new_detected("gakumas".into(), "GCL".into(), "C:\\g".into(), "C:\\g\\gakumas.exe".into(), "1.0".into(), true));
        s.groups.push(PcGroup { name: "日課PC".into(), ids: vec!["gakumas".into()], delay_ms: 2500 });
        s.external = ExternalLauncherCfg { exe_path: "C:\\tool\\launcher.exe".into(), args_template: "--run {product_id}".into() };
        s.save(&tmp);

        let loaded = PcStore::load(&tmp);
        assert_eq!(loaded.games.len(), 1);
        assert_eq!(loaded.groups.len(), 1);
        assert_eq!(loaded.groups[0].delay_ms, 2500);
        assert_eq!(loaded.external.args_template, "--run {product_id}");
    }

    #[test]
    fn steam_and_epic_types_survive_json_roundtrip_and_heal() {
        let sg = PcGame::new_detected("steam_440".into(), "STEAM".into(), "C:\\Steam".into(), String::new(), String::new(), true);
        let parsed = PcGame::from_json(&sg.to_json()).unwrap();
        assert_eq!(parsed.game_type, "STEAM");

        let mut broken = sg.to_json();
        broken["game_type"] = json!("CUSTOM");
        let healed = PcGame::from_json(&broken).unwrap();
        assert_eq!(healed.game_type, "STEAM");

        let eg = PcGame::new_detected("epic_Sugar".into(), "EPIC".into(), "C:\\Epic".into(), String::new(), String::new(), true);
        let parsed_e = PcGame::from_json(&eg.to_json()).unwrap();
        assert_eq!(parsed_e.game_type, "EPIC");
    }
}
