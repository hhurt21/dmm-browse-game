//! v1.0 脱 WebView2：main.rs とネイティブ UI（src/native_ui）のつなぎ。
//!
//! - 以前はランチャー・キーバー・F9・F1・トーストを WebView2 のページ（HTML/JS）で描いていたため、
//!   main.rs は `evaluate_script("window.__apToast(...)")` のように JS を呼んでいた。
//!   ここではその呼び出し文字列をそのまま受け取り（`run_js`）、対応するネイティブ画面へ渡す。
//!   ページの JS で残るのはゲームページ側の処理（core.js の __apPerf・__apSelectRect など）だけ
//! - 画面からの操作は従来と同じ `{t:...}` の JSON を UserEvent::Ipc として main.rs へ送る

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::Value;
use tao::event_loop::EventLoopProxy;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindowVisible,
    MessageBoxW, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_TOP, IDOK, LWA_ALPHA,
    MB_ICONQUESTION, MB_OKCANCEL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, WS_CAPTION,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};

use crate::native_ui::{self, help_overlay, keybar::Keybar, launcher::Launcher, loading_hud, palette, settings_f9, side_panel, toast, volume_mixer};
use crate::session::WebViewId;
use crate::UserEvent;

#[derive(Default)]
struct Host {
    main: isize,
    launcher: isize,
    keybar: isize,
    bar_px: i32,
    bar_hidden: bool,
    loading_hud: isize,
    loading_owner: isize,
    loading_rect: (i32, i32, i32, i32),
    loading_pos: Option<(i32, i32)>,
    loading_alpha: u8,
    loading_passthrough: bool,
    toast: isize,
    banner: isize,
    mixer: isize,
    help: isize,
    settings: isize,
    modal: isize,
    side: isize,
    palette: isize,
    /// 本体と一緒に隠した窓（本体を出したら戻す）
    put_away: Vec<isize>,
    /// ボスキーで隠している間は、お知らせも出さない
    boss: bool,
    /// 分離ウィンドウ（tao の HWND）→ そのキーバー
    det_bars: HashMap<isize, isize>,
}

#[link(name = "user32")]
extern "system" {
    fn MessageBeep(kind: u32) -> i32;
}

thread_local! {
    static HOST: RefCell<Host> = RefCell::new(Host::default());
}

fn h<R>(f: impl FnOnce(&mut Host) -> R) -> R {
    HOST.with(|x| f(&mut x.borrow_mut()))
}

/// ランチャー面（以前の launcher WebView の代わり）。main.rs の呼び方を変えずに済むよう、同じ名前のメソッドを持つ
pub struct LauncherUi {
    pub hwnd: isize,
}

impl LauncherUi {
    pub fn set_visible(&self, on: bool) -> bool {
        native_ui::show(self.hwnd, on);
        true
    }
    pub fn set_bounds(&self, _r: wry::Rect) -> bool {
        fit_launcher();
        true
    }
    pub fn focus(&self) -> bool {
        unsafe {
            let _ = SetFocus(Some(HWND(self.hwnd as *mut _)));
        }
        true
    }
}

/// 起動時に 1 回。`launcher_parent` はランチャー用の ChildHost
pub fn init(main_hwnd: isize, launcher_parent: isize, proxy: EventLoopProxy<UserEvent>) -> LauncherUi {
    let p = proxy.clone();
    native_ui::set_sink(move |a| {
        let from = match a.sid {
            Some(s) => WebViewId::Session(s),
            None => WebViewId::Launcher,
        };
        let _ = p.send_event(UserEvent::Ipc { from, body: a.msg.to_string() });
    });
    let launcher = native_ui::create_child(launcher_parent, Box::new(Launcher::default()));
    let keybar = native_ui::create_child(main_hwnd, Box::new(Keybar::new(None)));
    h(|x| {
        x.main = main_hwnd;
        x.launcher = launcher;
        x.keybar = keybar;
        x.bar_px = 36;
    });
    crate::upscale::set_pill_hwnd(keybar);
    fit_launcher();
    // ページの読み込み完了の代わり：すぐ一覧を送ってもらう
    let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "launcher_ready" }).to_string() });
    LauncherUi { hwnd: launcher }
}

fn client(hwnd: isize) -> (i32, i32) {
    native_ui::client_size_px(hwnd)
}

fn fit_launcher() {
    let (l, parent) = h(|x| (x.launcher, x.launcher));
    if l == 0 {
        return;
    }
    let par = unsafe { windows::Win32::UI::WindowsAndMessaging::GetParent(HWND(parent as *mut _)) }.map(|p| p.0 as isize).unwrap_or(0);
    let (w, hh) = client(par);
    native_ui::set_bounds_px(l, 0, 0, w, hh, false);
}

/// メインウィンドウの大きさが変わった・ゲームの窓を出し入れしたあと：キーバーを一番上・一番下へ
pub fn layout_main() {
    let (main, kb, bar, hidden) = h(|x| (x.main, x.keybar, x.bar_px, x.bar_hidden));
    if main == 0 {
        return;
    }
    fit_launcher();
    let (w, hh) = client(main);
    if hidden || bar <= 0 {
        native_ui::show(kb, false);
    } else {
        native_ui::set_bounds_px(kb, 0, hh - bar, w, bar, true);
    }
    loading_hud_reposition();
}

/// 分離ウィンドウのキーバー（タブのチップ付き）。窓ごとに 1 つ
pub fn detached_bar(win_hwnd: isize, sid: usize, bar_state: &Value, disabled_fkeys: u16, bar_px: i32) {
    let kb = h(|x| *x.det_bars.entry(win_hwnd).or_insert(0));
    let kb = if kb == 0 {
        let n = native_ui::create_child(win_hwnd, Box::new(Keybar::new(Some(sid))));
        h(|x| x.det_bars.insert(win_hwnd, n));
        // v1.5.0：超解像の札が変わったら分離ウィンドウのキーバーも描き直す
        crate::upscale::add_pill_view(n);
        n
    } else {
        kb
    };
    native_ui::with_view::<Keybar, _>(kb, |k| {
        k.sid = Some(sid);
        k.state = bar_state.clone();
        k.disabled_fkeys = disabled_fkeys;
    });
    let (w, hh) = client(win_hwnd);
    if bar_px > 0 && bar_state["fullscreen"].as_bool() != Some(true) {
        native_ui::set_bounds_px(kb, 0, hh - bar_px, w, bar_px, true);
    } else {
        native_ui::show(kb, false);
    }
}

/// 閉じた分離ウィンドウのキーバーを片づける
pub fn prune_detached(live: &[isize]) {
    let dead: Vec<(isize, isize)> = h(|x| x.det_bars.iter().filter(|(w, _)| !live.contains(w)).map(|(w, k)| (*w, *k)).collect());
    for (w, k) in dead {
        native_ui::destroy(k);
        h(|x| x.det_bars.remove(&w));
    }
}

/// メインのキーバーの状態（sync_display の bar_state）
pub fn main_bar(bar_state: &Value, disabled_fkeys: u16, bar_px: i32) {
    let kb = h(|x| x.keybar);
    native_ui::with_view::<Keybar, _>(kb, |k| {
        k.state = bar_state.clone();
        k.disabled_fkeys = disabled_fkeys;
    });
    let hidden = bar_state["mv_fullscreen"].as_bool() == Some(true) || bar_state["fullscreen"].as_bool() == Some(true) && bar_px <= 0;
    h(|x| {
        x.bar_px = bar_px;
        x.bar_hidden = hidden;
    });
    let l = h(|x| x.launcher);
    let dip = (bar_px as f32 / scale_of(h(|x| x.main))).round() as i32;
    native_ui::with_view::<Launcher, _>(l, |v| {
        if let Some(m) = v.data.as_object_mut() {
            m.insert("bar_h".into(), json!(if hidden { 0 } else { dip }));
        }
    });
    layout_main();
}

// ---- ポップアップ ----

fn owner_for_popup() -> isize {
    // 前面が分離ウィンドウならその上に、そうでなければメインの上に出す。
    // v1.5.0：PiP のような小さい窓（幅 640 未満・高さ 480 未満）なら、設定が入りきらないのでメインの上に
    let fg = crate::winutil::FG_DETACHED.load(std::sync::atomic::Ordering::Relaxed);
    if fg != 0 {
        let (_, _, w, hh) = client_rect_screen(fg);
        if w >= 640 && hh >= 480 {
            return fg;
        }
    }
    h(|x| x.main)
}

fn rect_of(hwnd: isize) -> RECT {
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(HWND(hwnd as *mut _), &mut r);
    }
    r
}

fn client_rect_screen(hwnd: isize) -> (i32, i32, i32, i32) {
    let wr = rect_of(hwnd);
    let mut cr = RECT::default();
    unsafe {
        let _ = GetClientRect(HWND(hwnd as *mut _), &mut cr);
    }
    // 枠の太さは左右下で同じとみなす
    let border = ((wr.right - wr.left) - cr.right).max(0) / 2;
    let top = (wr.bottom - wr.top) - cr.bottom - border;
    (wr.left + border, wr.top + top.max(0), cr.right, cr.bottom)
}

fn scale_of(hwnd: isize) -> f32 {
    let d = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(HWND(hwnd as *mut _)) };
    if d == 0 { 1.0 } else { d as f32 / 96.0 }
}

fn centered(owner: isize, w_dip: f32, h_dip: f32) -> (i32, i32, i32, i32) {
    let s = scale_of(owner);
    let (cx, cy, cw, ch) = client_rect_screen(owner);
    let w = ((w_dip * s) as i32).min(cw.max(320));
    let hh = ((h_dip * s) as i32).min((ch - (36.0 * s) as i32).max(240));
    (cx + (cw - w) / 2, cy + ((ch - hh) / 2).max(0), w, hh)
}

fn window_alive(hwnd: isize) -> bool {
    hwnd != 0 && unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(HWND(hwnd as *mut _))).as_bool() }
}

/// 分離ウィンドウを閉じる直前に呼ぶ。その窓に付けていた設定・通知などの窓をメインへ付け替えて隠す
/// （付けたままだと Windows が一緒に消し、再起動まで出せなくなる）
pub fn release_popups_of(owner: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindow, GWLP_HWNDPARENT, GW_OWNER};
    let (main, slots) = h(|x| {
        if x.loading_owner == owner {
            x.loading_owner = 0;
        }
        (x.main, [x.loading_hud, x.toast, x.banner, x.mixer, x.help, x.settings, x.modal, x.side, x.palette])
    });
    for p in slots {
        let hw = HWND(p as *mut _);
        if window_alive(p) && unsafe { GetWindow(hw, GW_OWNER) }.map(|o| o.0 as isize == owner).unwrap_or(false) {
            native_ui::show(p, false);
            unsafe {
                let _ = SetWindowLongPtrW(hw, GWLP_HWNDPARENT, main);
            }
        }
    }
}

fn ensure_popup(slot: fn(&mut Host) -> &mut isize, make: impl FnOnce(isize) -> isize) -> isize {
    let cur = h(|x| *slot(x));
    // 付いていた窓と一緒に消えていたら作り直す
    if window_alive(cur) {
        return cur;
    }
    let owner = h(|x| x.main);
    let n = make(owner);
    h(|x| *slot(x) = n);
    n
}

fn place(hwnd: isize, r: (i32, i32, i32, i32), owner: isize) {
    unsafe {
        // 所有者を前面の窓に付け替える（分離ウィンドウの上に出すため）
        let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            HWND(hwnd as *mut _),
            windows::Win32::UI::WindowsAndMessaging::GWLP_HWNDPARENT,
            owner,
        );
    }
    native_ui::set_bounds_px(hwnd, r.0, r.1, r.2, r.3, true);
}

pub fn toast(text: &str, action: Option<(String, Value)>, ms: u64, warn: bool) {
    toast_multi(text, action.into_iter().collect(), ms, warn);
}

pub fn toast_multi(text: &str, actions: Vec<(String, Value)>, ms: u64, warn: bool) {
    // v1.3.0 #23：録画中・おやすみ中は出さない（画面に映り込まないように）
    if crate::sidekit::quiet() || h(|x| x.boss) {
        return;
    }
    let t = ensure_popup(|x| &mut x.toast, |o| {
        native_ui::create_owned(o, WS_POPUP, WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, (0, 0, 10, 10), "通知", Box::new(toast::Toasts::default()))
    });
    let hint = native_ui::with_view::<toast::Toasts, _>(t, |v| {
        v.push_multi(text, actions, ms, warn);
        v.height_hint()
    })
    .unwrap_or(80.0);
    let owner = owner_for_popup();
    let s = scale_of(owner);
    let (cx, cy, cw, _) = client_rect_screen(owner);
    let w = (toast::W * s) as i32;
    place(t, (cx + cw - w - (12.0 * s) as i32, cy + (12.0 * s) as i32, w, (hint * s) as i32 + 8), owner);
}

pub fn drag_hint(kind: &str) {
    let b = ensure_popup(|x| &mut x.banner, |o| {
        native_ui::create_owned(o, WS_POPUP, WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, (0, 0, 10, 10), "案内", Box::new(toast::Banner::default()))
    });
    match toast::hint_text(kind) {
        None => native_ui::show(b, false),
        Some(t) => {
            native_ui::with_view::<toast::Banner, _>(b, |v| v.text = t.to_string());
            let owner = owner_for_popup();
            let s = scale_of(owner);
            let (cx, cy, cw, _) = client_rect_screen(owner);
            let w = (520.0 * s) as i32;
            place(b, (cx + (cw - w) / 2, cy + (12.0 * s) as i32, w, (44.0 * s) as i32), owner);
        }
    }
}

pub fn menu(payload: &Value) {
    let st = h(|x| x.settings);
    if payload["open"].as_bool() != Some(true) {
        native_ui::show(st, false);
        native_ui::with_view::<settings_f9::Settings, _>(st, |v| v.reset_scope());
        return;
    }
    let st = ensure_popup(|x| &mut x.settings, |o| {
        native_ui::create_owned(o, WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME, Default::default(), (0, 0, 10, 10), "ブラゲランチャー 設定", Box::new(settings_f9::Settings::default()))
    });
    let was = native_ui::is_visible(st);
    crate::upscale::set_status_view(st);
    native_ui::with_view::<settings_f9::Settings, _>(st, |v| {
        // 閉じたときの数値（メモリ解放の結果など）は残し、他は差し替え
        let keep: Vec<(&str, Value)> = ["cache_mb", "burst_summary"].iter().filter(|k| payload[**k].is_null()).map(|k| (*k, v.data[*k].clone())).collect();
        v.data = payload.clone();
        for (k, val) in keep {
            v.data[k] = val;
        }
        if let Some(t) = payload["force_tab"].as_str() {
            v.set_tab(t);
        }
    });
    if !was {
        let owner = owner_for_popup();
        place(st, centered(owner, 780.0, 760.0), owner);
        native_ui::show_active(st);
    }
}

pub fn help(open: bool) {
    let hp = h(|x| x.help);
    if !open {
        native_ui::show(hp, false);
        return;
    }
    let hp = ensure_popup(|x| &mut x.help, |o| {
        native_ui::create_owned(o, WS_POPUP | WS_CAPTION | WS_SYSMENU, Default::default(), (0, 0, 10, 10), "キー一覧（F1）", Box::new(help_overlay::Help))
    });
    if !native_ui::is_visible(hp) {
        let owner = owner_for_popup();
        place(hp, centered(owner, help_overlay::W, help_overlay::H + 30.0), owner);
        native_ui::show_active(hp);
    }
}

pub fn mixer(data: Value) {
    let mx = ensure_popup(|x| &mut x.mixer, |o| {
        native_ui::create_owned(o, WS_POPUP, WS_EX_TOOLWINDOW, (0, 0, 10, 10), "音量ミキサー", Box::new(volume_mixer::Mixer::default()))
    });
    let hh = native_ui::with_view::<volume_mixer::Mixer, _>(mx, |v| {
        v.data = data;
        v.height_for()
    })
    .unwrap_or(240.0);
    if native_ui::is_visible(mx) {
        return;
    }
    let owner = owner_for_popup();
    let s = scale_of(owner);
    let mut pt = Default::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let (cx, cy, cw, ch) = client_rect_screen(owner);
    let w = (volume_mixer::W * s) as i32;
    let ph = ((hh * s) as i32).min(ch.max(200));
    let x = (pt.x - w / 2).clamp(cx, (cx + cw - w).max(cx));
    let y = (cy + ch - ph - (40.0 * s) as i32).max(cy);
    place(mx, (x, y, w, ph), owner);
    native_ui::show_active(mx);
}

/// v1.4.0（F-07）トレイから：カーソルのある画面の右下（タスクバーの上）に出す
pub fn mixer_at_cursor(data: Value) {
    let mx = ensure_popup(|x| &mut x.mixer, |o| {
        native_ui::create_owned(o, WS_POPUP, WS_EX_TOOLWINDOW, (0, 0, 10, 10), "音量ミキサー", Box::new(volume_mixer::Mixer::default()))
    });
    let hh = native_ui::with_view::<volume_mixer::Mixer, _>(mx, |v| {
        v.data = data;
        v.height_for()
    })
    .unwrap_or(240.0);
    let mut pt = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let Some((l, t, r, b)) = crate::window_detach::work_area_at((pt.x, pt.y)) else { return };
    let owner = h(|x| x.main);
    let s = {
        // カーソルのある画面の拡大率
        let mut sx = 0u32;
        let mut sy = 0u32;
        unsafe {
            let mon = windows::Win32::Graphics::Gdi::MonitorFromPoint(pt, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST);
            let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(mon, windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut sx, &mut sy);
        }
        if sx == 0 { 1.0 } else { sx as f32 / 96.0 }
    };
    let w = (volume_mixer::W * s) as i32;
    let ph = ((hh * s) as i32).min((b - t).max(200));
    let x = (pt.x - w / 2).clamp(l, (r - w).max(l));
    let y = (b - ph - (8.0 * s) as i32).max(t);
    place(mx, (x, y, w, ph), owner);
    native_ui::show_active(mx);
}

pub fn mixer_update(data: Value) {
    let mx = h(|x| x.mixer);
    if native_ui::is_visible(mx) {
        native_ui::with_view::<volume_mixer::Mixer, _>(mx, |v| v.data = data);
    }
}

pub fn game_modal(game: Value) {
    let old = h(|x| std::mem::take(&mut x.modal));
    if old != 0 {
        native_ui::destroy(old);
    }
    let owner = owner_for_popup();
    let m = native_ui::create_owned(
        owner,
        WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME,
        Default::default(),
        (0, 0, 10, 10),
        "ゲーム個別設定",
        Box::new(settings_f9::GameModal::new(game)),
    );
    h(|x| x.modal = m);
    place(m, centered(owner, 760.0, 720.0), owner);
    native_ui::show_active(m);
}

/// 個別設定の「固まり対策・描画方式」を押したら、開いている個別設定の表示もすぐ変える
pub fn game_modal_runtime(key: &str, runtime_opt: Value) {
    let m = h(|x| x.modal);
    if m == 0 {
        return;
    }
    native_ui::with_view::<settings_f9::GameModal, _>(m, |v| {
        if v.game_key() == key {
            v.game["runtime_opt"] = runtime_opt;
        }
    });
}

/// 個別設定で選んだアイコン画像（保存ボタンで main.rs が読み込む）
pub fn game_modal_icon(path: &str) {
    let m = h(|x| x.modal);
    native_ui::with_view::<settings_f9::GameModal, _>(m, |v| {
        v.icon_path = path.to_string();
        v.reset_icon = false;
    });
}

/// 「よろしいですか？」。OK なら true（メインスレッドで止まる標準のダイアログ）
pub fn confirm(title: &str, body: &str) -> bool {
    let owner = owner_for_popup();
    let t: Vec<u16> = crate::i18n::tr(title).encode_utf16().chain(Some(0)).collect();
    let b: Vec<u16> = crate::i18n::tr(body).encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            Some(HWND(owner as *mut _)),
            windows::core::PCWSTR(b.as_ptr()),
            windows::core::PCWSTR(t.as_ptr()),
            MB_OKCANCEL | MB_ICONQUESTION,
        ) == IDOK
    }
}

/// ネイティブ UI の窓が前面か（キー処理でメイン扱いにする）
pub fn is_native_foreground() -> bool {
    let fg = unsafe { GetForegroundWindow() }.0 as isize;
    crate::winutil::NATIVE_TOPS.lock().map(|g| g.contains(&fg)).unwrap_or(false)
}

/// 旧ランチャーの「お知らせ」（いまは通知で出す）
pub fn notice(m: &str) {
    if !m.is_empty() {
        toast(m, None, 6000, m.contains("ありません") || m.contains("できません") || m.starts_with('⚠'));
    }
}

// ---- ランチャーのデータ ----

fn with_launcher(f: impl FnOnce(&mut Launcher)) {
    let l = h(|x| x.launcher);
    native_ui::with_view::<Launcher, _>(l, f);
}

/// ランチャーのゲームのアイコンをファイルで渡す（icon_file を足す）
pub fn launcher_data(mut payload: Value) {
    // アイコンのファイルが更新されていたら読み直させる
    thread_local! {
        static SEEN: RefCell<HashMap<String, u64>> = RefCell::new(HashMap::new());
    }
    if let Some(gs) = payload["games"].as_array() {
        for g in gs {
            let Some(p) = g["icon_file"].as_str().filter(|p| !p.is_empty()) else { continue };
            let ver = g["icon_ver"].as_u64().unwrap_or(0);
            let changed = SEEN.with(|s| s.borrow_mut().insert(p.to_string(), ver).map(|old| old != ver).unwrap_or(false));
            if changed {
                native_ui::forget_image(p);
            }
        }
    }
    with_launcher(|v| {
        let bar = v.data["bar_h"].clone();
        if let Some(m) = payload.as_object_mut() {
            m.insert("bar_h".into(), if bar.is_null() { json!(36) } else { bar });
        }
        v.data = payload;
    });
}

// ---- main.rs から直接呼ぶ口（以前は JS の文字列を組み立てて解析していた）----

pub fn chime() {
    if crate::sidekit::quiet() {
        return;
    }
    unsafe {
        let _ = MessageBeep(0x40);
    }
}

// ---- v1.3.0 サイドパネル・コマンドパレット・枠の点滅 ----

/// サイドパネルを出す・隠す。初めては保存した位置、無ければメインの右（はみ出すならメインの右端の内側）
pub fn side_panel(open: bool, bounds: Option<[i32; 4]>, data: Value) {
    if !open {
        let s = h(|x| x.side);
        native_ui::show(s, false);
        return;
    }
    let s = ensure_popup(|x| &mut x.side, |o| {
        native_ui::create_owned(o, WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME, WS_EX_TOOLWINDOW, (0, 0, 10, 10), "サイドパネル", Box::new(side_panel::SidePanel::default()))
    });
    native_ui::with_view::<side_panel::SidePanel, _>(s, |v| v.data = data);
    if native_ui::is_visible(s) {
        return;
    }
    let main = h(|x| x.main);
    let r = bounds.map(|b| (b[0], b[1], b[2], b[3])).unwrap_or_else(|| {
        let sc = scale_of(main);
        let wr = rect_of(main);
        let (w, hh) = ((320.0 * sc) as i32, ((wr.bottom - wr.top) as f32).min(720.0 * sc) as i32);
        let vr = unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_XVIRTUALSCREEN};
            GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN)
        };
        if wr.right + w <= vr { (wr.right, wr.top, w, hh) } else { (wr.right - w - (12.0 * sc) as i32, wr.top + (60.0 * sc) as i32, w, hh) }
    });
    native_ui::set_bounds_px(s, r.0, r.1, r.2.max(240), r.3.max(240), true);
    native_ui::show_active(s);
}

/// 開いているときだけ中身を差し替える
pub fn side_panel_update(data: Value) {
    let s = h(|x| x.side);
    if native_ui::is_visible(s) {
        native_ui::with_view::<side_panel::SidePanel, _>(s, |v| v.data = data);
    }
}

pub fn side_panel_visible() -> bool {
    native_ui::is_visible(h(|x| x.side))
}

/// 今の位置と大きさ（覚えておく用）
pub fn side_panel_bounds() -> Option<[i32; 4]> {
    let s = h(|x| x.side);
    if s == 0 {
        return None;
    }
    let r = rect_of(s);
    (r.right - r.left >= 200).then(|| [r.left, r.top, r.right - r.left, r.bottom - r.top])
}

/// コマンドパレットを出す（もう出ていれば閉じる）
pub fn palette_toggle(commands: Vec<Value>) {
    let p = ensure_popup(|x| &mut x.palette, |o| {
        native_ui::create_owned(o, WS_POPUP, WS_EX_TOOLWINDOW, (0, 0, 10, 10), "コマンド", Box::new(palette::Palette::default()))
    });
    if native_ui::is_visible(p) {
        native_ui::show(p, false);
        return;
    }
    native_ui::with_view::<palette::Palette, _>(p, |v| {
        v.commands = commands;
        v.fresh = true;
    });
    let owner = owner_for_popup();
    let s = scale_of(owner);
    let (cx, cy, cw, _) = client_rect_screen(owner);
    let w = (palette::W * s) as i32;
    place(p, (cx + (cw - w) / 2, cy + (60.0 * s) as i32, w, (palette::H * s) as i32), owner);
    native_ui::show_active(p);
}

/// 本体を隠すとき、本体の上に出ている小窓も隠す（本体を隠しただけでは画面に残る）。
/// 設定（F9）とキー一覧は閉じ、サイドパネルとゲーム個別設定は `restore_popups` で戻す
pub fn hide_popups(boss: bool) {
    let (keep, close) = h(|x| ([x.side, x.modal], [x.settings, x.help, x.mixer, x.palette, x.toast, x.banner]));
    for w in keep.into_iter().filter(|w| native_ui::is_visible(*w)) {
        native_ui::show(w, false);
        h(|x| x.put_away.push(w));
    }
    for w in close {
        native_ui::show(w, false);
    }
    h(|x| x.boss = boss);
}

/// 本体を出したとき、一緒に隠した小窓を戻す
pub fn restore_popups() {
    let back = h(|x| {
        x.boss = false;
        std::mem::take(&mut x.put_away)
    });
    for w in back {
        native_ui::show(w, true);
    }
}

pub fn palette_hide() {
    native_ui::show(h(|x| x.palette), false);
}

/// #9：タイトルバーとタスクバーのボタンを 3 回点滅させる（おやすみ中はしない）
pub fn flash_window(hwnd: isize) {
    if hwnd == 0 || crate::sidekit::quiet() {
        return;
    }
    use windows::Win32::UI::WindowsAndMessaging::{FlashWindowEx, FLASHWINFO, FLASHW_CAPTION, FLASHW_TRAY};
    let fi = FLASHWINFO {
        cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
        hwnd: HWND(hwnd as *mut _),
        dwFlags: FLASHW_CAPTION | FLASHW_TRAY,
        uCount: 3,
        dwTimeout: 0,
    };
    unsafe {
        let _ = FlashWindowEx(&fi);
    }
}

pub fn main_hwnd() -> isize {
    h(|x| x.main)
}

pub fn mem_alert(mb: u64, limit: u64) {
    toast_multi(
        &format!("⚠️ メモリ増加中（{mb} MB / 上限 {limit} MB）"),
        vec![("🧹 メモリ解放".into(), json!({ "t": "mem_purge" })), ("🔄 再読込 (F5)".into(), json!({ "t": "mem_reload" }))],
        15000,
        true,
    );
}

pub fn purge_result(before: i64, after: i64) {
    let diff = before - after;
    let msg = if diff > 0 {
        format!("✓ メモリ解放完了：{before} MB → {after} MB（-{diff} MB）")
    } else {
        format!("✓ メモリ解放を実行しました（現在 {after} MB・ゲーム保持中のメモリは F5 再読込でリセット可）")
    };
    let st = h(|x| x.settings);
    native_ui::with_view::<settings_f9::Settings, _>(st, |v| {
        v.purge_msg = msg.clone();
        v.data["cur_mem_mb"] = json!(after);
    });
    toast(&msg, None, 6000, false);
}

pub fn diag(cache_mb: Value, burst: Value) {
    let st = h(|x| x.settings);
    native_ui::with_view::<settings_f9::Settings, _>(st, |v| {
        v.data["cache_mb"] = cache_mb;
        v.data["burst_summary"] = burst;
    });
}

pub fn hud(p: Value) {
    with_launcher(|v| v.hud = p);
}

pub fn workspaces(p: Value) {
    with_launcher(|v| v.workspaces = p);
}

/// v1.5.0（C-04）統計タブの中身
pub fn launcher_stats(p: Value) {
    with_launcher(|v| {
        v.data["stats"] = p;
    });
}

/// ブラゲランチャー：PC 版ゲームタブのデータ更新
pub fn launcher_pc_data(payload: Value) {
    with_launcher(|v| {
        v.pc_data = payload;
    });
}

/// PC ゲーム編集モーダルの exe パス欄を反映
pub fn launcher_pc_fill_exe(path: String) {
    with_launcher(|v| {
        if let Some(m) = v.pc_edit.as_mut() {
            m.pending_exe = Some(path);
        }
    });
}

/// 外部ランチャー設定モーダルの exe パス欄を反映
pub fn launcher_pc_fill_ext(path: String) {
    with_launcher(|v| {
        if let Some(m) = v.pc_ext_modal.as_mut() {
            m.pending_exe = Some(path);
        }
    });
}

pub fn gallery(p: Value) {
    with_launcher(|v| {
        v.gallery = p;
        v.gallery_status.clear();
    });
}

pub fn gallery_job(msg: &str) {
    with_launcher(|v| v.gallery_status = msg.to_string());
}

pub fn tile_fps(map: &serde_json::Map<String, Value>) {
    with_launcher(|v| {
        if let Some(tiles) = v.data["tiles"].as_array_mut() {
            for t in tiles {
                let k = t["sid"].as_u64().unwrap_or(0).to_string();
                if let Some(f) = map.get(&k) {
                    t["fps"] = f.clone();
                }
            }
        }
    });
}

/// 物理 px のキーバーの高さ（論理 px と DPI から）
pub fn bar_px(bar_h_logical: f64, dpi: f64) -> i32 {
    (bar_h_logical * dpi).round() as i32
}

fn loading_hud_bottom_bar(owner: isize) -> i32 {
    h(|x| {
        if x.main == owner {
            if x.bar_hidden { 0 } else { x.bar_px.max(0) }
        } else if let Some(&kb) = x.det_bars.get(&owner) {
            if native_ui::is_visible(kb) {
                native_ui::client_size_px(kb).1.max(0)
            } else {
                0
            }
        } else {
            0
        }
    })
}

fn loading_hud_rect_for(owner: isize) -> (i32, i32, i32, i32) {
    let s = scale_of(owner);
    let (cx, cy, cw, ch) = client_rect_screen(owner);
    let bottom_bar = loading_hud_bottom_bar(owner);
    let custom_pos = h(|x| x.loading_pos);
    let w = (loading_hud::W * s).round() as i32;
    let hh = (loading_hud::H * s).round() as i32;
    let pad = (4.0 * s).round() as i32;
    let max_x = cx + (cw - w - pad).max(pad);
    let max_y = cy + (ch - bottom_bar - hh - pad).max(pad);
    let (raw_x, raw_y) = match custom_pos {
        Some((dx, dy)) => (cx + (dx as f32 * s).round() as i32, cy + (dy as f32 * s).round() as i32),
        None => (cx + (12.0 * s).round() as i32, cy + (ch - bottom_bar - hh - (10.0 * s).round() as i32)),
    };
    (raw_x.clamp(cx + pad, max_x), raw_y.clamp(cy + pad, max_y), w, hh)
}

pub fn set_loading_hud_pos(pos: Option<[i32; 2]>) {
    h(|x| x.loading_pos = pos.map(|[a, b]| (a, b)));
    loading_hud_reposition();
}

pub fn loading_hud_reset_dismissed() {
    let hw = h(|x| x.loading_hud);
    if hw != 0 {
        native_ui::with_view::<loading_hud::LoadingHud, _>(hw, |v| v.reset_dismissed());
        loading_hud_set_visual(loading_hud::ALPHA_NORMAL, false);
    }
}

pub fn loading_hud_cursor_inside() -> bool {
    let hw = h(|x| x.loading_hud);
    if hw == 0 {
        return false;
    }
    let r = rect_of(hw);
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

pub fn loading_hud_window_origin() -> Option<(i32, i32)> {
    let hw = h(|x| x.loading_hud);
    if hw == 0 {
        return None;
    }
    let r = rect_of(hw);
    Some((r.left, r.top))
}

pub fn loading_hud_set_visual(alpha: u8, passthrough: bool) {
    let (hw, prev_a, prev_p) = h(|x| (x.loading_hud, x.loading_alpha, x.loading_passthrough));
    if hw == 0 || (prev_a == alpha && prev_p == passthrough) {
        return;
    }
    let hwnd = HWND(hw as *mut _);
    unsafe {
        if prev_p != passthrough {
            let cur = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let next = if passthrough {
                cur | (WS_EX_TRANSPARENT.0 as isize)
            } else {
                cur & !(WS_EX_TRANSPARENT.0 as isize)
            };
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        }
        if prev_a != alpha {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
        }
    }
    h(|x| {
        x.loading_alpha = alpha;
        x.loading_passthrough = passthrough;
    });
}

pub fn loading_hud_drag_to(screen_x: i32, screen_y: i32) -> Option<(i32, i32)> {
    let (hw, owner) = h(|x| (x.loading_hud, x.loading_owner));
    if hw == 0 || owner == 0 {
        return None;
    }
    let s = scale_of(owner);
    let (cx, cy, cw, ch) = client_rect_screen(owner);
    let bottom_bar = loading_hud_bottom_bar(owner);
    let w = (loading_hud::W * s).round() as i32;
    let hh = (loading_hud::H * s).round() as i32;
    let pad = (4.0 * s).round() as i32;
    let nx = screen_x.clamp(cx + pad, cx + (cw - w - pad).max(pad));
    let ny = screen_y.clamp(cy + pad, cy + (ch - bottom_bar - hh - pad).max(pad));
    unsafe {
        let _ = SetWindowPos(HWND(hw as *mut _), None, nx, ny, 0, 0, SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER);
    }
    let dx = ((nx - cx) as f32 / s).round() as i32;
    let dy = ((ny - cy) as f32 / s).round() as i32;
    h(|x| {
        x.loading_rect = (nx, ny, w, hh);
        x.loading_pos = Some((dx, dy));
    });
    Some((dx, dy))
}

/// 読み込み進捗 HUD を表示・更新・自動非表示する
pub fn loading_hud(owner: isize, progress: Option<crate::watch::LoadProgress>) {
    let Some(p) = progress else {
        loading_hud_hide();
        return;
    };
    if owner == 0
        || unsafe { IsIconic(HWND(owner as *mut _)).as_bool() }
        || !unsafe { IsWindowVisible(HWND(owner as *mut _)).as_bool() }
    {
        loading_hud_hide();
        return;
    }
    let hw = ensure_popup(|x| &mut x.loading_hud, |o| {
        let hwnd = native_ui::create_owned(
            o,
            WS_POPUP,
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            (0, 0, 10, 10),
            "読込進捗",
            Box::new(loading_hud::LoadingHud::default()),
        );
        if hwnd != 0 {
            unsafe {
                let _ = SetLayeredWindowAttributes(HWND(hwnd as *mut _), COLORREF(0), loading_hud::ALPHA_NORMAL, LWA_ALPHA);
            }
            h(|x| {
                x.loading_alpha = loading_hud::ALPHA_NORMAL;
                x.loading_passthrough = false;
            });
        }
        hwnd
    });
    if hw == 0 {
        return;
    }
    let rect = loading_hud_rect_for(owner);
    let was = native_ui::is_visible(hw);
    let (prev_owner, prev_rect) = h(|x| (x.loading_owner, x.loading_rect));
    let is_drag = native_ui::with_view::<loading_hud::LoadingHud, _>(hw, |v| {
        v.progress = Some(p);
        v.dragging
    })
    .unwrap_or(false);
    if !was || prev_owner != owner || (!is_drag && prev_rect != rect) {
        h(|x| {
            x.loading_owner = owner;
            x.loading_rect = rect;
        });
        place(hw, rect, owner);
    } else if !is_drag && (p.seq == 1 || p.done == 0) {
        unsafe {
            let _ = SetWindowPos(HWND(hw as *mut _), Some(HWND_TOP), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOOWNERZORDER | SWP_NOSIZE);
        }
    }
}

pub fn loading_hud_hide() {
    let hw = h(|x| x.loading_hud);
    if hw != 0 && native_ui::is_visible(hw) {
        loading_hud_set_visual(loading_hud::ALPHA_HIDDEN, true);
        native_ui::with_view::<loading_hud::LoadingHud, _>(hw, |v| {
            v.progress = None;
        });
    }
}

pub fn loading_hud_reposition() {
    let (hw, owner, prev_rect) = h(|x| (x.loading_hud, x.loading_owner, x.loading_rect));
    if hw == 0 || owner == 0 || !native_ui::is_visible(hw) {
        return;
    }
    if unsafe { IsIconic(HWND(owner as *mut _)).as_bool() }
        || !unsafe { IsWindowVisible(HWND(owner as *mut _)).as_bool() }
    {
        native_ui::show(hw, false);
        return;
    }
    let rect = loading_hud_rect_for(owner);
    if rect != prev_rect {
        h(|x| x.loading_rect = rect);
        place(hw, rect, owner);
    }
}

#[cfg(test)]
mod popup_tests {
    use super::*;

    /// ボスキー：サイドパネルと設定を隠し、戻すのはサイドパネルだけ（F9 は閉じた扱い）
    #[test]
    fn boss_key_takes_popups_along() {
        let new = || native_ui::create_owned(0, WS_POPUP, WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, (0, 0, 10, 10), "popup-test", Box::new(volume_mixer::Mixer::default()));
        let (side, settings) = (new(), new());
        assert!(side != 0 && settings != 0);
        h(|x| {
            x.side = side;
            x.settings = settings;
        });
        native_ui::show(side, true);
        native_ui::show(settings, true);
        hide_popups(true);
        assert!(!native_ui::is_visible(side) && !native_ui::is_visible(settings));
        assert!(h(|x| x.boss));
        // 隠している間にもう一度押されても、戻す窓は忘れない
        hide_popups(true);
        restore_popups();
        assert!(native_ui::is_visible(side) && !native_ui::is_visible(settings));
        assert!(!h(|x| x.boss));
        native_ui::destroy(side);
        native_ui::destroy(settings);
    }
}
