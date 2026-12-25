//! 確認の通信（CORS のプリフライト）を PC の中で返して、ゲームのボタンの反応を速くする。
//!
//! ゲームの API サーバーが `Access-Control-Max-Age` を付けないと、ブラウザは確認の答えを 5 秒しか覚えない。
//! そのため API を呼ぶたびに、本体の通信の前に確認の通信（OPTIONS）で 1 往復待つ
//! （実測：アイギスの神殿で 3 回・各 約 35 ms）。公式のアプリ版も同じ待ちがある。
//!
//! ここでは同じホスト・同じ要求の確認について、1 回目だけサーバーへ送って答えを覚え（2 時間）、
//! 2 回目からはその答えをその場で返す。返す中身はサーバーの答えそのまま（足すのは max-age だけ）なので、
//! 許される範囲は変わらない。本体の通信（POST など）はそのままサーバーへ送る。
//!
//! `Fetch` で見張るのは確認を送ってきたホストだけ（画像などの読み込みは見張らない）。
//! WebView2 からは別プロセスの iframe の Fetch が効かない（2026-12-06 実測）ため、この機能が ON の間は
//! ゲームの iframe を外枠と同じプロセスで動かす（main.rs の browser_args）。念のため別プロセスの iframe にも
//! `Target.setAutoAttach`（flatten）でつなぐ（ホストを見つけるための Network はつながる）。

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2DevToolsProtocolEventReceivedEventArgs2, ICoreWebView2_11,
};
use webview2_com::{CallDevToolsProtocolMethodCompletedHandler, DevToolsProtocolEventReceivedEventHandler};
use windows::core::{Interface, HSTRING, PWSTR};
use windows::Win32::System::Com::CoTaskMemFree;

/// 覚えた答えを使う時間（Chromium が max-age を受け付ける上限と同じ 2 時間）
const KEEP: Duration = Duration::from_secs(2 * 3600);
/// 確認を送るホストを探す時間（見つけたホストはファイルに残すので、次からは最初から速い）
const LEARN_WINDOW: Duration = Duration::from_secs(15 * 60);
const MAX_HOSTS: usize = 32;
const MAX_ANSWERS: usize = 256;
const HOSTS_FILE: &str = "fast_cors_hosts.json";
/// 前の起動で覚えた答え。起動直後の 1 回目の確認もその場で返すために残す
const ANSWERS_FILE: &str = "fast_cors_answers.json";
/// 残した答えを使う期間。2 時間を過ぎた答えは 1 回の起動で 1 度だけ使い、次の確認でサーバーから取り直す
const SAVED_KEEP_SECS: u64 = 7 * 24 * 3600;

static ENABLED: AtomicBool = AtomicBool::new(true);
static HITS: AtomicU64 = AtomicU64::new(0);
static SAVED_MS: AtomicU64 = AtomicU64::new(0);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// 本日の OPTIONS 削減回数・推定短縮ミリ秒
pub fn stats() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), SAVED_MS.load(Ordering::Relaxed))
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// 覚えた答え
struct Answer {
    code: i64,
    hdrs: Vec<Value>,
    /// 2 時間の数え始め。None は前の起動から残った 2 時間より古い答え
    fresh_from: Option<Instant>,
    /// サーバーから受け取った時刻（UNIX 秒）
    at: u64,
    /// 古い答えをこの起動で使ったか
    used: bool,
}

/// 確認の答えを覚える部分（WebView2 に触れないのでテストできる）
#[derive(Default)]
pub struct Learner {
    hosts: Vec<String>,
    answers: HashMap<String, Answer>,
    /// 覚えた答えが変わった（ファイルへ書く）
    answers_dirty: bool,
    pending_start: HashMap<String, Instant>,
    host_rtt_ms: HashMap<String, u64>,
    hits: u64,
    saved_ms: u64,
}

fn header<'a>(obj: &'a Value, name: &str) -> &'a str {
    obj.as_object()
        .and_then(|m| m.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)))
        .and_then(|(_, v)| v.as_str())
        .unwrap_or("")
}

pub fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    (!host.is_empty() && host.len() <= 253).then_some(host)
}

impl Learner {
    #[cfg(test)]
    pub fn with_hosts(hosts: Vec<String>) -> Self {
        let mut l = Learner::default();
        for h in hosts {
            l.add_host(&h);
        }
        l
    }

    pub fn hosts(&self) -> &[String] {
        &self.hosts
    }

    pub fn remove_host(&mut self, host: &str) -> bool {
        let h = host.trim().to_ascii_lowercase();
        let before = self.hosts.len();
        self.hosts.retain(|x| x != &h);
        if self.hosts.len() != before {
            let prefix = format!("{h}|");
            self.answers.retain(|k, _| !k.starts_with(&prefix));
            true
        } else {
            false
        }
    }

    pub fn clear_hosts(&mut self) {
        self.hosts.clear();
        self.answers.clear();
    }

    #[cfg(test)]
    pub fn stats(&self) -> (u64, u64) {
        (self.hits, self.saved_ms)
    }

    /// 前の起動で覚えた答えを読み込む（見張っているホストの分だけ）
    pub fn load_answers(&mut self, v: &Value, unix: u64, now: Instant) {
        for a in v.as_array().into_iter().flatten().take(MAX_ANSWERS) {
            let (Some(k), Some(code), Some(at), Some(hdrs)) =
                (a["key"].as_str(), a["code"].as_i64(), a["at"].as_u64(), a["headers"].as_array())
            else {
                continue;
            };
            let host = k.split('|').next().unwrap_or("");
            // 時計が戻っているとき（未来の時刻）も使わない
            let Some(age) = unix.checked_sub(at).filter(|s| *s < SAVED_KEEP_SECS) else { continue };
            if !(200..300).contains(&code) || !self.hosts.iter().any(|h| h == host) {
                continue;
            }
            let hdrs = hdrs.iter().filter(|h| is_cors_header(h["name"].as_str().unwrap_or(""))).cloned().collect();
            let fresh_from = (age < KEEP.as_secs()).then(|| now.checked_sub(Duration::from_secs(age))).flatten();
            self.answers.insert(k.to_string(), Answer { code, hdrs, fresh_from, at, used: false });
        }
    }

    pub fn answers_json(&self) -> Value {
        Value::Array(
            self.answers.iter().map(|(k, a)| json!({ "key": k, "code": a.code, "at": a.at, "headers": a.hdrs })).collect(),
        )
    }

    /// その場で返せる答え。新しい答えは何度でも、古い答えは 1 度だけ
    fn answer_for(&mut self, key: &str, now: Instant) -> Option<(i64, Vec<Value>)> {
        let a = self.answers.get_mut(key)?;
        match a.fresh_from {
            Some(t) if now.duration_since(t) < KEEP => {}
            None if !a.used => a.used = true,
            _ => return None,
        }
        Some((a.code, a.hdrs.clone()))
    }

    /// 確認を送るホストを足す。新しく足したら true
    pub fn add_host(&mut self, host: &str) -> bool {
        let h = host.trim().to_ascii_lowercase();
        if h.is_empty() || h.contains(['*', '/', ' ']) || self.hosts.contains(&h) || self.hosts.len() >= MAX_HOSTS {
            return false;
        }
        self.hosts.push(h);
        true
    }

    /// Fetch.enable の patterns
    pub fn patterns(&self) -> Value {
        Value::Array(
            self.hosts
                .iter()
                .map(|h| json!({ "urlPattern": format!("*://{h}/*"), "requestStage": "Request" }))
                .collect(),
        )
    }

    /// 同じ答えを使ってよい確認の組（ホスト・本体のメソッド・本体のヘッダー・送り元）
    fn key(req: &Value) -> Option<String> {
        let host = host_of(req["url"].as_str()?)?;
        let h = &req["headers"];
        let mut hdrs: Vec<String> = header(h, "access-control-request-headers")
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        hdrs.ssort();
        hdrs.dedup();
        Some(format!(
            "{host}|{}|{}|{}",
            header(h, "access-control-request-method").to_ascii_uppercase(),
            hdrs.join(","),
            header(h, "origin")
        ))
    }

    /// Fetch.requestPaused への返事（メソッド名と引数）。どんな入力でも必ず先へ進める返事を返す
    pub fn on_paused(&mut self, p: &Value, now: Instant) -> (&'static str, Value) {
        let rid = p["requestId"].clone();
        let rid_s = rid.as_str().unwrap_or("");
        let req = &p["request"];
        let is_options = req["method"].as_str() == Some("OPTIONS");
        if let Some(reason) = p["responseErrorReason"].as_str() {
            if !rid_s.is_empty() {
                self.pending_start.remove(rid_s);
            }
            return ("Fetch.failRequest", json!({ "requestId": rid, "errorReason": reason }));
        }
        if let Some(code) = p["responseStatusCode"].as_i64() {
            let rtt = (!rid_s.is_empty())
                .then(|| self.pending_start.remove(rid_s))
                .flatten()
                .map(|t0| now.duration_since(t0).as_millis() as u64);
            if let (Some(ms), Some(host)) = (rtt, req["url"].as_str().and_then(host_of)) {
                self.host_rtt_ms.insert(host, ms.clamp(1, 5000));
            }
            // 応答の段階（1 回目の確認だけここへ来る）：答えを覚えて、ブラウザにも長く覚えさせる
            let mut hdrs: Vec<Value> = p["responseHeaders"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|h| !h["name"].as_str().unwrap_or("").eq_ignore_ascii_case("access-control-max-age"))
                .collect();
            let allowed = hdrs
                .iter()
                .any(|h| h["name"].as_str().unwrap_or("").eq_ignore_ascii_case("access-control-allow-origin"));
            if is_options && (200..300).contains(&code) && allowed {
                hdrs.push(json!({ "name": "access-control-max-age", "value": "7200" }));
                if let Some(k) = Self::key(req) {
                    let cached_hdrs: Vec<Value> = hdrs
                        .iter()
                        .filter(|h| is_cors_header(h["name"].as_str().unwrap_or("")))
                        .cloned()
                        .collect();
                    self.answers.retain(|_, v| v.fresh_from.is_none_or(|t| now.duration_since(t) < KEEP));
                    // いっぱいのときは一番古い答えを捨てる（古い答えが居座って、新しい答えを覚えられなくなるのを防ぐ）
                    if self.answers.len() >= MAX_ANSWERS && !self.answers.contains_key(&k) {
                        if let Some(old) = self.answers.iter().min_by_key(|(_, a)| a.at).map(|(k, _)| k.clone()) {
                            self.answers.remove(&old);
                        }
                    }
                    self.answers.insert(k, Answer { code, hdrs: cached_hdrs, fresh_from: Some(now), at: unix_now(), used: false });
                    self.answers_dirty = true;
                }
                return ("Fetch.continueResponse", json!({ "requestId": rid, "responseCode": code, "responseHeaders": hdrs }));
            }
            return ("Fetch.continueResponse", json!({ "requestId": rid }));
        }
        if is_options {
            if let Some((code, hdrs)) = Self::key(req).and_then(|k| self.answer_for(&k, now)) {
                let est = req["url"]
                    .as_str()
                    .and_then(host_of)
                    .and_then(|h| self.host_rtt_ms.get(&h).copied())
                    .unwrap_or(35);
                self.hits += 1;
                self.saved_ms += est;
                HITS.fetch_add(1, Ordering::Relaxed);
                SAVED_MS.fetch_add(est, Ordering::Relaxed);
                return (
                    "Fetch.fulfillRequest",
                    json!({ "requestId": rid, "responseCode": code, "responseHeaders": hdrs, "body": "" }),
                );
            }
            if !rid_s.is_empty() && self.pending_start.len() < 128 {
                self.pending_start.insert(rid_s.to_string(), now);
            }
            return ("Fetch.continueRequest", json!({ "requestId": rid, "interceptResponse": true }));
        }
        ("Fetch.continueRequest", json!({ "requestId": rid }))
    }
}

fn is_cors_header(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.starts_with("access-control-") || low == "vary"
}

struct Core {
    id: u64,
    c11: ICoreWebView2_11,
    /// つないだ iframe のセッション
    sessions: Vec<String>,
    born: Instant,
    net_on: bool,
    own_root_net: bool,
}

#[derive(Default)]
struct St {
    learner: Learner,
    dir: Option<PathBuf>,
    cores: Vec<Core>,
    next_id: u64,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

/// 保存先と、最初から見張るホスト（アイギスの API など）
pub fn set_dir(dir: PathBuf, seeds: &[&str]) {
    let saved: Vec<String> = crate::config::read_json(&dir.join(HOSTS_FILE))
        .and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()))
        .unwrap_or_default();
    ST.with(|st| {
        let mut st = st.borrow_mut();
        for h in seeds.iter().map(|s| s.to_string()).chain(saved) {
            st.learner.add_host(&h);
        }
        if let Some(v) = crate::config::read_json(&dir.join(ANSWERS_FILE)) {
            st.learner.load_answers(&v, unix_now(), Instant::now());
        }
        st.dir = Some(dir);
    });
}

fn save(st: &St) {
    if let Some(d) = &st.dir {
        let val = crate::jsonm::ToJsonVal::to_json_val(st.learner.hosts());
        if let Ok(text) = serde_json::to_string_pretty(&val) {
            crate::bg_worker::write(d.join(HOSTS_FILE), text.into_bytes());
        }
    }
}

fn save_answers(st: &mut St) {
    st.learner.answers_dirty = false;
    if let Some(d) = &st.dir {
        crate::bg_worker::write(d.join(ANSWERS_FILE), st.learner.answers_json().to_string().into_bytes());
    }
}

pub fn list_hosts() -> Vec<String> {
    ST.with(|st| st.borrow().learner.hosts().to_vec())
}

fn push_patterns_all(st: &St) -> Vec<(ICoreWebView2_11, String, &'static str, Value)> {
    let pats = st.learner.patterns();
    let empty = pats.as_array().map(|a| a.is_empty()).unwrap_or(true);
    let method = if empty { "Fetch.disable" } else { "Fetch.enable" };
    let params = if empty { json!({}) } else { json!({ "patterns": pats }) };
    let mut out = Vec::new();
    for c in &st.cores {
        out.push((c.c11.clone(), String::new(), method, params.clone()));
        for s in &c.sessions {
            out.push((c.c11.clone(), s.clone(), method, params.clone()));
        }
    }
    out
}

pub fn remove_host(host: &str) {
    let out = ST.with(|st| {
        let mut st = st.borrow_mut();
        if !st.learner.remove_host(host) {
            return Vec::new();
        }
        save(&st);
        save_answers(&mut st);
        push_patterns_all(&st)
    });
    for (c, s, m, p) in out {
        send(&c, &s, m, &p);
    }
}

pub fn clear_hosts() {
    let out = ST.with(|st| {
        let mut st = st.borrow_mut();
        st.learner.clear_hosts();
        save(&st);
        save_answers(&mut st);
        push_patterns_all(&st)
    });
    for (c, s, m, p) in out {
        send(&c, &s, m, &p);
    }
}

unsafe fn take_pwstr(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

/// 調べ用：FAST_CORS_LOG を付けて起動したときだけ、届いたもの・送ったものを書く
fn dbg(line: &str) {
    use std::io::Write;
    static ON: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    if let Some(p) = ON.get_or_init(|| std::env::var_os("FAST_CORS_LOG").map(PathBuf::from)) {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn send(c11: &ICoreWebView2_11, session: &str, method: &str, params: &Value) {
    let m = HSTRING::from(method);
    let p = HSTRING::from(params.to_string());
    let what = format!("{method} @{session}");
    let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |r, json| {
        if r.is_err() || json.contains("\"error\"") {
            dbg(&format!("  ! {what} -> {r:?} {}", json.chars().take(200).collect::<String>()));
        }
        Ok(())
    }));
    dbg(&format!("> {method} @{session} {}", params.to_string().chars().take(160).collect::<String>()));
    unsafe {
        let r = if session.is_empty() {
            c11.CallDevToolsProtocolMethod(&m, &p, &done)
        } else {
            c11.CallDevToolsProtocolMethodForSession(&HSTRING::from(session), &m, &p, &done)
        };
        if let Err(e) = r {
            dbg(&format!("  ! call failed {e:?}"));
        }
    }
}

/// `Network.enable` に渡す引数（通信の見張り＝session.rs と共用）。
/// 何も渡さないと、ブラウザは「あとで中身を見せて」に備えて、届いたデータの写しをゲームのプロセスの中に
/// 最大 200 MB（1 件 20 MB まで）残し続ける。このアプリは通信の出入りだけを見て中身は読まないので、写しは残させない
/// （知らせの届き方は変わらない。2026-12-25 に Chromium 158 で確かめた）
pub fn network_params() -> Value {
    json!({ "maxTotalBufferSize": 0, "maxResourceBufferSize": 0, "maxPostDataSize": 0 })
}

fn auto_attach() -> Value {
    json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true })
}

/// ゲームの WebView2 につなぐ（作った直後に 1 回）
pub fn install(core: &ICoreWebView2, cdp_watch_on: bool) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Ok(c11) = core.cast::<ICoreWebView2_11>() else { return };
    let raw = c11.as_raw();
    if ST.with(|st| st.borrow().cores.iter().any(|c| c.c11.as_raw() == raw)) {
        return;
    }
    let own_root_net = !cdp_watch_on;
    let (id, pats) = ST.with(|st| {
        let mut st = st.borrow_mut();
        st.next_id += 1;
        let id = st.next_id;
        st.cores.push(Core { id, c11: c11.clone(), sessions: Vec::new(), born: Instant::now(), net_on: true, own_root_net });
        (id, st.learner.patterns())
    });
    for ev in ["Target.attachedToTarget", "Target.detachedFromTarget", "Fetch.requestPaused", "Network.requestWillBeSent"] {
        subscribe(core, ev, id);
    }
    send(&c11, "", "Target.setAutoAttach", &auto_attach());
    if own_root_net {
        send(&c11, "", "Network.enable", &network_params());
    }
    if pats.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
        send(&c11, "", "Fetch.enable", &json!({ "patterns": pats }));
    }
}

/// セッション終了・無効化時に Fetch を止めて COM 参照を手放す
pub fn uninstall(core: &ICoreWebView2) {
    let Ok(c11) = core.cast::<ICoreWebView2_11>() else { return };
    let raw = c11.as_raw();
    let removed: Option<Core> = ST.with(|st| {
        let mut st = st.borrow_mut();
        let pos = st.cores.iter().position(|c| c.c11.as_raw() == raw)?;
        Some(st.cores.swap_remove(pos))
    });
    if let Some(c) = removed {
        let empty = json!({});
        send(&c.c11, "", "Fetch.disable", &empty);
        if c.own_root_net && c.net_on {
            send(&c.c11, "", "Network.disable", &empty);
        }
        for s in &c.sessions {
            send(&c.c11, s, "Fetch.disable", &empty);
            if c.net_on {
                send(&c.c11, s, "Network.disable", &empty);
            }
        }
    }
}

fn subscribe(core: &ICoreWebView2, method: &'static str, id: u64) {
    let Ok(rx) = (unsafe { core.GetDevToolsProtocolEventReceiver(&HSTRING::from(method)) }) else { return };
    let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            let mut ptr = PWSTR::null();
            let json = if unsafe { args.ParameterObjectAsJson(&mut ptr) }.is_ok() { unsafe { take_pwstr(ptr) } } else { String::new() };
            let session = args
                .cast::<ICoreWebView2DevToolsProtocolEventReceivedEventArgs2>()
                .ok()
                .map(|a2| {
                    let mut p = PWSTR::null();
                    if unsafe { a2.SessionId(&mut p) }.is_ok() { unsafe { take_pwstr(p) } } else { String::new() }
                })
                .unwrap_or_default();
            // 知りたいのは確認（OPTIONS）の通信だけ。ほかの通信は UI スレッドで JSON を読まない（素材の多いゲームで効く）
            let v: Value = if needs_parse(method, &json) { serde_json::from_str(&json).unwrap_or(Value::Null) } else { Value::Null };
            dbg(&format!("< {method} @{session} {}", json.chars().take(160).collect::<String>()));
            on_event(id, method, &session, &v);
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        if rx.add_DevToolsProtocolEventReceived(&handler, &mut token).is_ok() {
            crate::session::keep_hook(core, crate::session::Hook::DevTools(rx, token));
        }
    }
}

/// 中身まで読む必要がある知らせか。読まない知らせは空の値で `on_event` に渡す（見張りを終える時刻の判断だけに使う）
fn needs_parse(method: &str, json: &str) -> bool {
    method != "Network.requestWillBeSent" || json.contains("\"OPTIONS\"")
}

fn on_event(id: u64, method: &str, session: &str, p: &Value) {
    // 返事は借用を外してから送る
    let mut out: Vec<(ICoreWebView2_11, String, &'static str, Value)> = Vec::new();
    ST.with(|st| {
        let mut st = st.borrow_mut();
        let st = &mut *st;
        let now = Instant::now();
        let Some(ci) = st.cores.iter().position(|c| c.id == id) else { return };
        match method {
            "Fetch.requestPaused" => {
                if !ENABLED.load(Ordering::Relaxed) {
                    let rid = &p["requestId"];
                    let (m, params) = if let Some(reason) = p["responseErrorReason"].as_str() {
                        ("Fetch.failRequest", json!({ "requestId": rid, "errorReason": reason }))
                    } else if p["responseStatusCode"].as_i64().is_some() {
                        ("Fetch.continueResponse", json!({ "requestId": rid }))
                    } else {
                        ("Fetch.continueRequest", json!({ "requestId": rid }))
                    };
                    out.push((st.cores[ci].c11.clone(), session.to_string(), m, params));
                    return;
                }
                let (m, params) = st.learner.on_paused(p, now);
                out.push((st.cores[ci].c11.clone(), session.to_string(), m, params));
                if st.learner.answers_dirty {
                    save_answers(st);
                }
            }
            "Target.attachedToTarget" => {
                let s2 = p["sessionId"].as_str().unwrap_or("").to_string();
                let kind = p["targetInfo"]["type"].as_str().unwrap_or("");
                if s2.is_empty() || !(kind == "iframe" || kind == "page") {
                    return;
                }
                let pats = st.learner.patterns();
                let c = &mut st.cores[ci];
                if c.net_on && now.duration_since(c.born) > LEARN_WINDOW {
                    c.net_on = false;
                    if c.own_root_net {
                        out.push((c.c11.clone(), String::new(), "Network.disable", json!({})));
                    }
                    for s in &c.sessions {
                        out.push((c.c11.clone(), s.clone(), "Network.disable", json!({})));
                    }
                }
                out.push((c.c11.clone(), s2.clone(), "Target.setAutoAttach", auto_attach()));
                if pats.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
                    out.push((c.c11.clone(), s2.clone(), "Fetch.enable", json!({ "patterns": pats })));
                }
                if c.net_on {
                    out.push((c.c11.clone(), s2.clone(), "Network.enable", network_params()));
                }
                if !c.sessions.contains(&s2) {
                    c.sessions.push(s2);
                }
            }
            "Target.detachedFromTarget" => {
                let s2 = p["sessionId"].as_str().unwrap_or("");
                st.cores[ci].sessions.retain(|s| s != s2);
            }
            "Network.requestWillBeSent" => {
                // 確認の通信を送ったホストを覚えて、全部のゲームで見張る
                if p["request"]["method"].as_str() != Some("OPTIONS") {
                    let c = &mut st.cores[ci];
                    if c.net_on && now.duration_since(c.born) > LEARN_WINDOW {
                        c.net_on = false;
                        if c.own_root_net {
                            out.push((c.c11.clone(), String::new(), "Network.disable", json!({})));
                        }
                        for s in &c.sessions {
                            out.push((c.c11.clone(), s.clone(), "Network.disable", json!({})));
                        }
                    }
                    return;
                }
                let Some(host) = p["request"]["url"].as_str().and_then(host_of) else { return };
                if !st.learner.add_host(&host) {
                    return;
                }
                save(st);
                let pats = json!({ "patterns": st.learner.patterns() });
                for c in &st.cores {
                    out.push((c.c11.clone(), String::new(), "Fetch.enable", pats.clone()));
                    for s in &c.sessions {
                        out.push((c.c11.clone(), s.clone(), "Fetch.enable", pats.clone()));
                    }
                }
            }
            _ => {}
        }
    });
    for (c, s, m, params) in out {
        send(&c, &s, m, &params);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 通信の中身の写しを残させない（消すと 1 ゲームあたり最大 200 MB 増える）
    #[test]
    fn network_watch_keeps_no_bodies() {
        let p = network_params();
        assert_eq!(p["maxTotalBufferSize"], 0);
        assert_eq!(p["maxResourceBufferSize"], 0);
    }

    #[test]
    fn only_preflights_are_parsed() {
        let ev = "Network.requestWillBeSent";
        assert!(needs_parse(ev, r#"{"requestId":"1","request":{"url":"https://a.example/x","method":"OPTIONS"}}"#));
        assert!(!needs_parse(ev, r#"{"requestId":"1","request":{"url":"https://a.example/x.png","method":"GET"}}"#));
        assert!(needs_parse("Fetch.requestPaused", r#"{"requestId":"1"}"#));
    }

    fn preflight(url: &str) -> Value {
        json!({ "url": url, "method": "OPTIONS", "headers": {
            "Access-Control-Request-Method": "POST",
            "Access-Control-Request-Headers": "content-type",
            "Origin": "https://game.example"
        }})
    }

    #[test]
    fn answers_survive_a_restart_and_old_ones_are_used_once() {
        let t = Instant::now();
        let mut a = Learner::with_hosts(vec!["api.example".into()]);
        let req = json!({ "requestId": "1", "request": preflight("https://api.example/x") });
        assert_eq!(a.on_paused(&req, t).0, "Fetch.continueRequest");
        let mut resp = req.clone();
        resp["responseStatusCode"] = json!(204);
        resp["responseHeaders"] = json!([
            { "name": "Access-Control-Allow-Origin", "value": "https://game.example" },
            { "name": "Set-Cookie", "value": "secret=1" }
        ]);
        a.on_paused(&resp, t);
        assert!(a.answers_dirty);
        let saved = a.answers_json();
        assert!(!saved.to_string().contains("secret"), "許可の答え以外は残さない");
        let at = saved[0]["at"].as_u64().unwrap();

        // すぐ次の起動：何度でも返す
        let mut b = Learner::with_hosts(vec!["api.example".into()]);
        b.load_answers(&saved, at + 60, t);
        assert_eq!(b.on_paused(&req, t).0, "Fetch.fulfillRequest");
        assert_eq!(b.on_paused(&req, t).0, "Fetch.fulfillRequest");
        // 翌日の起動：1 度だけ返して、次はサーバーへ聞き直す
        let mut c = Learner::with_hosts(vec!["api.example".into()]);
        c.load_answers(&saved, at + 24 * 3600, t);
        assert_eq!(c.on_paused(&req, t).0, "Fetch.fulfillRequest");
        assert_eq!(c.on_paused(&req, t).0, "Fetch.continueRequest");
        // 7 日より古い・見張っていないホスト・未来の時刻は使わない
        for (hosts, unix) in [(vec!["api.example".to_string()], at + 8 * 24 * 3600), (vec!["other.example".to_string()], at + 60), (vec!["api.example".to_string()], at - 60)] {
            let mut d = Learner::with_hosts(hosts);
            d.load_answers(&saved, unix, t);
            assert_eq!(d.on_paused(&req, t).0, "Fetch.continueRequest");
        }
    }

    #[test]
    fn a_full_store_drops_the_oldest_answer() {
        let t = Instant::now();
        let mut l = Learner::with_hosts(vec!["api.example".into()]);
        let old: Vec<Value> = (0..MAX_ANSWERS)
            .map(|i| json!({ "key": format!("api.example|GET|x{i}|https://game.example"), "code": 204, "at": 1000 + i, "headers": [] }))
            .collect();
        l.load_answers(&Value::Array(old), 1000 + 24 * 3600, t);
        assert_eq!(l.answers.len(), MAX_ANSWERS);
        let req = json!({ "requestId": "1", "request": preflight("https://api.example/x") });
        l.on_paused(&req, t);
        let mut resp = req.clone();
        resp["responseStatusCode"] = json!(204);
        resp["responseHeaders"] = json!([{ "name": "Access-Control-Allow-Origin", "value": "https://game.example" }]);
        l.on_paused(&resp, t);
        assert_eq!(l.answers.len(), MAX_ANSWERS);
        assert!(!l.answers.contains_key("api.example|GET|x0|https://game.example"), "一番古い答えを捨てる");
        assert_eq!(l.on_paused(&req, t).0, "Fetch.fulfillRequest", "新しい答えは覚える");
    }

    #[test]
    fn first_preflight_goes_to_server_then_answered_locally() {
        let mut l = Learner::with_hosts(vec!["api.example".into()]);
        let t = Instant::now();
        let req = preflight("https://api.example/a1");
        let (m, p) = l.on_paused(&json!({ "requestId": "1", "request": req }), t);
        assert_eq!(m, "Fetch.continueRequest");
        assert_eq!(p["interceptResponse"], true);
        // サーバーの答えを覚えて、max-age を 7200 に差し替える
        let resp = json!({ "requestId": "1", "request": req, "responseStatusCode": 200, "responseHeaders": [
            { "name": "access-control-allow-origin", "value": "*" },
            { "name": "Access-Control-Max-Age", "value": "5" }
        ]});
        let (m, p) = l.on_paused(&resp, t);
        assert_eq!(m, "Fetch.continueResponse");
        let hs = p["responseHeaders"].as_array().unwrap();
        assert_eq!(hs.iter().filter(|h| h["name"].as_str().unwrap().eq_ignore_ascii_case("access-control-max-age")).count(), 1);
        assert!(hs.iter().any(|h| h["value"] == "7200"));
        // 同じホストの別の URL は、その場で同じ答え
        let (m, p) = l.on_paused(&json!({ "requestId": "2", "request": preflight("https://api.example/b2") }), t + Duration::from_secs(60));
        assert_eq!(m, "Fetch.fulfillRequest");
        assert_eq!(p["responseCode"], 200);
        assert_eq!(p["requestId"], "2");
        // 2 時間たったらまたサーバーへ
        let (m, _) = l.on_paused(&json!({ "requestId": "3", "request": preflight("https://api.example/c3") }), t + KEEP + Duration::from_secs(1));
        assert_eq!(m, "Fetch.continueRequest");
    }

    #[test]
    fn different_request_headers_or_origin_are_not_reused() {
        let mut l = Learner::default();
        let t = Instant::now();
        let req = preflight("https://api.example/a");
        let resp = json!({ "requestId": "1", "request": req, "responseStatusCode": 204, "responseHeaders": [{ "name": "Access-Control-Allow-Origin", "value": "*" }] });
        l.on_paused(&resp, t);
        let mut other = preflight("https://api.example/a");
        other["headers"]["Access-Control-Request-Headers"] = json!("content-type, x-token");
        assert_eq!(l.on_paused(&json!({ "requestId": "2", "request": other }), t).0, "Fetch.continueRequest");
        let mut other = preflight("https://api.example/a");
        other["headers"]["Origin"] = json!("https://evil.example");
        assert_eq!(l.on_paused(&json!({ "requestId": "3", "request": other }), t).0, "Fetch.continueRequest");
        // ヘッダーの並びと大文字小文字は気にしない
        let mut same = preflight("https://api.example/z");
        same["headers"]["Access-Control-Request-Headers"] = json!("Content-Type");
        assert_eq!(l.on_paused(&json!({ "requestId": "4", "request": same }), t).0, "Fetch.fulfillRequest");
    }

    #[test]
    fn refused_or_failed_preflight_is_not_remembered() {
        let mut l = Learner::default();
        let t = Instant::now();
        let req = preflight("https://api.example/a");
        let (_, p) = l.on_paused(&json!({ "requestId": "1", "request": req, "responseStatusCode": 403, "responseHeaders": [] }), t);
        assert!(p.get("responseHeaders").is_none());
        let (_, _) = l.on_paused(&json!({ "requestId": "2", "request": req, "responseStatusCode": 200, "responseHeaders": [] }), t);
        assert_eq!(l.on_paused(&json!({ "requestId": "3", "request": req }), t).0, "Fetch.continueRequest");
    }

    #[test]
    fn other_requests_pass_through_and_garbage_still_continues() {
        let mut l = Learner::default();
        let (m, p) = l.on_paused(&json!({ "requestId": "9", "request": { "url": "https://api.example/x", "method": "POST", "headers": {} } }), Instant::now());
        assert_eq!(m, "Fetch.continueRequest");
        assert!(p.get("interceptResponse").is_none());
        let (m, _) = l.on_paused(&json!({ "requestId": "10" }), Instant::now());
        assert_eq!(m, "Fetch.continueRequest");
    }

    #[test]
    fn hosts_are_cleaned_and_limited() {
        let mut l = Learner::default();
        assert!(l.add_host("Millennium-War.net"));
        assert!(!l.add_host("millennium-war.net"));
        assert!(!l.add_host("*.evil"));
        assert!(!l.add_host(""));
        assert_eq!(l.patterns()[0]["urlPattern"], "*://millennium-war.net/*");
        assert_eq!(host_of("https://A.example:443/p?q").as_deref(), Some("a.example:443"));
        for i in 0..40 {
            l.add_host(&format!("h{i}.example"));
        }
        assert_eq!(l.hosts().len(), MAX_HOSTS);
    }

    #[test]
    fn failed_preflight_network_error_uses_fail_request() {
        let mut l = Learner::default();
        let req = preflight("https://api.example/a");
        let (m, p) = l.on_paused(
            &json!({ "requestId": "1", "request": req, "responseErrorReason": "TimedOut" }),
            Instant::now(),
        );
        assert_eq!(m, "Fetch.failRequest");
        assert_eq!(p["errorReason"], "TimedOut");
    }

    #[test]
    fn cached_fulfill_keeps_only_cors_headers() {
        let mut l = Learner::with_hosts(vec!["api.example".into()]);
        let t = Instant::now();
        let req = preflight("https://api.example/a1");
        let resp = json!({
            "requestId": "1",
            "request": req,
            "responseStatusCode": 200,
            "responseHeaders": [
                { "name": "Access-Control-Allow-Origin", "value": "*" },
                { "name": "Vary", "value": "Origin" },
                { "name": "Content-Length", "value": "99" },
                { "name": "Content-Encoding", "value": "gzip" },
                { "name": "Set-Cookie", "value": "a=1" }
            ]
        });
        let (m, p) = l.on_paused(&resp, t);
        assert_eq!(m, "Fetch.continueResponse");
        assert!(p["responseHeaders"].as_array().unwrap().iter().any(|h| h["name"] == "Content-Length"));
        let (m, p) = l.on_paused(&json!({ "requestId": "2", "request": preflight("https://api.example/b2") }), t);
        assert_eq!(m, "Fetch.fulfillRequest");
        let names: Vec<String> = p["responseHeaders"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|h| h["name"].as_str().map(|s| s.to_ascii_lowercase()))
            .collect();
        assert!(names.contains(&"access-control-allow-origin".to_string()));
        assert!(names.contains(&"access-control-max-age".to_string()));
        assert!(names.contains(&"vary".to_string()));
        assert!(!names.contains(&"content-length".to_string()));
        assert!(!names.contains(&"content-encoding".to_string()));
        assert!(!names.contains(&"set-cookie".to_string()));
    }

    #[test]
    fn stats_and_remove_host_work() {
        let mut l = Learner::with_hosts(vec!["api.example".into(), "cdn.example".into()]);
        let t = Instant::now();
        let req = preflight("https://api.example/x");
        l.on_paused(&json!({ "requestId": "r1", "request": req }), t);
        l.on_paused(
            &json!({
                "requestId": "r1",
                "request": req,
                "responseStatusCode": 200,
                "responseHeaders": [{ "name": "Access-Control-Allow-Origin", "value": "*" }]
            }),
            t + Duration::from_millis(42),
        );
        l.on_paused(&json!({ "requestId": "r2", "request": req }), t + Duration::from_secs(1));
        let (hits, ms) = l.stats();
        assert_eq!(hits, 1);
        assert_eq!(ms, 42);
        assert!(l.remove_host("api.example"));
        assert!(!l.remove_host("missing.example"));
        assert_eq!(l.hosts(), &["cdn.example".to_string()]);
        assert_eq!(l.on_paused(&json!({ "requestId": "r3", "request": req }), t + Duration::from_secs(2)).0, "Fetch.continueRequest");
    }
}
