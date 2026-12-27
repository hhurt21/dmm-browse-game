//! セッション管理（WebView2 生成・CDP/広告ブロック・Fキー・省メモリ API）および
//! 「全体管理ビュー（Multi-View）」のタイル配置計算。

use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use serde_json::Value;
use tao::event_loop::EventLoopProxy;
use tao::platform::windows::WindowExtWindows;
use tao::window::Window;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2Environment,
    ICoreWebView2ProcessFailedEventArgs2, ICoreWebView2_19, ICoreWebView2_2, ICoreWebView2_8,
    COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
    COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_UP, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL, COREWEBVIEW2_PROCESS_FAILED_KIND,
    COREWEBVIEW2_PROCESS_FAILED_REASON,
};
use webview2_com::{
    take_pwstr, AcceleratorKeyPressedEventHandler, CallDevToolsProtocolMethodCompletedHandler,
    DevToolsProtocolEventReceivedEventHandler, NavigationStartingEventHandler,
    ProcessFailedEventHandler, WebMessageReceivedEventHandler,
};
use windows::core::{Interface, HSTRING, PWSTR};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_MENU};
use wry::{
    BackgroundThrottlingPolicy, Rect, WebContext, WebView, WebViewBuilder,
    WebViewBuilderExtWindows, WebViewExtWindows,
};

use crate::{config, upscale, watch, winutil};

pub const MV_TOP_H: u32 = 62;
pub const MV_TOP_H_FULL: u32 = 10;
pub const MV_TILE_HDR_H: u32 = 32;
pub const MV_GAP: u32 = 6;

pub static GAME_ONLY: AtomicBool = AtomicBool::new(true);

pub const VK_F1: u32 = 0x70;
pub const VK_F4: u32 = 0x73;
pub const VK_F12: u32 = 0x7B;

const NETWORK_CDP_EVENTS: &[&str] = &[
    "Network.requestWillBeSent",
    "Network.responseReceived",
    "Network.dataReceived",
    "Network.loadingFinished",
    "Network.loadingFailed",
    "Network.requestServedFromCache",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WebViewId {
    Launcher,
    Session(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ViewMode {
    Launcher,
    Single(usize),
    MultiView,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MultiViewLayout {
    Auto,
    Cols2,
    Cols3,
    Spotlight,
}

impl MultiViewLayout {
    pub fn parse(s: &str) -> Self {
        match s {
            "cols2" => MultiViewLayout::Cols2,
            "cols3" => MultiViewLayout::Cols3,
            "spotlight" => MultiViewLayout::Spotlight,
            _ => MultiViewLayout::Auto,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TileRect {
    pub sid: usize,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub hdr_h: u32,
    pub spotlight: bool,
}

impl TileRect {
    pub fn game_y(self) -> i32 {
        self.y + self.hdr_h as i32
    }

    pub fn game_h(self) -> u32 {
        self.h.saturating_sub(self.hdr_h).max(80)
    }

    pub fn to_json(self) -> Value {
        json!({
            "sid": self.sid,
            "x": self.x,
            "y": self.y,
            "w": self.w,
            "h": self.h,
            "hdr_h": self.hdr_h,
            "spotlight": self.spotlight,
        })
    }
}

/// 全体管理ビュー（Multi-View）の各ゲームタイル矩形（論理 px）を計算する
pub fn calc_multiview_tiles(
    win_w: u32,
    win_h: u32,
    top_h: u32,
    bar_h: u32,
    sids: &[usize],
    layout: MultiViewLayout,
    spotlight_sid: Option<usize>,
) -> Vec<TileRect> {
    if sids.is_empty() {
        return Vec::new();
    }
    let gap = MV_GAP;
    let top = top_h + gap;
    let avail_w = win_w.saturating_sub(gap * 2).max(240);
    let avail_h = win_h.saturating_sub(top + bar_h + gap).max(160);

    if layout == MultiViewLayout::Spotlight && sids.len() >= 2 {
        let main_sid = spotlight_sid
            .filter(|id| sids.contains(id))
            .unwrap_or(sids[0]);
        let others: Vec<usize> = sids.iter().copied().filter(|&id| id != main_sid).collect();
        let side_cols = if others.len() > 4 { 2u32 } else { 1u32 };
        let main_ratio = if side_cols == 2 { 0.52 } else { 0.67 };
        let main_w = ((avail_w as f64) * main_ratio).round() as u32;
        let side_area_w = avail_w.saturating_sub(main_w + gap).max(160);
        let side_x0 = gap + main_w + gap;

        let mut out = Vec::with_capacity(sids.len());
        out.push(TileRect {
            sid: main_sid,
            x: gap as i32,
            y: top as i32,
            w: main_w,
            h: avail_h,
            hdr_h: MV_TILE_HDR_H,
            spotlight: true,
        });

        let k = others.len() as u32;
        let side_rows = k.div_ceil(side_cols).max(1);
        let col_w = side_area_w.saturating_sub(gap * (side_cols - 1)) / side_cols;
        let each_h = avail_h.saturating_sub(gap * side_rows.saturating_sub(1)) / side_rows;
        for (idx, sid) in others.into_iter().enumerate() {
            let r = (idx as u32) / side_cols;
            let c = (idx as u32) % side_cols;
            let x = side_x0 + c * (col_w + gap);
            let y = top + r * (each_h + gap);
            let w = if c + 1 == side_cols {
                (side_x0 + side_area_w).saturating_sub(x)
            } else {
                col_w
            };
            let h = if r + 1 == side_rows {
                (top + avail_h).saturating_sub(y)
            } else {
                each_h
            };
            out.push(TileRect {
                sid,
                x: x as i32,
                y: y as i32,
                w: w.max(80),
                h: h.max(MV_TILE_HDR_H + 24),
                hdr_h: MV_TILE_HDR_H,
                spotlight: false,
            });
        }
        return out;
    }

    let n = sids.len() as u32;
    let cols = match layout {
        MultiViewLayout::Cols2 => n.min(2),
        MultiViewLayout::Cols3 => n.min(3),
        MultiViewLayout::Spotlight => 1,
        MultiViewLayout::Auto => match n {
            1 => 1,
            2..=4 => 2,
            5..=9 => 3,
            _ => 4,
        },
    }
    .max(1);
    let rows = n.div_ceil(cols).max(1);

    let cell_w = avail_w.saturating_sub(gap * (cols - 1)) / cols;
    let cell_h = avail_h.saturating_sub(gap * (rows - 1)) / rows;

    let mut out = Vec::with_capacity(sids.len());
    for (idx, &sid) in sids.iter().enumerate() {
        let r = (idx as u32) / cols;
        let c = (idx as u32) % cols;
        let x = gap + c * (cell_w + gap);
        let y = top + r * (cell_h + gap);
        let w = if c + 1 == cols {
            (gap + avail_w).saturating_sub(x)
        } else {
            cell_w
        };
        let h = if r + 1 == rows {
            (top + avail_h).saturating_sub(y)
        } else {
            cell_h
        };
        out.push(TileRect {
            sid,
            x: x as i32,
            y: y as i32,
            w: w.max(80),
            h: h.max(MV_TILE_HDR_H + 24),
            hdr_h: MV_TILE_HDR_H,
            spotlight: false,
        });
    }
    out
}

pub enum UserEvent {
    Ipc { from: WebViewId, body: String },
    Notice(String),
    NavHost { from: WebViewId, on_game: bool, uri: String },
    Key(u32),
    Hotkey(HotkeyAction),
    /// コントローラー・キー割り当て（features::padmap）の知らせ
    Pad(crate::features::padmap::PadOut),
    /// 割り当てのクリックを離す（押してから少し置く）
    PadUp { sid: usize, x: f64, y: f64 },
    Usage(crate::mem::Usage),
    Tick,
    Stalls(std::collections::HashMap<usize, watch::Stall>),
    LoadProgress(std::collections::HashMap<usize, watch::LoadProgress>),
    Shot { sid: Option<usize>, json: String, origin: (f64, f64), css_w: f64, css_h: f64, game_w: u32, game_h: u32, crop: bool },
    ClipTick,
    ClipFrame { sid: Option<usize>, json: String, origin: (f64, f64), css_w: f64, css_h: f64, game_w: u32, game_h: u32, crop: bool },
    ClipSaved { filename: String, frames: usize },
    ProcFailed { from: WebViewId, kind: i32, reason: i32, code: i32 },
    Tray(winutil::TrayAction),
    Overlay(upscale::OverlayEvent),
    Recorder(crate::recorder::RecorderEvent),
    BrowsePicked { kind: &'static str, path: std::path::PathBuf },
    Diag { cache_mb: u64, burst: Value },
    IconFetched { host: String, id: String, icon_url: Option<String>, title: Option<String> },
    /// PC 版ゲームの公式の題名（productId, 題名）
    PcTitlesFetched { titles: Vec<(String, String)> },
    MemPurged { before_mb: u64, after_mb: u64 },
    UpdateAvailable { tag: String, url: String },
    UpdateChecked(Option<(String, String)>),
    /// Multi-View タイル／タブのドラッグ中にカーソル位置を見回る（window_detach::drag_tracker）
    DragPoll,
    /// v0.8〜v0.9 の追加機能（HUD・アラート・OCR・ギャラリー・ベンチマーク等）の非同期結果
    Feature(crate::features::FeatureEvent),
}

#[derive(Clone, Copy, Debug)]
pub enum HotkeyAction {
    CycleNext,
    CyclePrev,
    ToggleMultiView,
    JumpIndex(usize),
    BossKey,
    ToggleClickThrough,
    HardReload,
    NavBack,
    NavForward,
    ToggleClipRec,
    ToggleVideoRec,
    SaveReplay,
    ToggleReplayBuffer,
    /// Ctrl+Shift+M：分離ウィンドウのゲームをすべて全体管理ビューへ戻す
    RedockAll,
    /// v1.3.0 Ctrl+K：コマンドパレット
    Palette,
    /// v1.3.0 Ctrl+Shift+L：表示中のゲームの周回 ＋1
    LapAdd,
    /// v1.5.0 Ctrl+Shift+X：表示中のゲームの誤爆防止ロック
    InputLock,
    /// v1.6.0（⑦）Ctrl+Shift+J：録画・リプレイのしおり
    Mark,
    /// v1.6.0（⑨）Alt 長押しのルーペ（出す・消す）
    Loupe(bool),
    /// #60 Alt+Q：直前に遊んでいたゲームへ切り替える
    RecentGame,
    NextStill,
    Summon,
}

pub enum WatchCmd {
    Cdp(usize, &'static str, String),
    Navigated(usize, String),
    RemoveSession(usize),
    NoteCpu(f32),
    Write(&'static str, Value),
    Reload { sid: usize, by: String, usage: Value },
    LagMark { sid: Option<usize>, usage: Value },
    UsageLog(Value),
    Exit(Value),
}

pub struct Session {
    pub sid: usize,
    /// 専用環境で動いているときのブラウザープロセスの PID（音量は Windows のセッション音量で変える）
    pub audio_root: Option<u32>,
    pub entry: Option<config::GameEntry>,
    pub core: Option<ICoreWebView2>,
    pub webview: WebView,
    pub host: winutil::ChildHost,
    pub on_game_host: bool,
    pub logged_in_seen: bool,
    pub unregistered_game: bool,
    pub game_only: bool,
    pub muted: bool,
    pub volume: u8,
    pub last_fps: u16,
    pub fps_updated_at: Option<std::time::Instant>,
    pub cur_w: u32,
    pub cur_h: u32,
    pub cur_ox: i32,
    pub cur_oy: i32,
    pub last_applied_zoom: std::cell::Cell<f64>,
    pub last_applied_perf: std::cell::RefCell<String>,
    /// ページへ最後に送った音量（裏のゲームにも変更を届けるため。NaN ＝まだ送っていない）
    pub last_page_vol: std::cell::Cell<f64>,
    /// ページの CSS px ÷ ウィンドウの論理 px（DPI 1.0 描画中はウィンドウの拡大率、それ以外は 1.0）
    pub css_ratio: std::cell::Cell<f64>,
    /// 0 = OS の描画倍率のまま、それ以外 = DPI 1.0 描画を当てたときの拡大率×1000
    pub raster_key: std::cell::Cell<i64>,
    /// 分離ウィンドウ（window_detach）に移したときのウィンドウ番号。None = メインウィンドウ
    pub detached_win: Option<usize>,
    /// v1.0 7章：最後に描画の要求（FPS>0）が報告された時刻
    pub last_draw_at: Option<std::time::Instant>,
    /// ゲーム自身のメモリ（上限が決まっているゲームだけ）
    pub game_mem: crate::freeze_guard::GameMem,
    /// v1.0 7章：起動または最後に読み直した時刻（予防リフレッシュの基準）
    pub fresh_at: std::time::Instant,
    pub spawned_at: std::time::Instant,
}

// ---- #54 WebView2 のイベントの付け外し ----
// ゲームを閉じても add_〜 で付けたハンドラが残ると、WebView2 側がハンドラ（とその中の送り口）を
// 持ったままになる。ゲームのタブを閉じるとき（Session の Drop）に付けたものを全部外す

/// 外すときに要る情報（どれに付けたか＋番号）
pub enum Hook {
    WebMessage(i64),
    ProcessFailed(i64),
    NavigationStarting(i64),
    WebResourceRequested(i64),
    AcceleratorKey(webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller, i64),
    DevTools(webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2DevToolsProtocolEventReceiver, i64),
}

thread_local! {
    static HOOKS: std::cell::RefCell<std::collections::HashMap<usize, Vec<Hook>>> = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// COM の決まりで、同じ WebView2 なら IUnknown のポインターは毎回同じになる
fn hook_key(core: &ICoreWebView2) -> usize {
    core.cast::<windows::core::IUnknown>().map(|u| u.as_raw() as usize).unwrap_or(0)
}

/// 付けたハンドラを覚えておく（UI スレッドだけで使う）
pub fn keep_hook(core: &ICoreWebView2, hook: Hook) {
    let key = hook_key(core);
    if key != 0 {
        HOOKS.with(|h| h.borrow_mut().entry(key).or_default().push(hook));
    }
}

/// 覚えておいたハンドラを全部外す。外した数を返す
pub fn remove_hooks(core: &ICoreWebView2) -> usize {
    let list = HOOKS.with(|h| h.borrow_mut().remove(&hook_key(core))).unwrap_or_default();
    let n = list.len();
    for hook in list {
        unsafe {
            let _ = match hook {
                Hook::WebMessage(t) => core.remove_WebMessageReceived(t),
                Hook::ProcessFailed(t) => core.remove_ProcessFailed(t),
                Hook::NavigationStarting(t) => core.remove_NavigationStarting(t),
                Hook::WebResourceRequested(t) => core.remove_WebResourceRequested(t),
                Hook::AcceleratorKey(c, t) => c.remove_AcceleratorKeyPressed(t),
                Hook::DevTools(rx, t) => rx.remove_DevToolsProtocolEventReceived(t),
            };
        }
    }
    n
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(c) = &self.core {
            crate::features::fast_cors::uninstall(c);
            remove_hooks(c);
        }
        unsafe {
            let _ = self.webview.controller().Close();
        }
    }
}

impl Session {
    pub fn key(&self) -> String {
        match &self.entry {
            Some(g) => g.key(),
            None => format!("browse:{}", self.sid),
        }
    }

    pub fn label(&self) -> String {
        match &self.entry {
            Some(g) => g.name.clone(),
            None => "公式ゲーム一覧".to_string(),
        }
    }

    /// 施策1：このゲームの WebView2 の描画倍率を設定どおりにそろえ、CSS 倍率補正値を返す
    /// `factor`：0.0 = 1.0 固定（省メモリ）・1.0 = OS の倍率・1.5 / 2.0 = SSAA（runtime_opt::raster_factor）
    pub fn sync_rasterization(&self, factor: f64, window_dpi: f64) -> f64 {
        // 前回と同じ組み合わせなら COM を呼ばない
        let key = ((factor * 1000.0).round() as i64) * 1_000_000 + (window_dpi * 1000.0).round() as i64 + 1;
        if self.raster_key.get() != key {
            let r = crate::memory_opt::webview_flags::apply_rasterization(&self.webview, factor, window_dpi);
            self.css_ratio.set(r);
            self.raster_key.set(key);
        }
        self.css_ratio.get()
    }

    pub fn web_process_pid(&self) -> u32 {
        if let Some(c) = self.core.as_ref() {
            let mut pid = 0u32;
            unsafe {
                if c.BrowserProcessId(&mut pid).is_ok() && pid != 0 {
                    return pid;
                }
            }
        }
        std::process::id()
    }
}

pub fn full_bounds(window: &Window) -> Rect {
    let sz = window.inner_size();
    Rect {
        position: wry::dpi::PhysicalPosition::new(0i32, 0i32).into(),
        size: wry::dpi::PhysicalSize::new(sz.width.max(1), sz.height.max(1)).into(),
    }
}

pub fn rect_size(w: u32, h: u32) -> Rect {
    Rect {
        position: wry::dpi::PhysicalPosition::new(0i32, 0i32).into(),
        size: wry::dpi::PhysicalSize::new(w.max(1), h.max(1)).into(),
    }
}

/// #22：ページの JS（core.js の __apPerf）へ設定を渡す。
/// 毎秒のように ExecuteScript を呼ぶと WebView2 の既知の不具合（#5780）でメモリが増え続けるため、
/// 通知（PostWebMessageAsJson）で送る。`payload` は JSON のオブジェクト。送れなかったときだけ従来どおり ExecuteScript
pub fn push_perf(webview: &WebView, payload: &str) {
    let msg = HSTRING::from(perf_message(payload));
    let sent = unsafe { webview.controller().CoreWebView2().and_then(|c| c.PostWebMessageAsJson(&msg)) };
    if sent.is_err() {
        let _ = webview.evaluate_script(&format!("window.__apPerf && window.__apPerf({payload})"));
    }
}

/// #22：push_perf が送る中身（core.js は `__apPerf` のキーだけを見る）
pub fn perf_message(payload: &str) -> String {
    format!("{{\"__apPerf\":{payload}}}")
}

pub fn cdp_call(core: &ICoreWebView2, method: &str, params: &str) {
    let m = HSTRING::from(method);
    let p = HSTRING::from(params);
    let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
    unsafe {
        let _ = core.CallDevToolsProtocolMethod(&m, &p, &done);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn cdp_clip_frame(
    core: &ICoreWebView2,
    proxy: &EventLoopProxy<UserEvent>,
    sid: Option<usize>,
    origin: (f64, f64),
    css_w: f64,
    css_h: f64,
    game_w: u32,
    game_h: u32,
    crop: bool,
) {
    let m = HSTRING::from("Page.captureScreenshot");
    let p = HSTRING::from(r#"{"format":"png","fromSurface":true}"#);
    let px = proxy.clone();
    let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |res, json| {
        // 失敗も空で知らせる（知らせないと「撮影待ち」のまま、残りの時間を 1 枚も撮れない）
        let json = if res.is_ok() { json } else { String::new() };
        let _ = px.send_event(UserEvent::ClipFrame {
            sid,
            json,
            origin,
            css_w,
            css_h,
            game_w,
            game_h,
            crop,
        });
        Ok(())
    }));
    unsafe {
        let _ = core.CallDevToolsProtocolMethod(&m, &p, &done);
    }
}

pub fn nav_back(core: &ICoreWebView2) -> bool {
    unsafe {
        let mut can = windows::core::BOOL(0);
        if core.CanGoBack(&mut can).is_ok() && can.as_bool() {
            return core.GoBack().is_ok();
        }
    }
    false
}

pub fn nav_forward(core: &ICoreWebView2) -> bool {
    unsafe {
        let mut can = windows::core::BOOL(0);
        if core.CanGoForward(&mut can).is_ok() && can.as_bool() {
            return core.GoForward().is_ok();
        }
    }
    false
}

/// DMM/FANZA シェルHTML（ServiceWorker / CacheStorage）のみ消去し、ログイン Cookie とゲーム CDN キャッシュは温存する
pub fn clear_dmm_shell_cache(core: &ICoreWebView2) {
    cdp_call(
        core,
        "Storage.clearDataForOrigin",
        r#"{"origin":"https://play.games.dmm.com","storageTypes":"cache_storage,service_workers"}"#,
    );
    cdp_call(
        core,
        "Storage.clearDataForOrigin",
        r#"{"origin":"https://play.games.dmm.co.jp","storageTypes":"cache_storage,service_workers"}"#,
    );
}

/// F8：止まったときの画面を logs に残す（原因を調べるため。新しい 10 枚だけ・外へは送らない）
pub fn lag_shot(core: &ICoreWebView2, logs: std::path::PathBuf, name: String) {
    let m = HSTRING::from("Page.captureScreenshot");
    let p = HSTRING::from(r#"{"format":"png","fromSurface":true}"#);
    let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |res, json| {
        if res.is_ok() {
            std::thread::spawn(move || {
                let png = serde_json::from_str::<serde_json::Value>(&json)
                    .ok()
                    .and_then(|v| crate::codec::base64_decode(v["data"].as_str()?));
                if let Some(png) = png {
                    crate::watch::save_lag_shot(&logs, &name, &png);
                }
            });
        }
        Ok(())
    }));
    unsafe {
        let _ = core.CallDevToolsProtocolMethod(&m, &p, &done);
    }
}

pub fn cdp_shot(
    core: &ICoreWebView2,
    proxy: &EventLoopProxy<UserEvent>,
    sid: Option<usize>,
    origin: (f64, f64),
    css_w: f64,
    css_h: f64,
    game_w: u32,
    game_h: u32,
    crop: bool,
) {
    let m = HSTRING::from("Page.captureScreenshot");
    let p = HSTRING::from(r#"{"format":"png","fromSurface":true}"#);
    let px = proxy.clone();
    let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |res, json| {
        let json = if res.is_ok() { json } else { String::new() };
        let _ = px.send_event(UserEvent::Shot {
            sid,
            json,
            origin,
            css_w,
            css_h,
            game_w,
            game_h,
            crop,
        });
        Ok(())
    }));
    unsafe {
        let _ = core.CallDevToolsProtocolMethod(&m, &p, &done);
    }
}

thread_local! {
    /// WebView2 へ最後に送った値（同じ値の COM 呼び出しを毎回しない）。キーは (ICoreWebView2 のポインタ, 種類)
    static LAST_SET: std::cell::RefCell<std::collections::HashMap<(usize, u8), bool>> = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// 前回と同じ値なら false（呼ばなくてよい）
fn changed(core: &ICoreWebView2, kind: u8, v: bool) -> bool {
    let key = (core.as_raw() as usize, kind);
    LAST_SET.with(|m| m.borrow_mut().insert(key, v) != Some(v))
}

/// 閉じたゲームの覚えを消す（同じポインタが別の WebView2 に再利用されたときに取りこぼさないため）
pub fn forget_webview_state(core: &ICoreWebView2) {
    let p = core.as_raw() as usize;
    LAST_SET.with(|m| m.borrow_mut().retain(|(k, _), _| *k != p));
}

pub fn set_webview_muted(core: &ICoreWebView2, muted: bool) {
    if !changed(core, 0, muted) {
        return;
    }
    unsafe {
        if let Ok(c8) = core.cast::<ICoreWebView2_8>() {
            let _ = c8.SetIsMuted(muted);
        }
    }
}

/// WebView2 公式 API（ICoreWebView2_19::SetMemoryUsageTargetLevel）で裏ゲームを省メモリ化する
pub fn set_webview_memory_low(core: &ICoreWebView2, low: bool) {
    if !changed(core, 1, low) {
        return;
    }
    unsafe {
        if let Ok(c19) = core.cast::<ICoreWebView2_19>() {
            let level = if low {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
            } else {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
            };
            let _ = c19.SetMemoryUsageTargetLevel(level);
        }
    }
}

/// CDP Emulation.setFocusEmulationEnabled で、クリックされていない裏ゲーム/他タイルでも
/// ブラウザエンジン側から「常にフォーカスあり」と認識させてアニメ・動画・進行停止を防ぐ
pub fn set_webview_focus_emulation(core: &ICoreWebView2, enabled: bool) {
    cdp_call(
        core,
        "Emulation.setFocusEmulationEnabled",
        if enabled { r#"{"enabled":true}"# } else { r#"{"enabled":false}"# },
    );
}

pub fn extract_webview_env(core: &ICoreWebView2) -> Option<ICoreWebView2Environment> {
    unsafe { core.cast::<ICoreWebView2_2>().ok()?.Environment().ok() }
}

/// DMM / FANZA のゲーム画面も、ふつうに開く（ブラウザが保存した写しを使えば約 0.6 秒速い。2026-12-22 に Tsubu と比べて測定）。
/// 古い写しが消えた部品を読んで真っ暗になったときは、ページの中の見張り（js/core.js の checkStaleShell）が
/// hard_reload を送って読み直す（1 回目は外枠だけ、まだ真っ暗ならキャッシュを使わずに全部）。
pub fn navigate_game_url(webview: &WebView, url: &str) {
    let _ = webview.load_url(url);
}

pub fn purge_webview_memory(core: &ICoreWebView2, manual: bool) {
    let level = if manual { "critical" } else { "moderate" };
    cdp_call(core, "Memory.simulatePressureNotification", &format!(r#"{{"level":"{level}"}}"#));
    if manual {
        cdp_call(core, "HeapProfiler.collectGarbage", "{}");
    }
}

fn subscribe_cdp(core: &ICoreWebView2, sid: usize, method: &'static str, tx: Sender<WatchCmd>) {
    let m = HSTRING::from(method);
    let Ok(rx) = (unsafe { core.GetDevToolsProtocolEventReceiver(&m) }) else {
        return;
    };
    let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            let mut ptr = PWSTR::null();
            if unsafe { args.ParameterObjectAsJson(&mut ptr) }.is_ok() {
                let _ = tx.send(WatchCmd::Cdp(sid, method, take_pwstr(ptr)));
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        if rx.add_DevToolsProtocolEventReceived(&handler, &mut token).is_ok() {
            keep_hook(core, Hook::DevTools(rx.clone(), token));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn attach_webview2(
    webview: &WebView,
    wv_id: WebViewId,
    proxy: EventLoopProxy<UserEvent>,
    watch_tx: Sender<WatchCmd>,
    disabled_fkeys: Arc<AtomicU16>,
    fkey_tracker: fn(u32, bool) -> bool,
    enable_cdp_watch: bool,
    enable_fast_cors: bool,
    runtime_log: bool,
    is_external: bool,
) -> Option<ICoreWebView2> {
    let controller = webview.controller();
    let core = unsafe { controller.CoreWebView2().ok()? };
    crate::bench_log::mark("s2_env_ready");

    // JS からの連絡は WebView2 の連絡口（chrome.webview）で直接受ける。
    // wry の with_ipc_handler は全フレームに消せない window.ipc を置くため、同じ名前を使うゲーム
    // （例：御城プロジェクト:RE）が起動の最初に SyntaxError で止まっていた
    {
        let msg_proxy = proxy.clone();
        let msg_handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let mut text = PWSTR::null();
                if unsafe { args.TryGetWebMessageAsString(&mut text) }.is_ok() {
                    let body = take_pwstr(text);
                    // #31：ページから届いた連絡は、ページの部品が送る種類だけ通す
                    let source = || {
                        let mut src = PWSTR::null();
                        if unsafe { args.Source(&mut src) }.is_ok() { take_pwstr(src) } else { String::new() }
                    };
                    if page_msg_allowed(&body, source) {
                        let _ = msg_proxy.send_event(UserEvent::Ipc { from: wv_id, body });
                    }
                }
            }
            Ok(())
        }));
        let mut token = 0i64;
        unsafe {
            if core.add_WebMessageReceived(&msg_handler, &mut token).is_ok() {
                keep_hook(&core, Hook::WebMessage(token));
            }
        }
    }

    let key_proxy = proxy.clone();
    let df_clone = disabled_fkeys.clone();
    let key_handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
            let mut vk = 0u32;
            unsafe {
                let _ = args.KeyEventKind(&mut kind);
                let _ = args.VirtualKey(&mut vk);
            }
            if (VK_F1..=VK_F12).contains(&vk) {
                let idx = (vk - VK_F1) as u16;
                let alt_down = unsafe { (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0 };
                let shift_down = unsafe { (GetKeyState(0x10) as u16 & 0x8000) != 0 };
                let ctrl_down = unsafe { (GetKeyState(0x11) as u16 & 0x8000) != 0 };
                let is_down = kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                    || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN;
                let is_up = kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP
                    || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_UP;

                let mods = (if ctrl_down { crate::features::hotkeys::MOD_CTRL } else { 0 })
                    | (if shift_down { crate::features::hotkeys::MOD_SHIFT } else { 0 })
                    | (if alt_down { crate::features::hotkeys::MOD_ALT } else { 0 });
                let matched_hk = crate::features::hotkeys::with_active(|m| {
                    for &(id, act) in &[
                        ("hard_reload", HotkeyAction::HardReload),
                        ("replay_buf", HotkeyAction::ToggleReplayBuffer),
                        ("clip_rec", HotkeyAction::ToggleClipRec),
                        ("video_rec", HotkeyAction::ToggleVideoRec),
                        ("save_replay", HotkeyAction::SaveReplay),
                    ] {
                        if m.matches(id, mods, |v| v == vk) {
                            return Some(act);
                        }
                    }
                    None
                });
                if let Some(act) = matched_hk {
                    if is_down {
                        let _ = key_proxy.send_event(UserEvent::Hotkey(act));
                    }
                    unsafe { let _ = args.SetHandled(true); }
                    return Ok(());
                }
                if (df_clone.load(Ordering::Relaxed) & (1 << idx)) != 0 {
                    return Ok(());
                }
                if vk == VK_F4 && alt_down {
                    return Ok(());
                }
                if is_down {
                    if fkey_tracker(vk, true) {
                        let _ = key_proxy.send_event(UserEvent::Key(vk));
                    }
                    unsafe {
                        let _ = args.SetHandled(true);
                    }
                } else if is_up {
                    fkey_tracker(vk, false);
                    unsafe {
                        let _ = args.SetHandled(true);
                    }
                }
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        if controller.add_AcceleratorKeyPressed(&key_handler, &mut token).is_ok() {
            keep_hook(&core, Hook::AcceleratorKey(controller.clone(), token));
        }
    }

    let pf_proxy = proxy.clone();
    let pf_handler = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
            let mut reason = COREWEBVIEW2_PROCESS_FAILED_REASON::default();
            let mut code = 0i32;
            unsafe {
                let _ = args.ProcessFailedKind(&mut kind);
                if let Ok(a2) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
                    let _ = a2.Reason(&mut reason);
                    let _ = a2.ExitCode(&mut code);
                }
            }
            let _ = pf_proxy.send_event(UserEvent::ProcFailed {
                from: wv_id,
                kind: kind.0,
                reason: reason.0,
                code,
            });
        }
        Ok(())
    }));
    unsafe {
        if core.add_ProcessFailed(&pf_handler, &mut token).is_ok() {
            keep_hook(&core, Hook::ProcessFailed(token));
        }
    }

    if let WebViewId::Session(sid) = wv_id {
        let nav_proxy = proxy.clone();
        let nav_tx = watch_tx.clone();
        let nav_handler = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let mut uri_ptr = PWSTR::null();
                if unsafe { args.Uri(&mut uri_ptr) }.is_ok() {
                    let uri = take_pwstr(uri_ptr);
                    let rest = uri.split_once("://").map(|(_, r)| r).unwrap_or("");
                    let host = rest.split('/').next().unwrap_or("");
                    if !host.is_empty() {
                        let _ = nav_tx.send(WatchCmd::Navigated(sid, uri.clone()));
                    }
                    let on_game = is_external || config::is_supported_game_host(host);
                    let _ = nav_proxy.send_event(UserEvent::NavHost {
                        from: wv_id,
                        on_game,
                        uri: uri.clone(),
                    });
                    if !on_game
                        && !is_external
                        && (host.contains("point") || host.contains("payment") || uri.contains("point"))
                        && GAME_ONLY.load(Ordering::Relaxed)
                    {
                        let _ = nav_proxy.send_event(UserEvent::Notice(
                            "課金・ポイント画面では F2 を押すと DMM ページ全体が表示されます".into(),
                        ));
                    }
                }
            }
            Ok(())
        }));
        unsafe {
            if core.add_NavigationStarting(&nav_handler, &mut token).is_ok() {
                keep_hook(&core, Hook::NavigationStarting(token));
            }
        }

        // 広告・計測ブロック（同期の 1 つのハンドラ）。DMM 以外の外部ゲームの画面では DMM 自社の一覧は使わない
        if !crate::adblock::no_block_flag() {
            crate::adblock::install(&core, !is_external);
        }

        // ボタンの反応を速くする：確認の通信（CORS）を PC で返す
        if enable_fast_cors {
            crate::features::fast_cors::install(&core, enable_cdp_watch);
        }

        if enable_cdp_watch {
            cdp_call(&core, "Network.enable", &crate::features::fast_cors::network_params().to_string());
            if runtime_log {
                cdp_call(&core, "Runtime.enable", "{}");
            }
            for &name in NETWORK_CDP_EVENTS {
                subscribe_cdp(&core, sid, name, watch_tx.clone());
            }
            if runtime_log {
                subscribe_cdp(&core, sid, "Runtime.exceptionThrown", watch_tx);
            }
        }
    }

    crate::bench_log::mark("s3_webview_ready");
    Some(core)
}

pub fn build_init_script(
    settings: &config::Settings,
    entry: Option<&config::GameEntry>,
    is_launcher: bool,
    bar_h: f64,
    game_only_js: &str,
) -> String {
    let eff_keep_bg = settings.effective_keep_bg_active(entry);
    let eff_fps = settings.effective_session_fps(entry, false, true);
    // 専用環境のゲームは Windows のセッション音量で下げるので、ページは常に 1.0（二重に下げない）
    let vol_f = if entry.map(|g| g.runtime_opt.needs_isolated_env()).unwrap_or(false) {
        1.0
    } else {
        (entry.map(|g| g.volume).unwrap_or(100) as f64) / 100.0
    };
    format!(
        "window.__apInitCfg = {};\n{}",
        json!({
            "hide_outer_dom": settings.hide_outer_dom,
            "no_clip_path": settings.no_clip_path,
            "strip_outer_iframes": settings.strip_outer_iframes,
            "keep_bg_active": eff_keep_bg,
            "gpu_vram_offload": settings.gpu_vram_offload,
            "fps_limit": eff_fps,
            "session_vol": vol_f,
            "css_filter": settings.effective_css_filter(entry),
            "gpu_capture": false,
            "multi_view": false,
            "mv_fullscreen": false,
            "zoom": 1.0,
            "scale": 1.0,
            "bar_h": bar_h,
            "game_w": entry.map(|g| g.width).unwrap_or(0),
            "game_h": entry.map(|g| g.height).unwrap_or(0),
            "offset_x": entry.map(|g| g.offset_x).unwrap_or(0),
            "offset_y": entry.map(|g| g.offset_y).unwrap_or(0),
            "external_game": entry.map(|g| !g.is_dmm()).unwrap_or(false),
            "ext_id": entry.map(|g| g.id.as_str()).unwrap_or(""),
            "ext_host": entry.map(|g| g.host.as_str()).unwrap_or(""),
            "unregistered_game": false,
            "disabled_fkeys": settings.disabled_fkeys,
            "color": {
                "b": settings.color_brightness,
                "c": settings.color_contrast,
                "s": settings.color_saturation,
                "w": settings.color_warmth,
            },
            "bar_state": {
                "show_keybar": settings.show_keybar,
                "pin": settings.always_on_top,
                "muted": settings.muted,
                "quality": settings.effective_quality_modified(entry),
                "launcher": is_launcher,
                "multi_view": false,
                "mv_fullscreen": false,
                "clip_rec": false,
                "running_count": 0,
                "sessions": [],
                "active_sid": Value::Null,
            },
        }),
        game_only_js
    )
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_session_webview(
    window: &Window,
    web_context: &mut WebContext,
    shared_env: &mut Option<ICoreWebView2Environment>,
    args: &str,
    settings: &config::Settings,
    auth_path: &std::path::Path,
    sid: usize,
    url: &str,
    entry: Option<config::GameEntry>,
    proxy: &EventLoopProxy<UserEvent>,
    watch_tx: &Sender<WatchCmd>,
    disabled_fkeys: Arc<AtomicU16>,
    fkey_tracker: fn(u32, bool) -> bool,
    bar_h: f64,
    game_only_js: &str,
    enable_cdp: bool,
    runtime_log: bool,
    effective_muted: bool,
    isolated: &mut std::collections::HashMap<String, (WebContext, Option<ICoreWebView2Environment>)>,
    app_dir: &std::path::Path,
) -> wry::Result<Session> {
    // v1.0 8章③⑤：GPU プロセスを分けるゲーム（または ANGLE を変えたゲーム）は専用の WebView2 環境で起動する
    let iso = entry
        .as_ref()
        .filter(|g| g.runtime_opt.needs_isolated_env())
        .map(|g| (g.id.clone(), g.runtime_opt.angle_backend.clone()));
    let iso_args: String;
    let (web_context, shared_env, args): (&mut WebContext, &mut Option<ICoreWebView2Environment>, &str) = match iso {
        Some((id, backend)) => {
            let slot = isolated
                .entry(id.clone())
                .or_insert_with(|| {
                    let udf = crate::runtime_opt::isolated_udf(app_dir, &id);
                    crate::features::near_dns::prepare(&udf);
                    (WebContext::new(Some(udf)), None)
                });
            iso_args = crate::runtime_opt::isolated_args(args, &backend);
            (&mut slot.0, &mut slot.1, iso_args.as_str())
        }
        None => (web_context, shared_env, args),
    };
    let main_hwnd = window.hwnd();
    winutil::validate_hwnd(main_hwnd);
    let phys = window.inner_size();
    let host = winutil::ChildHost::new(main_hwnd, phys.width, phys.height);
    host.show_active(phys.width, phys.height);

    let init_js = build_init_script(settings, entry.as_ref(), false, bar_h, game_only_js);
    let wv_id = WebViewId::Session(sid);
    let builder = if let Some(env) = shared_env.as_ref() {
        WebViewBuilder::new().with_environment(env.clone())
    } else {
        WebViewBuilder::new_with_web_context(web_context).with_additional_browser_args(args)
    };
    let webview = builder
        .with_background_color((0, 0, 0, 255))
        .with_background_throttling(BackgroundThrottlingPolicy::Disabled)
        .with_bounds(full_bounds(window))
        .with_initialization_script_for_main_only(&init_js, false)
        // Google / Apple ログインは window.open のポップアップで開く（opener 付きで開かないと認証が戻らない）
        .with_new_window_req_handler(|url, _| {
            if url.is_empty() || url.starts_with("https://") || url.starts_with("about:blank") {
                wry::NewWindowResponse::Allow
            } else {
                wry::NewWindowResponse::Deny
            }
        })
        .with_html("<!doctype html><html><body style='margin:0;background:#000'></body></html>")
        .build_as_child(&host)?;

    let mut audio_root: Option<u32> = None;
    let core = attach_webview2(
        &webview,
        wv_id,
        proxy.clone(),
        watch_tx.clone(),
        disabled_fkeys,
        fkey_tracker,
        enable_cdp,
        settings.effective_fast_cors(entry.as_ref()),
        runtime_log,
        entry.as_ref().map(|g| !g.is_dmm()).unwrap_or(false),
    );
    if shared_env.is_none() {
        *shared_env = core.as_ref().and_then(extract_webview_env);
    }
    let game_muted = entry.as_ref().map(|g| g.muted).unwrap_or(false);
    let game_vol = entry.as_ref().map(|g| g.volume).unwrap_or(100);
    let eff_keep_bg = settings.effective_keep_bg_active(entry.as_ref());
    if let Some(c) = core.as_ref() {
        // 新しい WebView2：同じポインタの古い覚えがあれば消してから送る
        forget_webview_state(c);
        set_webview_muted(c, effective_muted || game_muted);
        if eff_keep_bg {
            set_webview_focus_emulation(c, true);
        }
        let _ = crate::auth::restore_dmm_cookies_at(c, auth_path);
        // 専用環境のゲームは、音量ミキサーにゲーム名の行で出す（音声プロセスはこのブラウザープロセスの子）
        if let Some(g) = entry.as_ref().filter(|g| g.runtime_opt.needs_isolated_env()) {
            let mut pid = 0u32;
            if unsafe { c.BrowserProcessId(&mut pid) }.is_ok() && pid != 0 {
                let id = crate::audio_identity::game_identity(&g.key(), &g.name);
                crate::audio_identity::apply_session_identity(pid, &id.display_name, &id.icon_path, id.grouping);
                audio_root = Some(pid);
            }
        }
    }
    navigate_game_url(&webview, url);

    let (ew, eh) = entry
        .as_ref()
        .map(|g| g.effective_size())
        .unwrap_or((config::DEFAULT_GAME_W, config::DEFAULT_GAME_H));
    let ox = entry.as_ref().map(|g| g.offset_x).unwrap_or(0);
    let oy = entry.as_ref().map(|g| g.offset_y).unwrap_or(0);
    let on_game_host = entry.is_some();

    Ok(Session {
        sid,
        audio_root,
        entry,
        core,
        webview,
        host,
        on_game_host,
        logged_in_seen: false,
        unregistered_game: false,
        game_only: true,
        muted: game_muted,
        volume: game_vol,
        last_fps: 0,
        fps_updated_at: None,
        cur_w: ew,
        cur_h: eh,
        cur_ox: ox,
        cur_oy: oy,
        last_applied_zoom: std::cell::Cell::new(-1.0),
        last_applied_perf: std::cell::RefCell::new(String::new()),
        last_page_vol: std::cell::Cell::new(f64::NAN),
        css_ratio: std::cell::Cell::new(1.0),
        raster_key: std::cell::Cell::new(0),
        detached_win: None,
        last_draw_at: None,
        game_mem: Default::default(),
        fresh_at: std::time::Instant::now(),
        spawned_at: std::time::Instant::now(),
    })
}


/// #31：ゲームのページ（WebView）から受けてよい連絡の種類。
/// ランチャーの操作（ゲームの起動・削除・設定の書き換えなど）はアプリの中からだけ送るので、
/// ページから同じ名前の連絡が来ても受けない
const PAGE_MSG_TYPES: &[&str] = &["audio_level", "auto_full", "esc", "game_error", "game_mem", "game_meta", "game_net", "hard_reload", "image_retry", "mode", "pad_capture", "pad_editor_closed", "pad_rect", "pad_save", "pad_typing", "page_ready", "quick_add_current", "quick_add_detail", "rect_selected", "size", "tile_focus", "tile_fps"];
/// DMM のページ（dmm.com / dmm.co.jp）からだけ受ける連絡
const DMM_ONLY_MSG_TYPES: &[&str] = &["quick_add_detail"];

fn page_msg_allowed(body: &str, source: impl FnOnce() -> String) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    let Some(t) = v.get("t").and_then(|t| t.as_str()) else {
        return false;
    };
    if !PAGE_MSG_TYPES.contains(&t) {
        return false;
    }
    if DMM_ONLY_MSG_TYPES.contains(&t) {
        return source_host(&source()).map(|h| crate::auth::is_dmm_domain(&h)).unwrap_or(false);
    }
    true
}

/// URL の中のホスト名（ユーザー名・ポート番号は外す）
fn source_host(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let auth = rest.split(['/', '?', '#', '\\']).next()?;
    let host = auth.rsplit('@').next()?.split(':').next()?.to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_messages_are_filtered() {
        let none = || String::new();
        assert!(page_msg_allowed(r#"{"t":"page_ready"}"#, none));
        assert!(!page_msg_allowed(r#"{"t":"pc_launch","id":"x"}"#, none));
        assert!(!page_msg_allowed(r#"{"t":"open_dir"}"#, none));
        assert!(!page_msg_allowed("not json", none));
        assert!(!page_msg_allowed(r#"{"x":1}"#, none));
    }

    #[test]
    fn source_host_strips_user_and_port() {
        assert_eq!(source_host("https://games.dmm.com/detail/x").as_deref(), Some("games.dmm.com"));
        assert_eq!(source_host("https://dmm.com@evil.example:8443/").as_deref(), Some("evil.example"));
        assert_eq!(source_host("file:///C:/x"), None);
    }

    #[test]
    fn quick_add_detail_only_from_dmm() {
        let body = r#"{"t":"quick_add_detail","id":"abc"}"#;
        assert!(page_msg_allowed(body, || "https://games.dmm.com/detail/abc".into()));
        assert!(page_msg_allowed(body, || "https://games.dmm.co.jp/detail/abc".into()));
        assert!(!page_msg_allowed(body, || "https://evil.example/detail/abc".into()));
        assert!(page_msg_allowed(r#"{"t":"quick_add_current"}"#, || "https://some-game.example/".into()));
    }

    #[test]
    fn perf_message_wraps_payload_as_json_object() {
        let v: Value = serde_json::from_str(&perf_message(r#"{"session_vol":0.5,"bar_h":36}"#)).unwrap();
        assert_eq!(v["__apPerf"]["session_vol"], 0.5);
        assert_eq!(v["__apPerf"]["bar_h"], 36);
    }

    fn assert_tiles_non_overlapping(tiles: &[TileRect], win_w: u32, win_h: u32, top_h: u32, bar_h: u32) {
        assert!(!tiles.is_empty());
        for (i, a) in tiles.iter().enumerate() {
            assert!(a.x >= 0 && a.y >= top_h as i32);
            assert!(a.x as u32 + a.w <= win_w);
            assert!(a.y as u32 + a.h <= win_h - bar_h);
            assert!(a.game_h() >= 24);
            for b in tiles.iter().skip(i + 1) {
                let overlap_x = a.x < b.x + b.w as i32 && a.x + a.w as i32 > b.x;
                let overlap_y = a.y < b.y + b.h as i32 && a.y + a.h as i32 > b.y;
                assert!(!(overlap_x && overlap_y), "tiles overlapped: {:?} vs {:?}", a, b);
            }
        }
    }

    #[test]
    fn multiview_grid_handles_1_to_9_sessions_without_overlap() {
        for layout in [
            MultiViewLayout::Auto,
            MultiViewLayout::Cols2,
            MultiViewLayout::Cols3,
            MultiViewLayout::Spotlight,
        ] {
            for count in [1usize, 2, 3, 4, 6, 9] {
                let sids: Vec<usize> = (1..=count).collect();
                let tiles = calc_multiview_tiles(1600, 900, MV_TOP_H, 36, &sids, layout, Some(2));
                assert_eq!(tiles.len(), count);
                assert_tiles_non_overlapping(&tiles, 1600, 900, MV_TOP_H, 36);
            }
        }
    }

    #[test]
    fn spotlight_places_chosen_sid_on_left_with_large_area() {
        let tiles = calc_multiview_tiles(1600, 900, MV_TOP_H, 36, &[10, 20, 30], MultiViewLayout::Spotlight, Some(20));
        assert_eq!(tiles[0].sid, 20);
        assert!(tiles[0].spotlight);
        assert!(tiles[0].w > tiles[1].w);
        assert!(tiles[0].h > tiles[1].h);
    }
}
