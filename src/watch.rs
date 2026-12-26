//! 固まりの見張りと記録（汎用 DMM / FANZA ブラウザゲーム対応・セッション別監視）。
//! 通信の出入りだけを見る（中身は読まない）。裏スレッドで処理し、UI スレッドを止めない。

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::collections::HashMap;
use std::fs::{self, create_dir_all, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use windows::Win32::System::SystemInformation::GetLocalTime;

const SLOW: Duration = Duration::from_secs(3);
pub const STALL: Duration = Duration::from_secs(15);
const BURST_GAP: Duration = Duration::from_millis(1500);
const EXC_PER_MIN: u32 = 20;

fn secs1(d: Duration) -> f64 {
    (d.as_secs_f64() * 10.0).round() / 10.0
}

/// 汎用 DMM / FANZA ゲーム通信かどうかを判定する。
/// DMM 外枠（play.games.dmm.* / www.dmm.* / accounts.dmm.*）や広告・SNS は除外し、
/// ガジェット本体（osapi.games.dmm.*）や各ゲーム固有の CDN・API ホストを見張る。
pub fn is_game_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    if h.is_empty() || h == "localhost" || h == "127.0.0.1" {
        return false;
    }
    if h == "osapi.games.dmm.com" || h == "osapi.games.dmm.co.jp" {
        return true;
    }
    for skip in [
        "play.games.dmm.com",
        "play.games.dmm.co.jp",
        "www.dmm.com",
        "www.dmm.co.jp",
        "accounts.dmm.com",
        "accounts.dmm.co.jp",
        "p.dmm.com",
        "p.dmm.co.jp",
        "navismithapis.dmm.com",
        "navismithapis.dmm.co.jp",
        "google.com",
        "gstatic.com",
        "googleapis.com",
        "googletagmanager.com",
        "google-analytics.com",
        "doubleclick.net",
        "twitter.com",
        "facebook.com",
        "facebook.net",
    ] {
        if h == skip || h.ends_with(&format!(".{skip}")) {
            return false;
        }
    }
    if h.ends_with(".dmm.com") || h.ends_with(".dmm.co.jp") {
        return !(h.starts_with("ad.")
            || h.starts_with("beacon.")
            || h.starts_with("stat.")
            || h.starts_with("track.")
            || h.starts_with("analytics."));
    }
    true
}

fn split_url(url: &str) -> (String, String) {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let (authority, path_raw) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let host = if authority.starts_with('[') {
        authority.split(']').next().map(|h| format!("{h}]")).unwrap_or_else(|| authority.to_string())
    } else {
        authority.split(':').next().unwrap_or(authority).to_string()
    };
    let path = path_raw.split(['?', '#']).next().unwrap_or("");
    let path = if path.is_empty() { "/" } else { path };
    let path: String = path.chars().take(120).collect();
    (host, path)
}

/// F8 で残す「最後に終わった通信」の数
const RECENT_KEEP: usize = 12;

struct Req {
    host: String,
    path: String,
    kind: String,
    start: Instant,
    status: i64,
    warned: bool,
    cached: bool,
}

struct Burst {
    start: Instant,
    last: Instant,
    requests: u32,
    cached: u32,
    revalidated_304: u32,
    failed: u32,
    bytes: f64,
    slowest: Duration,
    slowest_path: String,
    top_core: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stall {
    pub secs: u64,
    pub count: usize,
}

/// 画面下部の読み込みゲージ表示用の集計状態
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct LoadProgress {
    pub done: u32,
    pub total: u32,
    pub active: u32,
    pub longest_secs: u32,
    pub idle_secs: u32,
    pub loaded_kb: u32,
    pub expected_kb: u32,
    pub finished_ms: u32,
    pub seq: u32,
}

/// 読み込みゲージの対象ホスト（広告・トラッカーは除き、DMM 外枠や非 DMM ゲームも含む）
pub fn is_trackable_load_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    if h.is_empty() || h == "localhost" || h == "127.0.0.1" || h == "[::1]" {
        return false;
    }
    for skip in [
        "navismithapis.dmm.com",
        "navismithapis.dmm.co.jp",
        "google.com",
        "gstatic.com",
        "googleapis.com",
        "googletagmanager.com",
        "google-analytics.com",
        "doubleclick.net",
        "twitter.com",
        "facebook.com",
        "facebook.net",
    ] {
        if h == skip || h.ends_with(&format!(".{skip}")) {
            return false;
        }
    }
    !((h.ends_with(".dmm.com") || h.ends_with(".dmm.co.jp"))
        && (h.starts_with("ad.")
            || h.starts_with("beacon.")
            || h.starts_with("stat.")
            || h.starts_with("track.")
            || h.starts_with("analytics.")))
}

fn header_content_length(headers: &Value) -> u64 {
    headers
        .as_object()
        .and_then(|m| m.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")))
        .and_then(|(_, v)| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        })
        .unwrap_or(0)
}

struct LoadReq {
    start: Instant,
    is_doc: bool,
    expected: u64,
    bytes: u64,
}

#[derive(Default)]
struct LoadTrack {
    reqs: HashMap<String, LoadReq>,
    done: u32,
    total: u32,
    loaded_bytes: u64,
    expected_bytes: u64,
    last_activity: Option<Instant>,
    completed_at: Option<Instant>,
    visible: bool,
    seq: u32,
}

impl LoadTrack {
    fn reset(&mut self) {
        self.reqs.clear();
        self.done = 0;
        self.total = 0;
        self.loaded_bytes = 0;
        self.expected_bytes = 0;
        self.last_activity = None;
        self.completed_at = None;
        self.visible = false;
    }

    fn bump(&mut self, now: Instant) {
        self.last_activity = Some(now);
        self.seq = self.seq.wrapping_add(1);
    }

    fn on_request(&mut self, id: &str, kind: &str, now: Instant) {
        if id.is_empty() {
            return;
        }
        if self.reqs.is_empty()
            && self.completed_at.map(|t| now.saturating_duration_since(t) >= Duration::from_millis(1200)).unwrap_or(false)
        {
            self.reset();
        }
        self.completed_at = None;
        self.bump(now);
        if let Some(r) = self.reqs.get_mut(id) {
            r.is_doc = kind == "Document";
            return;
        }
        self.total = self.total.saturating_add(1);
        self.reqs.insert(
            id.to_string(),
            LoadReq {
                start: now,
                is_doc: kind == "Document",
                expected: 0,
                bytes: 0,
            },
        );
        if self.total >= 2 {
            self.visible = true;
        }
    }

    fn on_response(&mut self, id: &str, status: i64, expected: u64, now: Instant) {
        let is_doc_done = {
            let Some(r) = self.reqs.get_mut(id) else { return };
            if expected > 0 && r.expected == 0 {
                r.expected = expected;
                self.expected_bytes = self.expected_bytes.saturating_add(expected);
            }
            r.is_doc && status > 0 && status < 400
        };
        self.bump(now);
        if is_doc_done {
            self.finish(id, 0, now);
        }
    }

    fn on_data(&mut self, id: &str, chunk_bytes: u64, now: Instant) {
        let Some(r) = self.reqs.get_mut(id) else { return };
        if chunk_bytes > 0 {
            r.bytes = r.bytes.saturating_add(chunk_bytes);
            self.loaded_bytes = self.loaded_bytes.saturating_add(chunk_bytes);
            if self.loaded_bytes >= 128 * 1024 {
                self.visible = true;
            }
        }
        self.bump(now);
    }

    fn finish(&mut self, id: &str, total_bytes: u64, now: Instant) {
        let Some(r) = self.reqs.remove(id) else { return };
        self.bump(now);
        let final_b = total_bytes.max(r.bytes);
        let delta = final_b.saturating_sub(r.bytes);
        self.loaded_bytes = self.loaded_bytes.saturating_add(delta);
        self.done = self.done.saturating_add(1);
        if self.loaded_bytes >= 128 * 1024 {
            self.visible = true;
        }
        if self.reqs.is_empty() && self.total > 0 {
            self.completed_at = Some(now);
        }
    }

    fn snapshot(&mut self, now: Instant) -> Option<LoadProgress> {
        let stale: Vec<String> = self
            .reqs
            .iter()
            .filter(|(_, r)| now.saturating_duration_since(r.start) >= Duration::from_secs(120))
            .map(|(k, _)| k.clone())
            .collect();
        for id in stale {
            self.finish(&id, 0, now);
        }

        if self.reqs.is_empty() {
            let done_elapsed = self.completed_at.map(|t| now.saturating_duration_since(t));
            if !self.visible || done_elapsed.map(|d| d >= Duration::from_millis(700)).unwrap_or(true) {
                if done_elapsed.map(|d| d >= Duration::from_millis(1200)).unwrap_or(false) {
                    self.reset();
                }
                return None;
            }
            return Some(LoadProgress {
                done: self.done,
                total: self.total.max(self.done),
                active: 0,
                longest_secs: 0,
                idle_secs: 0,
                loaded_kb: (self.loaded_bytes / 1024).min(u32::MAX as u64) as u32,
                expected_kb: (self.expected_bytes / 1024).min(u32::MAX as u64) as u32,
                finished_ms: 1,
                seq: self.seq,
            });
        }

        let longest = self
            .reqs
            .values()
            .map(|r| now.saturating_duration_since(r.start))
            .max()
            .unwrap_or(Duration::ZERO);
        if longest >= Duration::from_millis(400) || self.total >= 2 || self.loaded_bytes >= 128 * 1024 {
            self.visible = true;
        }
        if !self.visible {
            return None;
        }
        let idle = self
            .last_activity
            .map(|t| now.saturating_duration_since(t).as_secs())
            .unwrap_or(0);
        Some(LoadProgress {
            done: self.done,
            total: self.total.max(self.done),
            active: self.reqs.len() as u32,
            longest_secs: longest.as_secs().min(u32::MAX as u64) as u32,
            idle_secs: idle.min(u32::MAX as u64) as u32,
            loaded_kb: (self.loaded_bytes / 1024).min(u32::MAX as u64) as u32,
            expected_kb: (self.expected_bytes / 1024).min(u32::MAX as u64) as u32,
            finished_ms: 0,
            seq: self.seq,
        })
    }
}

pub fn now_local() -> (String, String) {
    let t = unsafe { GetLocalTime() };
    (
        format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay),
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
        ),
    )
}

pub fn now_local_hm() -> (String, u8, u8) {
    let t = unsafe { GetLocalTime() };
    (
        format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay),
        t.wHour as u8,
        t.wMinute as u8,
    )
}

/// 古いログを消す：指定日数より古いもの、と 200 起動分を超えた古いもの（v1.3.0 #18）
pub fn cleanup_old_logs(dir: &Path, keep_days: u64) -> usize {
    let n = cleanup_by_age(dir, keep_days);
    n + cleanup_by_count(dir, MAX_LOG_FILES)
}

/// 残すログの数（起動ごとに 1 つ）
pub const MAX_LOG_FILES: usize = 200;

fn cleanup_by_count(dir: &Path, keep: usize) -> usize {
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    let cur = current_log();
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "jsonl").unwrap_or(false) && Some(p) != cur.as_ref())
        .collect();
    if files.len() < keep {
        return 0;
    }
    // 名前が日時で始まるので、名前順＝古い順
    files.ssort();
    let extra = files.len() + 1 - keep;
    files.into_iter().take(extra).filter(|p| fs::remove_file(p).is_ok()).count()
}

fn cleanup_by_age(dir: &Path, keep_days: u64) -> usize {
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(keep_days.saturating_mul(86400)))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let (today, _) = now_local();
    let mut removed = 0usize;
    for entry in rd.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.ends_with(".jsonl") || name.starts_with(&today) {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if let Ok(modified) = meta.modified() {
                if modified < cutoff && fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
    }
    removed
}

struct SessionWatch {
    pending: HashMap<String, Req>,
    /// 相手ごとに、終わった通信のうち一番後に出たものの開始時刻
    host_fin: HashMap<String, Instant>,
    load: LoadTrack,
    exc_count: u32,
    exc_window: Instant,
    burst: Option<Burst>,
    game_requests: u64,
    /// 最後に終わった通信（F8 で残す。相手・場所・かかった秒だけ）
    recent: std::collections::VecDeque<(Instant, Value)>,
}

impl SessionWatch {
    fn new() -> Self {
        SessionWatch {
            pending: HashMap::new(),
            host_fin: HashMap::new(),
            load: LoadTrack::default(),
            exc_count: 0,
            exc_window: Instant::now(),
            burst: None,
            game_requests: 0,
            recent: Default::default(),
        }
    }

    fn note_done(&mut self, r: &Req, ok: bool) {
        if self.recent.len() >= RECENT_KEEP {
            self.recent.pop_front();
        }
        self.recent.push_back((Instant::now(), json!({
            "host": r.host, "path": r.path, "type": r.kind, "status": r.status,
            "secs": secs1(r.start.elapsed()), "ok": ok,
        })));
    }

    /// 最後に終わった通信（新しい順。ago = 何秒前に終わったか）
    fn recent_summary(&self) -> Value {
        Value::Array(self.recent.iter().rev().map(|(at, v)| {
            let mut v = v.clone();
            v["ago"] = json!(secs1(at.elapsed()));
            v
        }).collect())
    }

    fn reset(&mut self) {
        self.pending.clear();
        self.load.reset();
        self.burst = None;
    }

    fn pending_summary(&self) -> Value {
        let mut v: Vec<&Req> = self.pending.values().collect();
        v.ssort_by_key(|r| r.start);
        Value::Array(
            v.iter()
                .take(8)
                .map(|r| {
                    json!({
                        "host": r.host, "path": r.path, "type": r.kind,
                        "secs": secs1(r.start.elapsed()), "status": r.status,
                    })
                })
                .collect(),
        )
    }
}

/// F8 の画面の名前（例：lag-2026-12-26_17-36-29.png）
pub fn lag_shot_name() -> String {
    let (_, t) = now_local();
    format!("lag-{}.png", t.get(..19).unwrap_or(&t).replace(' ', "_").replace(':', "-"))
}

/// F8 の画面を残す。古いものは消して 10 枚までにする
pub fn save_lag_shot(dir: &std::path::Path, name: &str, png: &[u8]) {
    let _ = fs::create_dir_all(dir);
    if fs::write(dir.join(name), png).is_err() {
        return;
    }
    let mut old: Vec<PathBuf> = fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| is_lag_shot(p)).collect())
        .unwrap_or_default();
    old.ssort();
    let extra = old.len().saturating_sub(10);
    for p in &old[..extra] {
        let _ = fs::remove_file(p);
    }
}

fn is_lag_shot(p: &std::path::Path) -> bool {
    p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with("lag-") && n.ends_with(".png")).unwrap_or(false)
}

pub struct LogSink {
    dir: PathBuf,
    file: Option<File>,
}

static CURRENT_LOG: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// 今回の起動のログファイル（まだ何も書いていなければ None）
pub fn current_log() -> Option<PathBuf> {
    CURRENT_LOG.lock().ok().and_then(|g| g.clone())
}

/// 今日のログ（以前の日別ファイルと、今日始めた起動のファイル）をつないだもの
pub fn todays_logs(dir: &Path) -> String {
    let (day, _) = now_local();
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with(&day) && n.ends_with(".jsonl")).unwrap_or(false))
                .collect()
        })
        .unwrap_or_default();
    if let Some(c) = current_log() {
        if !files.contains(&c) {
            files.push(c);
        }
    }
    files.ssort();
    files.iter().filter_map(|p| fs::read_to_string(p).ok()).collect::<Vec<_>>().join("")
}

/// ログに残す前に、トークン・Cookie・パスワードの値と、ユーザー名の入ったフォルダを伏せる（v1.3.0 #18）
pub fn mask_secrets(line: &str) -> String {
    const KEYS: [&str; 7] = ["token", "cookie", "password", "passwd", "secret", "session", "auth"];
    let mut out = line.to_string();
    if let Some(home) = std::env::var_os("USERPROFILE").map(|h| h.to_string_lossy().into_owned()).filter(|h| h.len() > 3) {
        out = out.replace(&home.replace('\\', "\\\\"), "%USERPROFILE%").replace(&home, "%USERPROFILE%");
    }
    let lower = out.to_ascii_lowercase();
    let bytes = out.as_bytes();
    let mut cuts: Vec<(usize, usize)> = Vec::new();
    for k in KEYS {
        let mut from = 0;
        while let Some(i) = lower[from..].find(k) {
            let mut j = from + i + k.len();
            // 「token」の後ろに続く英字（tokens など）は別の言葉
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            from = j;
            // key=値 / "key":"値" の形だけを伏せる
            let start = if lower[j..].starts_with('=') {
                j + 1
            } else if lower[j..].starts_with("\":\"") {
                j + 3
            } else {
                continue;
            };
            let mut e = start;
            while e < bytes.len() && !matches!(bytes[e], b'&' | b'"' | b'\'' | b' ' | b',' | b';' | b'\\') {
                e += 1;
            }
            if e > start {
                cuts.push((start, e));
            }
        }
    }
    if cuts.is_empty() {
        return out;
    }
    cuts.ssort();
    let mut res = String::with_capacity(out.len());
    let mut last = 0;
    for (a, z) in cuts {
        if a < last {
            continue;
        }
        res.push_str(&out[last..a]);
        res.push_str("***");
        last = z;
    }
    res.push_str(&out[last..]);
    res
}

impl LogSink {
    fn new(dir: PathBuf) -> Self {
        LogSink { dir, file: None }
    }

    fn write(&mut self, ev: &str, mut v: Value) {
        let (_, stamp) = now_local();
        if self.file.is_none() {
            // v1.3.0 #18：起動ごとに 1 つのファイル（名前は起動した日時。名前順＝古い順）
            let _ = create_dir_all(&self.dir);
            let name: String = stamp.chars().take(19).map(|c| if c == ' ' { '_' } else if c == ':' { '-' } else { c }).collect();
            let p = self.dir.join(format!("{name}_{}.jsonl", std::process::id()));
            self.file = OpenOptions::new().create(true).append(true).open(&p).ok();
            if let Ok(mut g) = CURRENT_LOG.lock() {
                *g = Some(p);
            }
        }
        if let Value::Object(m) = &mut v {
            m.insert("t".into(), json!(stamp));
            m.insert("ev".into(), json!(ev));
        }
        if let Some(f) = self.file.as_mut() {
            let _ = writeln!(f, "{}", mask_secrets(&v.to_string()));
        }
    }
}

// ---- v1.3.0 #5 通信の遅れ（相手先ごとの件数・平均・最大・失敗） ----

#[derive(Default, Clone)]
struct HostStat {
    n: u32,
    total_ms: u64,
    max_ms: u32,
    err: u32,
}

#[derive(Default)]
struct NetAgg {
    hosts: HashMap<String, HostStat>,
    since: Option<Instant>,
    cpu: f32,
}

static NET: std::sync::Mutex<Option<NetAgg>> = std::sync::Mutex::new(None);

fn net_note(host: &str, ms: u32, err: bool) {
    if let Ok(mut g) = NET.lock() {
        let a = g.get_or_insert_with(NetAgg::default);
        // 10 分ごとに数え直す（古い遅れをいつまでも出さない）
        if a.since.map(|t| t.elapsed() > Duration::from_secs(600)).unwrap_or(true) {
            a.hosts.clear();
            a.since = Some(Instant::now());
        }
        let h = a.hosts.entry(host.to_string()).or_default();
        h.n += 1;
        h.total_ms += ms as u64;
        h.max_ms = h.max_ms.max(ms);
        if err {
            h.err += 1;
        }
    }
}

/// PC 全体の CPU 使用率（0〜100%）。main が使用量を測るたびに入れる
pub fn set_pc_cpu(percent: f32) {
    if let Ok(mut g) = NET.lock() {
        g.get_or_insert_with(NetAgg::default).cpu = percent.clamp(0.0, 100.0);
    }
}

pub fn worst_avg_ms() -> u64 {
    let Ok(g) = NET.lock() else { return 0 };
    let Some(a) = g.as_ref() else { return 0 };
    a.hosts.values().filter(|s| s.n > 0).map(|s| s.total_ms / s.n as u64).max().unwrap_or(0)
}

/// パネルの「通信」タブ用：件数の多い相手先 8 つと、PC 全体の CPU 使用率
pub fn net_snapshot() -> Value {
    let Ok(g) = NET.lock() else { return Value::Null };
    let Some(a) = g.as_ref() else { return json!({ "hosts": [] }) };
    let mut v: Vec<(&String, &HostStat)> = a.hosts.iter().collect();
    v.ssort_by_key(|x| std::cmp::Reverse(x.1.n));
    json!({
        "hosts": v.iter().take(8).map(|(h, s)| json!({ "host": h, "n": s.n, "avg": s.total_ms / s.n.max(1) as u64, "max": s.max_ms, "err": s.err })).collect::<Vec<_>>(),
        "cpu": a.cpu.round() as u32,
        "secs": a.since.map(|t| t.elapsed().as_secs()).unwrap_or(0),
    })
}

/// セッション ID（`sid`）ごとに独立して通信・固まり・バーストを追跡する監視マネージャ
pub struct MultiWatch {
    sink: LogSink,
    sessions: HashMap<usize, SessionWatch>,
}

impl MultiWatch {
    pub fn new(dir: PathBuf) -> Self {
        MultiWatch {
            sink: LogSink::new(dir),
            sessions: HashMap::new(),
        }
    }

    pub fn write(&mut self, ev: &str, v: Value) {
        self.sink.write(ev, v);
    }

    pub fn remove_session(&mut self, sid: usize) {
        self.sessions.remove(&sid);
    }

    pub fn on_navigated(&mut self, sid: usize, url: &str) {
        self.sink.write("navigated", json!({ "sid": sid, "host": split_url(url).0 }));
        if let Some(sw) = self.sessions.get_mut(&sid) {
            sw.reset();
        }
    }

    pub fn note_cpu(&mut self, top_core: f32) {
        for sw in self.sessions.values_mut() {
            if let Some(b) = sw.burst.as_mut() {
                b.top_core = b.top_core.max(top_core);
            }
        }
    }

    pub fn reload(&mut self, sid: usize, by: &str, usage: Value) {
        let pending = self
            .sessions
            .get(&sid)
            .map(SessionWatch::pending_summary)
            .unwrap_or_else(|| json!([]));
        self.sink.write(
            "reload",
            json!({ "sid": sid, "by": by, "usage": usage, "pending": pending }),
        );
        if let Some(sw) = self.sessions.get_mut(&sid) {
            sw.reset();
        }
    }

    pub fn lag_mark(&mut self, sid: Option<usize>, usage: Value) {
        let recent = sid
            .and_then(|id| self.sessions.get(&id))
            .map(SessionWatch::recent_summary)
            .unwrap_or_else(|| json!([]));
        let pending = sid
            .and_then(|id| self.sessions.get(&id))
            .map(SessionWatch::pending_summary)
            .unwrap_or_else(|| json!([]));
        self.sink.write(
            "lag_mark",
            json!({ "sid": sid, "usage": usage, "pending": pending, "recent": recent }),
        );
    }

    pub fn usage_log(&mut self, mut v: Value) {
        let total_reqs: u64 = self.sessions.values().map(|s| s.game_requests).sum();
        if let Value::Object(m) = &mut v {
            m.insert("game_requests".into(), json!(total_reqs));
            m.insert("active_sessions".into(), json!(self.sessions.len()));
        }
        self.sink.write("usage", v);
    }

    pub fn on_cdp(&mut self, sid: usize, method: &str, p: &Value) {
        let sw = self.sessions.entry(sid).or_insert_with(SessionWatch::new);
        match method {
            "Network.requestWillBeSent" => {
                let url = p["request"]["url"].as_str().unwrap_or("");
                if !url.starts_with("http://") && !url.starts_with("https://") {
                    return;
                }
                let (host, path) = split_url(url);
                let kind = p["type"].as_str().unwrap_or("").to_string();
                if matches!(kind.as_str(), "Media" | "Ping" | "EventSource" | "WebSocket") {
                    return;
                }
                let id = p["requestId"].as_str().unwrap_or("").to_string();
                let now = Instant::now();
                if is_trackable_load_host(&host) {
                    sw.load.on_request(&id, &kind, now);
                }
                if !is_game_host(&host) {
                    return;
                }
                sw.game_requests += 1;
                let b = sw.burst.get_or_insert_with(|| Burst {
                    start: now,
                    last: now,
                    requests: 0,
                    cached: 0,
                    revalidated_304: 0,
                    failed: 0,
                    bytes: 0.0,
                    slowest: Duration::ZERO,
                    slowest_path: String::new(),
                    top_core: 0.0,
                });
                b.requests += 1;
                b.last = now;
                sw.pending.insert(
                    id,
                    Req { host, path, kind, start: now, status: 0, warned: false, cached: false },
                );
            }
            "Network.requestServedFromCache" => {
                let id = p["requestId"].as_str().unwrap_or("");
                if let Some(r) = sw.pending.get_mut(id) {
                    r.cached = true;
                }
            }
            "Network.responseReceived" => {
                let id = p["requestId"].as_str().unwrap_or("");
                let status = p["response"]["status"].as_i64().unwrap_or(0);
                let expected = header_content_length(&p["response"]["headers"]);
                sw.load.on_response(id, status, expected, Instant::now());
                if sw.pending.contains_key(id) {
                    crate::freeze_guard::note_network(sid);
                }
                let mut oopif_done = false;
                if let Some(r) = sw.pending.get_mut(id) {
                    r.status = status;
                    if p["response"]["fromDiskCache"].as_bool() == Some(true) {
                        r.cached = true;
                    }
                    if r.kind == "Document" && r.status > 0 && r.status < 400 {
                        oopif_done = true;
                    }
                }
                if oopif_done {
                    if let Some(r) = sw.pending.remove(id) {
                        sw.note_done(&r, true);
                        let dur = r.start.elapsed();
                        if let Some(b) = sw.burst.as_mut() {
                            b.last = Instant::now();
                            if r.cached {
                                b.cached += 1;
                            } else if r.status == 304 {
                                b.revalidated_304 += 1;
                            }
                            if dur > b.slowest {
                                b.slowest = dur;
                                b.slowest_path = r.path.clone();
                            }
                        }
                    }
                }
            }
            "Network.dataReceived" => {
                let id = p["requestId"].as_str().unwrap_or("");
                let enc = p["encodedDataLength"].as_u64().unwrap_or(0);
                let raw = p["dataLength"].as_u64().unwrap_or(0);
                sw.load.on_data(id, if enc > 0 { enc } else { raw }, Instant::now());
            }
            "Network.loadingFinished" => {
                let id = p["requestId"].as_str().unwrap_or("");
                let total_b = p["encodedDataLength"].as_f64().unwrap_or(0.0).max(0.0) as u64;
                sw.load.finish(id, total_b, Instant::now());
                if let Some(r) = sw.pending.remove(id) {
                    sw.note_done(&r, true);
                    // 同じ相手の後から出た通信が終わったのに、返事の頭も来ないまま残っているものは、
                    // ページを止めているのではなく見えないところで終わったもの（例：Worker の読み込み）。数えない
                    let fin = sw.host_fin.entry(r.host.clone()).or_insert(r.start);
                    if r.start > *fin {
                        *fin = r.start;
                    }
                    let dur = r.start.elapsed();
                    // キャッシュから出たものは通信の遅れに数えない
                    if !r.cached && r.status != 304 {
                        net_note(&r.host, dur.as_millis().min(u32::MAX as u128) as u32, r.status >= 400);
                    }
                    if let Some(b) = sw.burst.as_mut() {
                        b.last = Instant::now();
                        b.bytes += p["encodedDataLength"].as_f64().unwrap_or(0.0);
                        if r.cached {
                            b.cached += 1;
                        } else if r.status == 304 {
                            b.revalidated_304 += 1;
                        }
                        if dur > b.slowest {
                            b.slowest = dur;
                            b.slowest_path = r.path.clone();
                        }
                    }
                    if r.status >= 400 {
                        self.sink.write("http_error", json!({
                            "sid": sid, "host": r.host, "path": r.path, "type": r.kind,
                            "status": r.status, "secs": secs1(dur),
                        }));
                    } else if dur >= SLOW {
                        self.sink.write("slow", json!({
                            "sid": sid, "host": r.host, "path": r.path, "type": r.kind,
                            "status": r.status, "secs": secs1(dur),
                        }));
                    }
                }
            }
            "Network.loadingFailed" => {
                let id = p["requestId"].as_str().unwrap_or("");
                sw.load.finish(id, 0, Instant::now());
                if let Some(r) = sw.pending.remove(id) {
                    sw.note_done(&r, false);
                    if p["canceled"].as_bool() != Some(true) {
                        net_note(&r.host, r.start.elapsed().as_millis().min(u32::MAX as u128) as u32, true);
                    }
                    if let Some(b) = sw.burst.as_mut() {
                        b.last = Instant::now();
                        b.failed += 1;
                    }
                    self.sink.write("fail", json!({
                        "sid": sid, "host": r.host, "path": r.path, "type": r.kind,
                        "error": p["errorText"], "canceled": p["canceled"],
                        "secs": secs1(r.start.elapsed()),
                    }));
                }
            }
            "Runtime.exceptionThrown" => {
                if sw.exc_window.elapsed() >= Duration::from_secs(60) {
                    sw.exc_window = Instant::now();
                    sw.exc_count = 0;
                }
                sw.exc_count += 1;
                if sw.exc_count > EXC_PER_MIN {
                    return;
                }
                let d = &p["exceptionDetails"];
                let (host, path) = split_url(d["url"].as_str().unwrap_or(""));
                let desc: String = d["exception"]["description"]
                    .as_str()
                    .or(d["text"].as_str())
                    .unwrap_or("")
                    .chars()
                    .take(400)
                    .collect();
                self.sink.write("exception", json!({
                    "sid": sid, "host": host, "path": path, "line": d["lineNumber"], "text": desc,
                }));
            }
            _ => {}
        }
    }

    pub fn tick(&mut self) -> HashMap<usize, Stall> {
        let mut stalls = HashMap::new();
        let mut logs: Vec<(&'static str, Value)> = Vec::new();
        for (&sid, sw) in &mut self.sessions {
            let mut longest = Duration::ZERO;
            let mut count = 0usize;
            for r in sw.pending.values_mut() {
                let e = r.start.elapsed();
                // 同じ相手の後から出た通信が終わっているのに、返事の頭も来ないものは数えない
                let orphan = r.status == 0
                    && (sw.host_fin.get(&r.host).map(|f| *f > r.start + Duration::from_secs(2)).unwrap_or(false)
                        // Worker の本体は読み終わりの知らせがページ側に来ない（例：OffscreenRenderer/worker.js）
                        || (r.kind == "Script" && r.path.to_ascii_lowercase().contains("worker")));
                if e >= STALL && !orphan {
                    count += 1;
                    longest = longest.max(e);
                    if !r.warned {
                        r.warned = true;
                        logs.push((
                            "stall",
                            json!({ "sid": sid, "host": r.host, "path": r.path, "type": r.kind, "status": r.status }),
                        ));
                    }
                }
            }
            let done = sw.pending.is_empty()
                && sw.burst.as_ref().map(|b| b.last.elapsed() >= BURST_GAP).unwrap_or(false);
            if done {
                if let Some(b) = sw.burst.take() {
                    if b.requests >= 3 {
                        logs.push((
                            "burst",
                            json!({
                                "sid": sid,
                                "secs": secs1(b.last - b.start),
                                "requests": b.requests,
                                "cached": b.cached,
                                "revalidated_304": b.revalidated_304,
                                "failed": b.failed,
                                "mb": (b.bytes / 1e5).round() / 10.0,
                                "slowest_secs": secs1(b.slowest),
                                "slowest_path": b.slowest_path,
                                "top_core": (b.top_core as f64).round(),
                            }),
                        ));
                    }
                }
            }
            if count > 0 {
                stalls.insert(sid, Stall { secs: longest.as_secs(), count });
            }
        }
        for (ev, v) in logs {
            self.sink.write(ev, v);
        }
        stalls
    }

    pub fn has_active_load(&self) -> bool {
        self.sessions.values().any(|sw| !sw.load.reqs.is_empty() || sw.load.completed_at.is_some())
    }

    pub fn load_progress(&mut self) -> HashMap<usize, LoadProgress> {
        let now = Instant::now();
        let mut out = HashMap::new();
        for (&sid, sw) in &mut self.sessions {
            if let Some(p) = sw.load.snapshot(now) {
                out.insert(sid, p);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_filter_distinguishes_games_from_outer_dmm() {
        assert!(is_game_host("osapi.games.dmm.com"));
        assert!(is_game_host("osapi.games.dmm.co.jp"));
        assert!(is_game_host("drc1bk94f7rq8.cloudfront.net"));
        assert!(is_game_host("game-api.example"));
        assert!(!is_game_host("play.games.dmm.co.jp"));
        assert!(!is_game_host("play.games.dmm.com"));
        assert!(!is_game_host("accounts.dmm.com"));
        assert!(!is_game_host("ad.dmm.com"));
    }

    #[test]
    fn oopif_document_200_does_not_false_stall() {
        let mut w = MultiWatch::new(std::env::temp_dir().join(format!("dmm_fast_watch_test_oopif_{}", std::process::id())));
        w.on_cdp(
            1,
            "Network.requestWillBeSent",
            &json!({
                "requestId": "req-ifr-1",
                "type": "Document",
                "request": { "url": "https://osapi.games.dmm.com/gadgets/ifr?aid=1" }
            }),
        );
        assert_eq!(w.sessions[&1].pending.len(), 1);
        w.on_cdp(
            1,
            "Network.responseReceived",
            &json!({
                "requestId": "req-ifr-1",
                "response": { "status": 200, "fromDiskCache": false, "headers": {} }
            }),
        );
        assert!(w.sessions[&1].pending.is_empty());
        assert!(w.tick().is_empty());
    }

    #[test]
    fn multi_watch_isolates_sessions_on_navigation_and_reload() {
        let mut w = MultiWatch::new(std::env::temp_dir().join(format!("dmm_fast_watch_test_multi_{}", std::process::id())));
        w.on_cdp(
            1,
            "Network.requestWillBeSent",
            &json!({
                "requestId": "r1",
                "type": "XHR",
                "request": { "url": "https://api.example-game.jp/battle" }
            }),
        );
        w.on_cdp(
            2,
            "Network.requestWillBeSent",
            &json!({
                "requestId": "r2",
                "type": "XHR",
                "request": { "url": "https://api.other-game.jp/status" }
            }),
        );
        w.on_navigated(2, "https://play.games.dmm.com/game/kancolle");
        assert_eq!(w.sessions[&1].pending.len(), 1);
        assert!(w.sessions[&2].pending.is_empty());
    }

    #[test]
    fn secrets_are_masked_in_logs() {
        let line = r#"{"path":"/api?api_token=abc123&x=1","cookie":"SESS=zzz","text":"tokens left 3","auth=":""}"#;
        let m = mask_secrets(line);
        assert!(!m.contains("abc123"), "{m}");
        assert!(m.contains("api_token=***&x=1"), "{m}");
        assert!(!m.contains("SESS=zzz"), "{m}");
        // ただの言葉（tokens left）はそのまま
        assert!(m.contains("tokens left 3"), "{m}");
        if let Some(home) = std::env::var_os("USERPROFILE") {
            let h = home.to_string_lossy().into_owned();
            let j = json!({ "p": format!("{h}\\x.txt") }).to_string();
            assert!(!mask_secrets(&j).contains(&h.replace('\\', "\\\\")), "{}", mask_secrets(&j));
        }
    }

    #[test]
    fn keeps_at_most_max_log_files() {
        let tmp = crate::test_util::TestTempDir::new("dfp_logcount");
        fs::create_dir_all(&tmp).unwrap();
        for i in 0..5 {
            fs::write(tmp.join(format!("2026-01-0{}_00-00-00_1.jsonl", i + 1)), b"{}").unwrap();
        }
        assert_eq!(cleanup_by_count(&tmp, 3), 3);
        let left: Vec<String> = fs::read_dir(&tmp).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left.len(), 2);
        assert!(left.iter().any(|n| n.starts_with("2026-01-05")));
    }

    #[test]
    fn cleanup_old_logs_keeps_today() {
        let tmp = crate::test_util::TestTempDir::new("dmm_fast_log_clean_test");
        let _ = fs::create_dir_all(&tmp);
        let (today, _) = now_local();
        let today_file = tmp.join(format!("{today}.jsonl"));
        let _ = fs::write(&today_file, "{}\n");
        assert_eq!(cleanup_old_logs(&tmp, 30), 0);
        assert!(today_file.exists());
    }

    #[test]
    fn load_progress_tracks_counts_bytes_oopif_and_reset() {
        let mut w = MultiWatch::new(std::env::temp_dir().join(format!("dfp_load_prog_{}", std::process::id())));
        w.on_cdp(1, "Network.requestWillBeSent", &json!({
            "requestId": "a1", "type": "Image",
            "request": { "url": "https://cdn.example.jp/a1.png" }
        }));
        w.on_cdp(1, "Network.requestWillBeSent", &json!({
            "requestId": "a2", "type": "Script",
            "request": { "url": "https://cdn.example.jp/a2.js" }
        }));
        w.on_cdp(1, "Network.requestWillBeSent", &json!({
            "requestId": "ad", "type": "Script",
            "request": { "url": "https://www.googletagmanager.com/gtm.js" }
        }));
        let lp = w.load_progress();
        assert_eq!(lp[&1].done, 0);
        assert_eq!(lp[&1].total, 2);
        assert_eq!(lp[&1].active, 2);

        w.on_cdp(1, "Network.dataReceived", &json!({ "requestId": "a1", "encodedDataLength": 4096, "dataLength": 4096 }));
        w.on_cdp(1, "Network.loadingFinished", &json!({ "requestId": "a1", "encodedDataLength": 8192 }));
        let lp2 = w.load_progress();
        assert_eq!(lp2[&1].done, 1);
        assert_eq!(lp2[&1].total, 2);
        assert_eq!(lp2[&1].active, 1);
        assert_eq!(lp2[&1].loaded_kb, 8);

        w.on_cdp(1, "Network.requestWillBeSent", &json!({
            "requestId": "doc1", "type": "Document",
            "request": { "url": "https://osapi.games.dmm.com/gadgets/ifr?aid=1" }
        }));
        w.on_cdp(1, "Network.responseReceived", &json!({
            "requestId": "doc1",
            "response": { "status": 200, "headers": { "Content-Length": "1024" } }
        }));
        w.on_cdp(1, "Network.loadingFinished", &json!({ "requestId": "a2", "encodedDataLength": 2048 }));
        let lp3 = w.load_progress();
        assert_eq!(lp3[&1].done, 3);
        assert_eq!(lp3[&1].total, 3);
        assert_eq!(lp3[&1].active, 0);

        w.on_navigated(1, "https://play.games.dmm.com/game/kancolle");
        assert!(w.load_progress().is_empty());
    }
}
