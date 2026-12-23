//! v1.3.0 専ブラ機能のデータと計算（画面は native_ui/side_panel.rs）。
//!
//! - #23 通知のおやすみ：録画・リプレイ待機中（と手動のおやすみ）はトースト・通知音・枠の点滅を出さない
//! - #19 タイマーの 1 分前通知、#20 スタミナ全回復の逆算、#21 曜日別のデイリー／ウィークリー、#15 周回と CSV
//! - #27 同期フォルダ（OneDrive など）へ設定とメモだけを写す（ログイン情報は写さない）
//! - #3 DoH はアプリでは切り替えない：WebView2 は起動引数・Local State の DoH 指定を使わず、Windows の DNS 設定に従う
//!   （2026-11-30 netlog で確認：指定なしでも dns.google の DoH を自動で使い、Cloudflare を指定しても変わらなかった）
//!
//! データは sidekit.json（書き込みは bg_worker）。ゲームには一切触らない

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

// ---- 設定（settings.json の "v13"） ----

#[derive(Clone, Debug, PartialEq)]
pub struct KitConfig {
    /// 録画・リプレイ待機中は通知を出さない
    pub dnd_rec: bool,
    /// 手動のおやすみ（通知をすべて止める）
    pub dnd_manual: bool,
    /// タイマーの 1 分前にも知らせる
    pub pre_notify: bool,
    /// 窓の縦横比をゲームに合わせて固定する
    pub aspect_lock: bool,
    /// 同期フォルダ（空なら写さない）
    pub mirror_dir: String,
    pub panel_open: bool,
    /// サイドパネルの位置と大きさ（物理 px）
    pub panel_bounds: Option<[i32; 4]>,
    /// v1.6.0（⑧）ゲームのデイリーを全部済ませたら、次の未消化のゲームへ切り替える
    pub tour: bool,
}

impl Default for KitConfig {
    fn default() -> Self {
        KitConfig {
            dnd_rec: true,
            dnd_manual: false,
            pre_notify: true,
            aspect_lock: false,
            mirror_dir: String::new(),
            panel_open: false,
            panel_bounds: None,
            tour: false,
        }
    }
}

fn b(v: &Value, k: &str, d: bool) -> bool {
    v[k].as_bool().unwrap_or(d)
}

impl KitConfig {
    pub fn from_json(v: &Value) -> Self {
        let d = KitConfig::default();
        let s = |k: &str| v[k].as_str().unwrap_or("").trim().to_string();
        let bounds = v["panel_bounds"].as_array().filter(|a| a.len() == 4).and_then(|a| {
            let n: Vec<i32> = a.iter().filter_map(|x| x.as_i64().map(|n| n as i32)).collect();
            (n.len() == 4 && n[2] >= 200 && n[3] >= 200).then(|| [n[0], n[1], n[2], n[3]])
        });
        KitConfig {
            dnd_rec: b(v, "dnd_rec", d.dnd_rec),
            dnd_manual: b(v, "dnd_manual", d.dnd_manual),
            pre_notify: b(v, "pre_notify", d.pre_notify),
            aspect_lock: b(v, "aspect_lock", d.aspect_lock),
            mirror_dir: s("mirror_dir"),
            panel_open: b(v, "panel_open", d.panel_open),
            panel_bounds: bounds,
            tour: b(v, "tour", d.tour),
        }
    }

    pub fn to_value(&self) -> Value {
        json!({
            "dnd_rec": self.dnd_rec,
            "dnd_manual": self.dnd_manual,
            "pre_notify": self.pre_notify,
            "aspect_lock": self.aspect_lock,
            "mirror_dir": self.mirror_dir,
            "panel_open": self.panel_open,
            "panel_bounds": self.panel_bounds,
            "tour": self.tour,
        })
    }

}

// ---- #23 通知のおやすみ ----

static REC: AtomicBool = AtomicBool::new(false);
static DND_REC: AtomicBool = AtomicBool::new(true);
static MANUAL: AtomicBool = AtomicBool::new(false);

pub fn apply_cfg(c: &KitConfig) {
    DND_REC.store(c.dnd_rec, Ordering::Relaxed);
    MANUAL.store(c.dnd_manual, Ordering::Relaxed);
}

/// 録画・リプレイ待機・個別録画のどれかが動いているか（main が状態の変化ごとに知らせる）
pub fn set_recording(on: bool) {
    REC.store(on, Ordering::Relaxed);
}

/// 今はトースト・通知音・点滅を出さないか
pub fn quiet() -> bool {
    MANUAL.load(Ordering::Relaxed) || (DND_REC.load(Ordering::Relaxed) && REC.load(Ordering::Relaxed))
}

// ---- #9 全体管理ビューのタイルを 3 秒赤くする ----

static FLASH: std::sync::Mutex<Vec<(usize, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());
const FLASH_FOR: std::time::Duration = std::time::Duration::from_secs(3);

pub fn flash(sid: usize) {
    if quiet() {
        return;
    }
    if let Ok(mut g) = FLASH.lock() {
        g.retain(|(s, _)| *s != sid);
        g.push((sid, std::time::Instant::now()));
    }
}

pub fn flashing(sid: usize) -> bool {
    FLASH.lock().map(|g| g.iter().any(|(s, t)| *s == sid && t.elapsed() < FLASH_FOR)).unwrap_or(false)
}

/// 赤い枠を消す時が来たものがあれば true（タイルを描き直す合図）
pub fn flash_ended() -> bool {
    let Ok(mut g) = FLASH.lock() else { return false };
    let before = g.len();
    g.retain(|(_, t)| t.elapsed() < FLASH_FOR);
    g.len() != before
}

// ---- 時刻 ----

pub struct Local {
    pub unix: i64,
    /// 0 = 日曜
    pub dow: u8,
    /// 0 時からの秒
    pub secs: u32,
}

pub fn local_now() -> Local {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    Local {
        unix: crate::timer::now_unix_i64(),
        dow: t.wDayOfWeek as u8,
        secs: t.wHour as u32 * 3600 + t.wMinute as u32 * 60 + t.wSecond as u32,
    }
}

/// 「あと 1時間05分」「あと 3分20秒」
pub fn left_text(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 3600 {
        format!("{}時間{:02}分", s / 3600, (s % 3600) / 60)
    } else {
        format!("{}分{:02}秒", s / 60, s % 60)
    }
}

// ---- #21 デイリー／ウィークリー ----

#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub id: u64,
    pub text: String,
    pub weekly: bool,
    /// 出す曜日（bit0 = 日曜 … bit6 = 土曜）。デイリーだけ
    pub days: u8,
    /// リセット時刻（0 / 4 / 5 時など）
    pub reset_h: u8,
    /// ウィークリーのリセット曜日（0 = 日曜）
    pub reset_dow: u8,
    pub done_at: i64,
    /// v1.6.0（⑧）どのゲームのやることか（空 = 共通）
    pub game: String,
    pub game_name: String,
}

impl Check {
    /// 最後のリセットから何秒たったか
    pub fn since_reset(&self, l: &Local) -> i64 {
        let now = l.secs as i64;
        let rh = self.reset_h as i64 * 3600;
        if self.weekly {
            (l.dow as i64 * 86400 + now - (self.reset_dow as i64 * 86400 + rh)).rem_euclid(7 * 86400)
        } else {
            (now - rh).rem_euclid(86400)
        }
    }

    pub fn done(&self, l: &Local) -> bool {
        self.done_at > 0 && self.done_at >= l.unix - self.since_reset(l)
    }

    /// 今日（リセット時刻で区切った「ゲームの日」）に出すか
    pub fn shown(&self, l: &Local) -> bool {
        if self.weekly {
            return true;
        }
        let gd = if (l.secs as i64) < self.reset_h as i64 * 3600 { (l.dow + 6) % 7 } else { l.dow };
        self.days & (1 << gd) != 0
    }

    fn to_json(&self, l: &Local) -> Value {
        json!({ "id": self.id, "text": self.text, "weekly": self.weekly, "days": self.days, "reset_h": self.reset_h,
                "reset_dow": self.reset_dow, "done_at": self.done_at, "done": self.done(l), "shown": self.shown(l),
                "game": self.game, "game_name": self.game_name })
    }

    fn from_json(v: &Value) -> Option<Self> {
        Some(Check {
            id: v["id"].as_u64()?,
            text: v["text"].as_str().unwrap_or("").to_string(),
            weekly: v["weekly"].as_bool().unwrap_or(false),
            days: v["days"].as_u64().unwrap_or(0x7F) as u8 & 0x7F,
            reset_h: v["reset_h"].as_u64().unwrap_or(4).min(23) as u8,
            reset_dow: v["reset_dow"].as_u64().unwrap_or(1).min(6) as u8,
            done_at: v["done_at"].as_i64().unwrap_or(0),
            game: v["game"].as_str().unwrap_or("").to_string(),
            game_name: v["game_name"].as_str().unwrap_or("").to_string(),
        })
    }
}

// ---- #20 スタミナ ----

#[derive(Clone, Debug, PartialEq)]
pub struct Stamina {
    pub game: String,
    pub cur: u32,
    pub max: u32,
    /// 1 回復する秒数
    pub per_secs: u32,
    pub set_at: i64,
}

impl Stamina {
    pub fn now_value(&self, now: i64) -> u32 {
        if self.per_secs == 0 {
            return self.cur;
        }
        let gained = ((now - self.set_at).max(0) / self.per_secs as i64) as u32;
        (self.cur.saturating_add(gained)).min(self.max.max(self.cur))
    }

    /// 全回復する時刻（もう満タンなら今）
    pub fn full_at(&self) -> i64 {
        self.set_at + self.max.saturating_sub(self.cur) as i64 * self.per_secs as i64
    }
}

/// 「3」→ 180 秒、「2:30」→ 150 秒（小数の読み取りは使わない）
pub fn parse_min_sec(s: &str) -> Option<u32> {
    let s = s.trim();
    let (m, sec) = match s.split_once(':') {
        Some((a, b)) => (a.trim().parse::<u32>().ok()?, b.trim().parse::<u32>().ok()?.min(59)),
        None => (s.parse::<u32>().ok()?, 0),
    };
    let t = m.checked_mul(60)?.checked_add(sec)?;
    (t > 0).then_some(t)
}

// ---- #15 周回 ----

#[derive(Clone, Debug, PartialEq)]
pub struct Lap {
    pub game: String,
    pub count: u32,
    pub day: String,
    pub today: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameMemo {
    pub game: String,
    pub text: String,
    pub overlay: bool,
}

// ---- まとめ ----

#[derive(Default)]
pub struct KitData {
    pub checks: Vec<Check>,
    pub stamina: Vec<Stamina>,
    pub laps: Vec<Lap>,
    /// v1.4.0（A-04）イベント終了・メンテの予定（ゲームをまたいで近い順に出す）
    pub events: Vec<EventItem>,
    pub memos: Vec<GameMemo>,
    /// v1.4.0（C-02）開いている集計（ゲームキー, 中身）
    stats: Option<(String, Value)>,
    next_id: u64,
    /// 1 分前通知を出したタイマー（起動中だけ覚える）
    pre_done: HashSet<u64>,
    watch: crate::shared_save::Watch,
}

// ---- v1.4.0（A-04）イベント・メンテの予定 ----

#[derive(Clone, Debug, PartialEq)]
pub struct EventItem {
    pub id: u64,
    pub game: String,
    pub game_name: String,
    pub title: String,
    /// 0 = イベント終了、1 = メンテ開始、2 = メンテ終了
    pub kind: u8,
    pub at: i64,
    /// 知らせ済み（1 = 24 時間前、2 = 1 時間前、4 = その時刻）
    pub notified: u8,
}

pub const EVENT_KINDS: [&str; 3] = ["イベント終了", "メンテ開始", "メンテ終了"];

/// 年・月・日の n 日後の（月, 日）
pub fn month_day_after(y: i64, m: u32, d: u32, n: i64) -> (u32, u32) {
    let z = days_from_civil(y, m, d) + n + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let dd = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let mm = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (mm, dd)
}

/// 1970-01-01 からの日数（年・月・日から）
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// 「12/10 15:00」「2026/12/10」「12-10 4:00」「15:00」を、今（年・月・日・0 時からの秒・unix）から見た unix 時刻へ。
/// 年が無ければ今年（過ぎていれば来年）、日付が無ければ今日（過ぎていれば明日）。時刻が無ければ 23:59
pub fn parse_when(text: &str, now: (i64, u32, u32, u32, i64)) -> Option<i64> {
    let (ny, nm, nd, nsecs, nunix) = now;
    let t = text.trim().replace(['／', '-', '.'], "/").replace('：', ":");
    let mut date: Option<(Option<i64>, u32, u32)> = None;
    let mut hm: Option<(u32, u32)> = None;
    for part in t.split_whitespace() {
        if part.contains(':') {
            let mut it = part.split(':');
            let h: u32 = it.next()?.parse().ok()?;
            let m: u32 = it.next().unwrap_or("0").parse().ok()?;
            if h > 24 || m > 59 {
                return None;
            }
            hm = Some((h, m));
        } else if part.contains('/') {
            let n: Vec<u32> = part.split('/').map(|x| x.parse().ok()).collect::<Option<Vec<u32>>>()?;
            date = Some(match n.as_slice() {
                [m, d] => (None, *m, *d),
                [y, m, d] => (Some(*y as i64), *m, *d),
                _ => return None,
            });
        } else {
            return None;
        }
    }
    if date.is_none() && hm.is_none() {
        return None;
    }
    let (h, mi) = hm.unwrap_or((23, 59));
    let secs = (h * 3600 + mi * 60) as i64;
    let today = days_from_civil(ny, nm, nd);
    let target_day = match date {
        Some((y, m, d)) => {
            if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
                return None;
            }
            match y {
                Some(y) => days_from_civil(y, m, d),
                None => {
                    let this = days_from_civil(ny, m, d);
                    // 1 日以上前なら来年のこと
                    if this < today - 1 { days_from_civil(ny + 1, m, d) } else { this }
                }
            }
        }
        None => {
            if secs <= nsecs as i64 { today + 1 } else { today }
        }
    };
    Some(nunix + (target_day - today) * 86400 + secs - nsecs as i64)
}

fn local_ymd() -> (i64, u32, u32, u32, i64) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (t.wYear as i64, t.wMonth as u32, t.wDay as u32, t.wHour as u32 * 3600 + t.wMinute as u32 * 60 + t.wSecond as u32, crate::timer::now_unix_i64())
}

// ---- v1.5.0（C-05）戦果まとめカードの文 ----

/// 周回の集計から、カードに載せる行（周回・1 周の時間・ドロップの上位 3 つ）
pub fn card_lines(stats: &Value, play_today_secs: u64) -> Vec<String> {
    let mut out = Vec::new();
    out.push(format!("周回：今日 {} 周（合計 {} 周）", stats["today"], stats["total"]));
    let avg = stats["avg_secs"].as_i64().unwrap_or(0);
    if avg > 0 {
        out.push(format!("1 周 {}分{:02}秒・1 時間に約 {} 周", avg / 60, avg % 60, stats["per_hour"]));
    }
    if play_today_secs > 0 {
        out.push(format!("今日のプレイ時間：{}時間{:02}分", play_today_secs / 3600, (play_today_secs % 3600) / 60));
    }
    for d in stats["drops"].as_array().cloned().unwrap_or_default().iter().take(3) {
        out.push(format!("ドロップ：{} × {}（{}%）", d["note"].as_str().unwrap_or(""), d["n"], d["rate"]));
    }
    out
}

// ---- v1.4.0（C-02）周回 CSV の集計 ----

/// 「2026-12-05 10:00:00」→ その日の 0 時からの通算秒（日付の比較と差だけに使う）
fn stamp_secs(s: &str) -> Option<i64> {
    let s = s.trim();
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let m: u32 = s.get(5..7)?.parse().ok()?;
    let d: u32 = s.get(8..10)?.parse().ok()?;
    let hh: i64 = s.get(11..13)?.parse().ok()?;
    let mm: i64 = s.get(14..16)?.parse().ok()?;
    let ss: i64 = s.get(17..19).and_then(|x| x.parse().ok()).unwrap_or(0);
    Some(days_from_civil(y, m, d) * 86400 + hh * 3600 + mm * 60 + ss)
}

/// CSV の 1 行を項目に分ける（"…" で囲んだ項目の中のカンマ・"" に対応）
fn csv_fields(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut q = false;
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' if q && it.peek() == Some(&'"') => {
                cur.push('"');
                it.next();
            }
            '"' => q = !q,
            ',' if !q => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// 周回の記録（CSV）から：合計・今日の周回、1 周の時間（30 分以上あいたら別の回として数えない）・1 時間の周回、
/// ドロップメモごとの回数と率・1 時間あたりの見込み、直近 7 日の周回
pub fn lap_stats(csv_text: &str, today: &str) -> Value {
    let mut laps: Vec<i64> = Vec::new();
    let mut lap_days: Vec<String> = Vec::new();
    let mut today_laps = 0u64;
    let mut notes: Vec<(String, u64)> = Vec::new();
    let mut per_day: Vec<(String, u64)> = Vec::new();
    for line in csv_text.lines().skip(1) {
        let f = csv_fields(line.trim_end_matches('\r'));
        if f.len() < 5 {
            continue;
        }
        let Some(t) = stamp_secs(&f[0]) else { continue };
        let day: String = f[0].chars().take(10).collect();
        match f[2].as_str() {
            "周回" => {
                laps.push(t);
                lap_days.push(day.clone());
                if day == today {
                    today_laps += 1;
                }
                match per_day.iter_mut().find(|(d, _)| *d == day) {
                    Some(x) => x.1 += 1,
                    None => per_day.push((day, 1)),
                }
            }
            // 「−1」で取り消した分：最後の 1 周を無かったことにする
            "取消" => {
                laps.pop();
                if let Some(day) = lap_days.pop() {
                    if day == today {
                        today_laps -= 1;
                    }
                    if let Some(x) = per_day.iter_mut().find(|(d, _)| *d == day) {
                        x.1 -= 1;
                    }
                }
            }
            "メモ" => {
                let n = f[4].trim().to_string();
                if !n.is_empty() {
                    match notes.iter_mut().find(|(k, _)| *k == n) {
                        Some(x) => x.1 += 1,
                        None => notes.push((n, 1)),
                    }
                }
            }
            _ => {}
        }
    }
    laps.ssort();
    let gaps: Vec<i64> = laps.windows(2).map(|w| w[1] - w[0]).filter(|g| *g > 0 && *g <= 1800).collect();
    let avg = if gaps.is_empty() { 0 } else { gaps.iter().sum::<i64>() / gaps.len() as i64 };
    let per_hour = if avg > 0 { 3600.0 / avg as f64 } else { 0.0 };
    let total = laps.len() as u64;
    notes.ssort_by_key(|x| std::cmp::Reverse(x.1));
    per_day.ssort();
    let last7: Vec<Value> = per_day.iter().rev().take(7).rev().map(|(d, n)| json!({ "day": d, "n": n })).collect();
    json!({
        "total": total,
        "today": today_laps,
        "avg_secs": avg,
        "per_hour": (per_hour * 10.0).round() / 10.0,
        "drops": notes.iter().take(8).map(|(k, n)| {
            let rate = if total > 0 { *n as f64 / total as f64 } else { 0.0 };
            json!({ "note": k, "n": n, "rate": (rate * 1000.0).round() / 10.0, "per_hour": (rate * per_hour * 100.0).round() / 100.0 })
        }).collect::<Vec<_>>(),
        "days": last7,
    })
}

/// パネルの操作の結果、main にしてほしいこと
pub enum Effect {
    None,
    /// タイマーを足す（名前・何秒後・ゲームキー）
    Timer(String, i64, String),
    /// フォルダを開く
    Open(PathBuf),
    /// 知らせだけ出す
    Notice(String),
    /// v1.6.0（⑧）このゲームのデイリーが全部済んだ（巡回の合図）
    GameDone(String),
}

fn safe(k: &str) -> String {
    k.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

fn stamp() -> String {
    let (_, t) = crate::watch::now_local();
    t.chars().take(19).collect()
}

/// CSV の 1 項目（カンマ・改行・" を含むときは囲む）
fn csv(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\"").replace(['\r', '\n'], " "))
    } else {
        s.to_string()
    }
}

impl KitData {
    pub fn load(dir: &Path) -> Self {
        let watch = crate::shared_save::Watch::default();
        watch.seen(&dir.join("sidekit.json"));
        let v: Value = crate::config::read_json(&dir.join("sidekit.json")).unwrap_or(Value::Null);
        let arr = |k: &str| v[k].as_array().cloned().unwrap_or_default();
        let checks: Vec<Check> = arr("checks").iter().filter_map(Check::from_json).collect();
        let stamina = arr("stamina")
            .iter()
            .filter_map(|s| {
                Some(Stamina {
                    game: s["game"].as_str()?.to_string(),
                    cur: s["cur"].as_u64().unwrap_or(0) as u32,
                    max: s["max"].as_u64().unwrap_or(0) as u32,
                    per_secs: s["per_secs"].as_u64().unwrap_or(0) as u32,
                    set_at: s["set_at"].as_i64().unwrap_or(0),
                })
            })
            .collect();
        let laps = arr("laps")
            .iter()
            .filter_map(|s| {
                Some(Lap {
                    game: s["game"].as_str()?.to_string(),
                    count: s["count"].as_u64().unwrap_or(0) as u32,
                    day: s["day"].as_str().unwrap_or("").to_string(),
                    today: s["today"].as_u64().unwrap_or(0) as u32,
                })
            })
            .collect();
        let events: Vec<EventItem> = arr("events")
            .iter()
            .filter_map(|e| {
                Some(EventItem {
                    id: e["id"].as_u64()?,
                    game: e["game"].as_str().unwrap_or("").to_string(),
                    game_name: e["game_name"].as_str().unwrap_or("").to_string(),
                    title: e["title"].as_str().unwrap_or("").to_string(),
                    kind: e["kind"].as_u64().unwrap_or(0).min(2) as u8,
                    at: e["at"].as_i64()?,
                    notified: e["notified"].as_u64().unwrap_or(0) as u8,
                })
            })
            .collect();
        let memos: Vec<GameMemo> = arr("memos")
            .iter()
            .filter_map(|m| {
                let game = m["game"].as_str()?.to_string();
                if game.is_empty() {
                    return None;
                }
                Some(GameMemo {
                    game,
                    text: m["text"].as_str().unwrap_or("").to_string(),
                    overlay: m["overlay"].as_bool().unwrap_or(false),
                })
            })
            .collect();
        let next_id = checks.iter().map(|c| c.id).chain(events.iter().map(|e| e.id)).max().unwrap_or(0) + 1;
        KitData { checks, stamina, laps, events, memos, stats: None, next_id, pre_done: HashSet::new(), watch }
    }

    /// 別ウィンドウ（別プロセス）が書き換えていたら読み直す
    pub fn sync(&mut self, dir: &Path) {
        if self.watch.changed(&dir.join("sidekit.json")) {
            let mut k = Self::load(dir);
            k.next_id = k.next_id.max(self.next_id);
            k.stats = self.stats.take();
            k.pre_done = std::mem::take(&mut self.pre_done);
            *self = k;
        }
    }

    fn to_value(&self) -> Value {
        json!({
            "checks": self.checks.iter().map(|c| json!({ "id": c.id, "text": c.text, "weekly": c.weekly, "days": c.days,
                "reset_h": c.reset_h, "reset_dow": c.reset_dow, "done_at": c.done_at, "game": c.game, "game_name": c.game_name })).collect::<Vec<_>>(),
            "stamina": self.stamina.iter().map(|s| json!({ "game": s.game, "cur": s.cur, "max": s.max, "per_secs": s.per_secs, "set_at": s.set_at })).collect::<Vec<_>>(),
            "laps": self.laps.iter().map(|l| json!({ "game": l.game, "count": l.count, "day": l.day, "today": l.today })).collect::<Vec<_>>(),
            "events": self.events.iter().map(|e| json!({ "id": e.id, "game": e.game, "game_name": e.game_name, "title": e.title,
                "kind": e.kind, "at": e.at, "notified": e.notified })).collect::<Vec<_>>(),
            "memos": self.memos.iter().map(|m| json!({ "game": m.game, "text": m.text, "overlay": m.overlay })).collect::<Vec<_>>(),
        })
    }

    pub fn save(&self, dir: &Path) {
        if let Ok(t) = serde_json::to_string_pretty(&self.to_value()) {
            self.watch.write(dir.join("sidekit.json"), t.into_bytes());
        }
    }

    /// パネルへ渡す中身
    pub fn panel_value(&self, l: &Local) -> Value {
        json!({
            "checks": self.checks.iter().map(|c| c.to_json(l)).collect::<Vec<_>>(),
            "stamina": self.stamina.iter().map(|s| json!({ "game": s.game, "cur": s.now_value(l.unix), "max": s.max,
                "per_secs": s.per_secs, "full_at": s.full_at() })).collect::<Vec<_>>(),
            "laps": self.laps.iter().map(|x| json!({ "game": x.game, "count": x.count, "today": x.today, "day": x.day })).collect::<Vec<_>>(),
            "events": self.events_sorted(),
            "memos": self.memos.iter().map(|m| json!({ "game": m.game, "text": m.text, "overlay": m.overlay })).collect::<Vec<_>>(),
            "stats": self.stats.as_ref().map(|(g, v)| json!({ "game": g, "v": v })).unwrap_or(Value::Null),
        })
    }

    pub fn set_memo(&mut self, game: &str, text: String, overlay: bool) {
        if game.is_empty() {
            return;
        }
        if let Some(m) = self.memos.iter_mut().find(|m| m.game == game) {
            m.text = text;
            m.overlay = overlay;
        } else {
            self.memos.push(GameMemo { game: game.to_string(), text, overlay });
        }
    }

    pub fn toggle_memo_line(&mut self, game: &str, line_idx: usize) -> bool {
        let Some(m) = self.memos.iter_mut().find(|m| m.game == game) else {
            return false;
        };
        let norm = m.text.replace('／', "\n");
        let mut lines: Vec<String> = norm.lines().map(str::to_string).collect();
        let Some(line) = lines.get_mut(line_idx) else {
            return false;
        };
        let t = line.trim_start();
        let indent = &line[..line.len() - t.len()];
        if let Some(rest) = t.strip_prefix("- [ ] ").or_else(|| t.strip_prefix("[ ] ")) {
            *line = format!("{indent}- [x] {rest}");
        } else if let Some(rest) = t.strip_prefix("- [x] ").or_else(|| t.strip_prefix("[x] ")) {
            *line = format!("{indent}- [ ] {rest}");
        } else {
            return false;
        }
        m.text = lines.join("\n");
        true
    }

    pub fn overlay_text(&self, game: &str) -> Option<String> {
        let m = self.memos.iter().find(|m| m.game == game)?;
        if !m.overlay || m.text.trim().is_empty() {
            return None;
        }
        Some(m.text.replace('／', "\n"))
    }

    /// 集計を開いているゲームの記録が増えたら、書き込み（別スレッド）の後に読み直すよう印を付ける
    fn stats_dirty(&mut self, game: &str) {
        if let Some((g, v)) = self.stats.as_mut() {
            if g == game {
                v["dirty"] = json!(true);
            }
        }
    }

    pub fn refresh_stats(&mut self, dir: &Path, game: &str) {
        let text = std::fs::read_to_string(Self::lap_csv(dir, game)).unwrap_or_default();
        let (today, _) = crate::watch::now_local();
        self.stats = Some((game.to_string(), lap_stats(&text, &today)));
    }

    /// 見回りで：印の付いた集計を読み直す
    pub fn refresh_dirty_stats(&mut self, dir: &Path) {
        let g = self.stats.as_ref().filter(|(_, v)| v["dirty"].as_bool() == Some(true)).map(|(g, _)| g.clone());
        if let Some(g) = g {
            self.refresh_stats(dir, &g);
        }
    }

    fn events_sorted(&self) -> Vec<Value> {
        let mut v: Vec<&EventItem> = self.events.iter().collect();
        v.ssort_by_key(|e| e.at);
        v.iter().map(|e| json!({ "id": e.id, "game": e.game, "game_name": e.game_name, "title": e.title, "kind": e.kind, "at": e.at })).collect()
    }

    /// v1.4.0（A-04）知らせる時刻になった予定の文（24 時間前・1 時間前・その時刻。同じものは 1 回だけ）。
    /// 終わってから 1 日たった予定は消す。変わったら保存する
    pub fn due_events(&mut self, dir: &Path, now: i64) -> Vec<String> {
        let mut out = Vec::new();
        let mut changed = false;
        for e in self.events.iter_mut() {
            let left = e.at - now;
            let what = format!("{}{}「{}」", if e.game_name.is_empty() { String::new() } else { format!("{}：", e.game_name) }, EVENT_KINDS[e.kind as usize], e.title);
            // 段階ごとに 1 回。追加した時点で過ぎている段階は知らせずに済みにする
            for (bit, lo, hi, msg) in [(1u8, 3600 + 1, 86400, format!("📅 あと 1 日以内：{what}")), (2, 1, 3600, format!("⏳ あと 1 時間以内：{what}")), (4, i64::MIN, 0, format!("🔔 時間です：{what}"))] {
                if e.notified & bit == 0 && left >= lo && left <= hi {
                    e.notified |= bit;
                    // 大きい段階の知らせは、小さい段階に入ったら出さない
                    if bit == 4 || (bit == 2 && left > 0) || (bit == 1 && left > 3600) {
                        out.push(msg);
                    }
                    changed = true;
                }
            }
        }
        let before = self.events.len();
        self.events.retain(|e| now - e.at < 86400);
        if changed || before != self.events.len() {
            self.save(dir);
        }
        out
    }

    fn lap_mut(&mut self, game: &str, day: &str) -> &mut Lap {
        if let Some(i) = self.laps.iter().position(|x| x.game == game) {
            let l = &mut self.laps[i];
            if l.day != day {
                l.day = day.to_string();
                l.today = 0;
            }
            return l;
        }
        self.laps.push(Lap { game: game.to_string(), count: 0, day: day.to_string(), today: 0 });
        self.laps.last_mut().unwrap()
    }

    pub fn lap_csv(dir: &Path, game: &str) -> PathBuf {
        dir.join("laps").join(format!("{}.csv", safe(game)))
    }

    fn csv_row(dir: &Path, game: &str, name: &str, kind: &str, count: u32, note: &str) {
        let p = Self::lap_csv(dir, game);
        let mut line = String::new();
        if !p.exists() {
            // Excel で文字化けしないよう BOM を付ける
            line.push_str("\u{feff}日時,ゲーム,種類,周回,メモ\r\n");
        }
        line.push_str(&format!("{},{},{},{},{}\r\n", stamp(), csv(name), kind, count, csv(note)));
        crate::bg_worker::append(p, line.into_bytes());
    }

    /// 周回を 1 つ足す／戻す（ホットキーからも呼ぶ）
    pub fn lap_add(&mut self, dir: &Path, game: &str, name: &str, delta: i32) -> u32 {
        let (day, _) = crate::watch::now_local();
        let l = self.lap_mut(game, &day);
        let before = l.count;
        if delta >= 0 {
            l.count = l.count.saturating_add(delta as u32);
            l.today = l.today.saturating_add(delta as u32);
        } else {
            l.count = l.count.saturating_sub(delta.unsigned_abs());
            l.today = l.today.saturating_sub(delta.unsigned_abs());
        }
        let c = l.count;
        if delta > 0 {
            Self::csv_row(dir, game, name, "周回", c, "");
        } else if c < before {
            Self::csv_row(dir, game, name, "取消", c, "");
        }
        self.stats_dirty(game);
        self.save(dir);
        c
    }

    /// パネルからの操作 {t:"kit", op:...}
    /// v1.6.0（⑧）今日のやることが残っているゲーム（キー, 名前）。並びはやることを足した順
    pub fn pending_games(&self, l: &Local) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for c in &self.checks {
            if !c.game.is_empty() && c.shown(l) && !c.done(l) && !out.iter().any(|(k, _)| *k == c.game) {
                out.push((c.game.clone(), c.game_name.clone()));
            }
        }
        out
    }

    /// v1.6.0（⑧）巡回の次のゲーム（今のゲームの後ろから探して、なければ最初から）
    pub fn next_tour_game(&self, l: &Local, cur: &str) -> Option<(String, String)> {
        let p = self.pending_games(l);
        let order: Vec<&String> = {
            let mut seen: Vec<&String> = Vec::new();
            for c in &self.checks {
                if !c.game.is_empty() && !seen.contains(&&c.game) {
                    seen.push(&c.game);
                }
            }
            seen
        };
        let start = order.iter().position(|k| k.as_str() == cur).map(|i| i + 1).unwrap_or(0);
        for i in 0..order.len() {
            let k = order[(start + i) % order.len()];
            if k != cur {
                if let Some(x) = p.iter().find(|(pk, _)| pk == k) {
                    return Some(x.clone());
                }
            }
        }
        None
    }

    pub fn handle(&mut self, dir: &Path, v: &Value) -> Effect {
        let l = local_now();
        let game = v["game"].as_str().unwrap_or("").to_string();
        let name = v["name"].as_str().unwrap_or("").to_string();
        let id = v["id"].as_u64().unwrap_or(0);
        let mut eff = Effect::None;
        match v["op"].as_str().unwrap_or("") {
            "event_add" => {
                let title: String = v["title"].as_str().unwrap_or("").trim().chars().take(40).collect();
                let Some(at) = parse_when(v["when"].as_str().unwrap_or(""), local_ymd()) else {
                    return Effect::Notice("日時を読み取れませんでした（例：12/10 15:00・15:00）".into());
                };
                let kind = v["kind"].as_u64().unwrap_or(0).min(2) as u8;
                let id = self.next_id;
                self.next_id += 1;
                // 追加した時点で過ぎている段階は知らせない
                let left = at - l.unix;
                let notified = (if left <= 86400 { 1 } else { 0 }) | (if left <= 3600 { 2 } else { 0 }) | (if left <= 0 { 4 } else { 0 });
                self.events.push(EventItem { id, game: game.clone(), game_name: name.clone(), title: if title.is_empty() { EVENT_KINDS[kind as usize].to_string() } else { title }, kind, at, notified });
                self.save(dir);
            }
            "event_del" => {
                self.events.retain(|e| e.id != id);
                self.save(dir);
            }
            "check_add" => {
                let text: String = v["text"].as_str().unwrap_or("").trim().chars().take(60).collect();
                if text.is_empty() {
                    return Effect::None;
                }
                let c = Check {
                    id: self.next_id,
                    text,
                    weekly: v["weekly"].as_bool().unwrap_or(false),
                    days: v["days"].as_u64().unwrap_or(0x7F) as u8 & 0x7F,
                    reset_h: v["reset_h"].as_u64().unwrap_or(4).min(23) as u8,
                    reset_dow: v["reset_dow"].as_u64().unwrap_or(1).min(6) as u8,
                    done_at: 0,
                    game: if v["bind"].as_bool() == Some(true) { game.clone() } else { String::new() },
                    game_name: if v["bind"].as_bool() == Some(true) { name.clone() } else { String::new() },
                };
                self.next_id += 1;
                self.checks.push(c);
            }
            "check_toggle" => {
                let mut finished: Option<String> = None;
                if let Some(c) = self.checks.iter_mut().find(|c| c.id == id) {
                    c.done_at = if c.done(&l) { 0 } else { l.unix };
                    if c.done_at > 0 && !c.game.is_empty() {
                        finished = Some(c.game.clone());
                    }
                }
                if let Some(g) = finished {
                    if self.pending_games(&l).iter().all(|(k, _)| *k != g) {
                        eff = Effect::GameDone(g);
                    }
                }
            }
            "check_del" => self.checks.retain(|c| c.id != id),
            "stamina_set" => {
                let n = |k: &str| v[k].as_str().and_then(|s| s.trim().parse::<u32>().ok()).or(v[k].as_u64().map(|x| x as u32));
                let (Some(cur), Some(max)) = (n("cur"), n("max")) else { return Effect::None };
                let per = v["per"].as_str().and_then(parse_min_sec).unwrap_or(0);
                if game.is_empty() || max == 0 || per == 0 {
                    return Effect::None;
                }
                self.stamina.retain(|s| s.game != game);
                self.stamina.push(Stamina { game: game.clone(), cur: cur.min(max), max, per_secs: per, set_at: l.unix });
            }
            "stamina_timer" => {
                if let Some(s) = self.stamina.iter().find(|s| s.game == game) {
                    let secs = (s.full_at() - l.unix).max(60);
                    return Effect::Timer(format!("スタミナ全回復（{name}）"), secs, game);
                }
                return Effect::None;
            }
            "lap" => {
                let d = v["delta"].as_i64().unwrap_or(1).clamp(-1, 1) as i32;
                if !game.is_empty() {
                    self.lap_add(dir, &game, &name, d);
                }
                return Effect::None;
            }
            "lap_note" => {
                let note: String = v["note"].as_str().unwrap_or("").trim().chars().take(200).collect();
                if game.is_empty() || note.is_empty() {
                    return Effect::None;
                }
                let (day, _) = crate::watch::now_local();
                let c = self.lap_mut(&game, &day).count;
                Self::csv_row(dir, &game, &name, "メモ", c, &note);
                self.stats_dirty(&game);
                return Effect::None;
            }
            "lap_reset" => {
                if let Some(x) = self.laps.iter_mut().find(|x| x.game == game) {
                    x.count = 0;
                    x.today = 0;
                }
            }
            "lap_stats" => {
                if v["close"].as_bool() == Some(true) {
                    self.stats = None;
                } else {
                    self.refresh_stats(dir, &game);
                }
                return Effect::None;
            }
            "lap_folder" => {
                eff = Effect::Open(dir.join("laps"));
            }
            _ => return Effect::None,
        }
        self.save(dir);
        eff
    }

    /// #19：1 分前になったタイマーの名前（同じタイマーは 1 回だけ）
    pub fn due_soon(&mut self, timers: &[crate::timer::TimerItem], now: i64) -> Vec<String> {
        let mut out = Vec::new();
        for t in timers {
            if t.kind != "countdown" || !t.enabled {
                self.pre_done.remove(&t.id);
                continue;
            }
            let left = t.fire_at_unix - now;
            // 2 秒ごとの見回りなので 50〜60 秒の間で拾う。最初から 60 秒未満のタイマーには出さない
            if (50..=60).contains(&left) && self.pre_done.insert(t.id) {
                out.push(t.label.clone());
            }
        }
        out
    }
}

// ---- #27 同期フォルダ ----

/// 写すのはこの一覧だけ（ログイン情報 cookies.dpapi・ログ・キャッシュは写さない）
pub const MIRROR_FILES: &[&str] = &["settings.json", "games.json", "groups.json", "timers.json", "workspaces.json", "sidekit.json"];

fn newer(src: &Path, dst: &Path) -> bool {
    let (Ok(a), Ok(b)) = (std::fs::metadata(src), std::fs::metadata(dst)) else { return true };
    a.len() != b.len() || a.modified().ok() > b.modified().ok()
}

/// 新しい同期先のフォルダ名と、名前を変える前のフォルダ名
pub const MIRROR_DIR_NAME: &str = "BrowserGameLauncher-backup";
pub const OLD_MIRROR_DIR_NAME: &str = "PlayCockpit-backup";

/// 変わったファイルだけを `<同期フォルダ>\BrowserGameLauncher-backup\` へ写す。写した数を返す
/// 旧名（PlayCockpit-backup）のフォルダだけがあるときは、まずそれを新しい名前に変えて使い続ける
pub fn mirror(src_dir: &Path, mirror_dir: &Path) -> usize {
    let s = mirror_dir.to_string_lossy().to_ascii_lowercase();
    if s.contains("cookies") || mirror_dir.join("cookies.dpapi").is_file() {
        return 0;
    }
    let dst = mirror_dir.join(MIRROR_DIR_NAME);
    let old = mirror_dir.join(OLD_MIRROR_DIR_NAME);
    if !dst.exists() && old.is_dir() {
        // 名前を変えられないとき（同期ソフトが使っている等）は新しいフォルダへ写す。旧フォルダはそのまま残る
        let _ = std::fs::rename(&old, &dst);
    }
    let mut n = 0;
    let mut files: Vec<(PathBuf, PathBuf)> = MIRROR_FILES.iter().map(|f| (src_dir.join(f), dst.join(f))).collect();
    if let Ok(rd) = std::fs::read_dir(src_dir.join("laps")) {
        for e in rd.flatten() {
            let name = e.file_name();
            if name.to_string_lossy().ends_with(".csv") {
                files.push((e.path(), dst.join("laps").join(name)));
            }
        }
    }
    for (a, b) in files {
        let name = a.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if name.contains("cookie") || !a.is_file() || !newer(&a, &b) {
            continue;
        }
        if let Some(p) = b.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        if std::fs::copy(&a, &b).is_ok() {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(dow: u8, h: u32, m: u32, unix: i64) -> Local {
        Local { unix, dow, secs: h * 3600 + m * 60 }
    }

    #[test]
    fn tour_picks_next_pending_game() {
        let mk = |id: u64, g: &str, done: i64| Check { id, text: "x".into(), weekly: false, days: 0x7F, reset_h: 4, reset_dow: 1, done_at: done, game: g.into(), game_name: g.to_uppercase() };
        let l = at(3, 12, 0, 1_000_000);
        let mut k = KitData::default();
        k.checks = vec![mk(1, "a", 0), mk(2, "b", 999_000), mk(3, "c", 0), mk(4, "", 0)];
        assert_eq!(k.pending_games(&l).iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), vec!["a", "c"]);
        // a の次は（b は済み）c、c の次は a
        assert_eq!(k.next_tour_game(&l, "a").map(|x| x.0), Some("c".into()));
        assert_eq!(k.next_tour_game(&l, "c").map(|x| x.0), Some("a".into()));
        // 知らないゲームからは最初の未消化
        assert_eq!(k.next_tour_game(&l, "zzz").map(|x| x.0), Some("a".into()));
        k.checks[0].done_at = 999_500;
        k.checks[2].done_at = 999_500;
        assert_eq!(k.next_tour_game(&l, "a"), None);
    }

    #[test]
    fn daily_resets_at_reset_hour() {
        let mut c = Check { id: 1, text: "x".into(), weekly: false, days: 0x7F, reset_h: 5, reset_dow: 1, done_at: 0, game: String::new(), game_name: String::new() };
        // 水曜 6:00 に済ませた
        let base = 1_000_000;
        c.done_at = base;
        assert!(c.done(&at(3, 6, 0, base)));
        // 翌朝 4:59 はまだ済み、5:00 で戻る
        assert!(c.done(&at(4, 4, 59, base + 22 * 3600 + 59 * 60)));
        assert!(!c.done(&at(4, 5, 0, base + 23 * 3600)));
    }

    #[test]
    fn weekly_resets_on_reset_weekday() {
        // 月曜 4 時リセット。日曜 23 時に済ませた → 月曜 3 時はまだ済み、月曜 4 時に戻る
        let c = Check { id: 1, text: "x".into(), weekly: true, days: 0x7F, reset_h: 4, reset_dow: 1, done_at: 10_000_000, game: String::new(), game_name: String::new() };
        assert!(c.done(&at(1, 3, 0, 10_000_000 + 4 * 3600)));
        assert!(!c.done(&at(1, 4, 0, 10_000_000 + 5 * 3600)));
    }

    #[test]
    fn weekday_filter_uses_game_day() {
        // 火曜だけ（bit2）。リセット 5 時なら水曜 4 時はまだ「火曜のゲームの日」
        let c = Check { id: 1, text: "x".into(), weekly: false, days: 1 << 2, reset_h: 5, reset_dow: 1, done_at: 0, game: String::new(), game_name: String::new() };
        assert!(c.shown(&at(2, 12, 0, 0)));
        assert!(c.shown(&at(3, 4, 0, 0)));
        assert!(!c.shown(&at(3, 5, 0, 0)));
    }

    #[test]
    fn stamina_full_time_and_progress() {
        let s = Stamina { game: "g".into(), cur: 10, max: 100, per_secs: 180, set_at: 0 };
        assert_eq!(s.full_at(), 90 * 180);
        assert_eq!(s.now_value(180 * 5 + 10), 15);
        assert_eq!(s.now_value(1_000_000), 100);
        assert_eq!(parse_min_sec("3"), Some(180));
        assert_eq!(parse_min_sec("2:30"), Some(150));
        assert_eq!(parse_min_sec("0"), None);
        assert_eq!(parse_min_sec("abc"), None);
    }

    #[test]
    fn pre_notify_once_per_timer() {
        let mut k = KitData::default();
        let mut st = crate::timer::TimerStore::default();
        st.add_countdown("遠征", 10, 0);
        let fire = st.items[0].fire_at_unix;
        assert!(k.due_soon(&st.items, fire - 120).is_empty());
        assert_eq!(k.due_soon(&st.items, fire - 58), vec!["遠征".to_string()]);
        assert!(k.due_soon(&st.items, fire - 56).is_empty());
    }

    #[test]
    fn config_roundtrip() {
        assert_eq!(KitConfig::from_json(&KitConfig::default().to_value()), KitConfig::default());
    }

    #[test]
    fn mirror_copies_only_allowlisted_files() {
        let d = crate::test_util::TestTempDir::new("dfp_mirror");
        let src = d.join("src");
        std::fs::create_dir_all(src.join("laps")).unwrap();
        std::fs::write(src.join("settings.json"), b"{}").unwrap();
        std::fs::write(src.join("cookies.dpapi"), b"secret").unwrap();
        std::fs::write(src.join("laps").join("a.csv"), b"x").unwrap();
        let dst = d.join("cloud");
        assert_eq!(mirror(&src, &dst), 2);
        let out = dst.join("BrowserGameLauncher-backup");
        assert!(out.join("settings.json").is_file());
        assert!(out.join("laps").join("a.csv").is_file());
        assert!(!out.join("cookies.dpapi").exists());
        // 変わっていなければ写さない
        assert_eq!(mirror(&src, &dst), 0);
    }

    #[test]
    fn mirror_renames_old_backup_folder() {
        let d = crate::test_util::TestTempDir::new("dfp_mirror_old");
        let src = d.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("settings.json"), b"{}").unwrap();
        let dst = d.join("cloud");
        let old = dst.join(OLD_MIRROR_DIR_NAME);
        std::fs::create_dir_all(old.join("laps")).unwrap();
        std::fs::write(old.join("laps").join("old.csv"), b"x").unwrap();
        assert_eq!(mirror(&src, &dst), 1);
        let out = dst.join(MIRROR_DIR_NAME);
        assert!(out.join("settings.json").is_file());
        assert!(out.join("laps").join("old.csv").is_file(), "旧フォルダの中身も新しい名前で残る");
        assert!(!old.exists());
    }

    #[test]
    fn parse_event_times() {
        // 今：2026-12-05 10:00:00、unix は 1_000_000 とする
        let now = (2026, 12, 5, 10 * 3600, 1_000_000);
        assert_eq!(parse_when("12/10 15:00", now), Some(1_000_000 + 5 * 86400 + 5 * 3600));
        assert_eq!(parse_when("15:00", now), Some(1_000_000 + 5 * 3600));
        // 過ぎた時刻は明日
        assert_eq!(parse_when("9:00", now), Some(1_000_000 + 86400 - 3600));
        // 年またぎ（1/3 は来年）
        assert_eq!(parse_when("1/3 0:00", now), Some(1_000_000 + 29 * 86400 - 10 * 3600));
        assert_eq!(parse_when("2026-12-06", now), Some(1_000_000 + 86400 + (23 * 3600 + 59 * 60) - 10 * 3600));
        assert_eq!(parse_when("あした", now), None);
        assert_eq!(parse_when("13/40", now), None);
    }

    #[test]
    fn event_notices_once_per_stage() {
        let dir = crate::test_util::TestTempDir::new("dfp_kit_events_test");
        let _ = std::fs::create_dir_all(&dir);
        let mut k = KitData::load(&dir.join("none"));
        k.events.push(EventItem { id: 1, game: "g".into(), game_name: "ゲーム".into(), title: "冬イベ".into(), kind: 0, at: 100_000, notified: 0 });
        assert_eq!(k.due_events(&dir, 100_000 - 90_000).len(), 0);
        assert_eq!(k.due_events(&dir, 100_000 - 80_000).len(), 1); // 24 時間前
        assert_eq!(k.due_events(&dir, 100_000 - 70_000).len(), 0);
        assert_eq!(k.due_events(&dir, 100_000 - 1800).len(), 1); // 1 時間前
        assert_eq!(k.due_events(&dir, 100_000 + 5).len(), 1); // その時刻
        assert_eq!(k.due_events(&dir, 100_000 + 60).len(), 0);
        k.due_events(&dir, 100_000 + 90_000);
        assert!(k.events.is_empty(), "1 日たったら消える");
    }

    #[test]
    fn undone_laps_are_not_counted() {
        let csv = "日時,ゲーム,種類,周回,メモ\n2026-12-04 20:00:00,G,周回,1,\n2026-12-05 10:00:00,G,周回,2,\n2026-12-05 10:02:00,G,周回,3,\n2026-12-05 10:02:05,G,取消,2,\n";
        let v = lap_stats(csv, "2026-12-05");
        assert_eq!((&v["total"], &v["today"]), (&json!(2), &json!(1)));
        assert_eq!(v["days"][1]["n"], 1);
    }

    #[test]
    fn lap_csv_stats() {
        let csv = "\u{feff}日時,ゲーム,種類,周回,メモ\r\n\
2026-12-04 20:00:00,G,周回,1,\r\n\
2026-12-05 10:00:00,G,周回,2,\r\n\
2026-12-05 10:02:00,G,周回,3,\r\n\
2026-12-05 10:02:10,G,メモ,3,SR 1 枚\r\n\
2026-12-05 10:04:00,G,周回,4,\r\n\
2026-12-05 10:06:00,G,周回,5,\r\n\
2026-12-05 10:06:05,G,メモ,5,\"SR 1 枚\"\r\n\
2026-12-05 10:06:06,G,メモ,5,\"金, 2\"\r\n";
        let v = lap_stats(csv, "2026-12-05");
        assert_eq!(v["total"], 5);
        assert_eq!(v["today"], 4);
        // 20:00 → 翌 10:00 は 30 分を超えるので数えない。残りは 2 分ずつ
        assert_eq!(v["avg_secs"], 120);
        assert_eq!(v["per_hour"], 30.0);
        assert_eq!(v["drops"][0]["note"], "SR 1 枚");
        assert_eq!(v["drops"][0]["n"], 2);
        assert_eq!(v["drops"][0]["rate"], 40.0);
        assert_eq!(v["drops"][0]["per_hour"], 12.0);
        assert_eq!(v["drops"][1]["note"], "金, 2");
        assert_eq!(v["days"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn month_day_math() {
        assert_eq!(month_day_after(2026, 12, 5, 26), (12, 31));
        assert_eq!(month_day_after(2026, 12, 30, 3), (1, 2));
        assert_eq!(month_day_after(2028, 2, 28, 1), (2, 29));
    }

    #[test]
    fn memo_checklist_roundtrip_works() {
        let dir = crate::test_util::TestTempDir::new("dfp_memo_test");
        let _ = std::fs::create_dir_all(&dir);
        let mut k = KitData::load(&dir);
        k.set_memo("g:aigis", "- [ ] 遠征／[ ] 結晶回収".into(), true);
        assert_eq!(k.overlay_text("g:aigis").as_deref(), Some("- [ ] 遠征\n[ ] 結晶回収"));
        assert!(k.toggle_memo_line("g:aigis", 0));
        assert!(k.toggle_memo_line("g:aigis", 1));
        assert_eq!(k.overlay_text("g:aigis").as_deref(), Some("- [x] 遠征\n- [x] 結晶回収"));
        let back = serde_json::to_string(&k.to_value()).unwrap();
        let _ = std::fs::write(dir.join("sidekit.json"), back);
        let loaded = KitData::load(&dir);
        assert_eq!(loaded.overlay_text("g:aigis"), k.overlay_text("g:aigis"));
    }
}
