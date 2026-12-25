//! v0.8.0 Multi-View のドラッグ＆ドロップ分離（独立タブウィンドウ化）と再合体。
//!
//! - `WindowRegistry`（このモジュールの thread_local）がメイン以外の分離ウィンドウを一元管理する
//! - ゲームの WebView2 は作り直さず、子 HWND の親だけを付け替える（reparent.rs）＝リロードなし
//! - ドロップ先の判定は drag_tracker.rs、窓の生成は host_window.rs

pub mod drag_tracker;
pub mod host_window;
pub mod reparent;
pub mod snap;

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::Value;
use tao::dpi::PhysicalSize;
use tao::window::{Fullscreen, Window, WindowId};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

pub use drag_tracker::{DropTarget, Rect};

/// 設定（settings.json の `window_detach`）
#[derive(Clone, Debug, PartialEq)]
pub struct DetachConfig {
    pub enabled: bool,
    pub drag_out_threshold_px: i32,
    /// "redock_to_multiview"（既定）/ "close_game"
    pub on_close_detached: String,
    pub show_tab_bar_single: bool,
    pub remember_detached_bounds: bool,
    /// 分離したゲームを専用の WebView2 環境で読み直し、音量ミキサーで別の行に出す（既定 OFF・分離時に読み直しが入る）
    pub separate_audio: bool,
    /// ゲームごとの最後の分離ウィンドウ位置・大きさ（物理 px）
    pub last_bounds: HashMap<String, [i32; 4]>,
}

impl Default for DetachConfig {
    fn default() -> Self {
        DetachConfig {
            enabled: true,
            drag_out_threshold_px: 24,
            on_close_detached: "redock_to_multiview".to_string(),
            show_tab_bar_single: false,
            remember_detached_bounds: true,
            separate_audio: false,
            last_bounds: HashMap::new(),
        }
    }
}

impl DetachConfig {
    pub fn from_json(v: &Value) -> Self {
        let mut c = DetachConfig::default();
        if !v.is_object() {
            return c;
        }
        if let Some(b) = v["enabled"].as_bool() { c.enabled = b; }
        if let Some(n) = v["drag_out_threshold_px"].as_i64() { c.drag_out_threshold_px = n.clamp(0, 400) as i32; }
        if let Some(s) = v["on_close_detached"].as_str() {
            if matches!(s, "redock_to_multiview" | "close_game") {
                c.on_close_detached = s.to_string();
            }
        }
        if let Some(b) = v["show_tab_bar_single"].as_bool() { c.show_tab_bar_single = b; }
        if let Some(b) = v["remember_detached_bounds"].as_bool() { c.remember_detached_bounds = b; }
        if let Some(b) = v["separate_audio"].as_bool() { c.separate_audio = b; }
        if let Some(m) = v["last_bounds"].as_object() {
            for (k, arr) in m {
                if let Some(a) = arr.as_array() {
                    let n: Vec<i32> = a.iter().filter_map(|x| x.as_i64().map(|n| n as i32)).collect();
                    if n.len() == 4 && n[2] >= 200 && n[3] >= 150 {
                        c.last_bounds.insert(k.clone(), [n[0], n[1], n[2], n[3]]);
                    }
                }
            }
        }
        c
    }

    pub fn to_value(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "drag_out_threshold_px": self.drag_out_threshold_px,
            "on_close_detached": self.on_close_detached,
            "show_tab_bar_single": self.show_tab_bar_single,
            "remember_detached_bounds": self.remember_detached_bounds,
            "separate_audio": self.separate_audio,
            "last_bounds": self.last_bounds,
        })
    }
}

pub struct DetachedWin {
    pub id: usize,
    pub window: Window,
    pub hwnd: isize,
    pub tabs: Vec<usize>,
    pub active: usize,
    pub fullscreen: bool,
    /// v1.4.0（A-03）ミニ PiP：枠なし・最前面・小さく・半透明
    pub pip: Option<PipState>,
}

#[derive(Clone, Copy, Debug)]
pub struct PipState {
    /// PiP にする前の外枠（物理 px：左・上・幅・高さ）
    pub saved: [i32; 4],
    pub opacity: u8,
    pub click_through: bool,
}

/// 見回り・描画同期用の、借用を持ち出さない写し
#[derive(Clone, Debug)]
pub struct WinInfo {
    pub id: usize,
    pub hwnd: isize,
    pub inner: PhysicalSize<u32>,
    pub dpi: f64,
    pub tabs: Vec<usize>,
    pub active: usize,
    pub minimized: bool,
    pub visible: bool,
    pub fullscreen: bool,
    pub pip: Option<PipState>,
}

#[derive(Default)]
struct Registry {
    wins: Vec<DetachedWin>,
    next_id: usize,
    /// 分離ウィンドウ内のページから届いた IPC を処理している間の「操作対象のゲーム」
    ctx_sid: Option<usize>,
    hidden_by_boss: bool,
}

thread_local! {
    static REG: RefCell<Registry> = RefCell::new(Registry { next_id: 1, ..Default::default() });
}

fn sync_hwnd_list(reg: &Registry) {
    if let Ok(mut g) = crate::winutil::DETACHED_TOPS.lock() {
        *g = reg.wins.iter().map(|w| w.hwnd).collect();
    }
}

pub fn count() -> usize {
    REG.with(|r| r.borrow().wins.len())
}

pub fn snapshot() -> Vec<WinInfo> {
    REG.with(|r| {
        r.borrow()
            .wins
            .iter()
            .map(|w| WinInfo {
                id: w.id,
                hwnd: w.hwnd,
                inner: w.window.inner_size(),
                dpi: w.window.scale_factor(),
                tabs: w.tabs.clone(),
                active: w.active,
                minimized: w.window.is_minimized(),
                visible: w.window.is_visible(),
                fullscreen: w.fullscreen,
                pip: w.pip,
            })
            .collect()
    })
}

pub fn info(id: usize) -> Option<WinInfo> {
    snapshot().into_iter().find(|w| w.id == id)
}

pub fn win_by_window_id(wid: WindowId) -> Option<usize> {
    REG.with(|r| r.borrow().wins.iter().find(|w| w.window.id() == wid).map(|w| w.id))
}

/// 画面に出ている（分離ウィンドウの前面タブで、窓が最小化・非表示でない）
pub fn is_shown(sid: usize) -> bool {
    snapshot().iter().any(|w| w.active == sid && w.tabs.contains(&sid) && !w.minimized && w.visible)
}

pub fn set_ctx_sid(sid: Option<usize>) {
    REG.with(|r| r.borrow_mut().ctx_sid = sid);
}

/// 操作の対象となる分離ウィンドウのゲーム：IPC 処理中ならそのページ、そうでなければ前面の分離ウィンドウの前面タブ
pub fn foreground_active_sid() -> Option<usize> {
    REG.with(|r| {
        let reg = r.borrow();
        if let Some(s) = reg.ctx_sid {
            return Some(s);
        }
        let fg = crate::winutil::FG_DETACHED.load(std::sync::atomic::Ordering::Relaxed);
        if fg == 0 {
            return None;
        }
        reg.wins.iter().find(|w| w.hwnd == fg).map(|w| w.active)
    })
}

pub fn foreground_win() -> Option<usize> {
    let fg = crate::winutil::FG_DETACHED.load(std::sync::atomic::Ordering::Relaxed);
    if fg == 0 {
        return None;
    }
    REG.with(|r| r.borrow().wins.iter().find(|w| w.hwnd == fg).map(|w| w.id))
}

/// メインウィンドウが前面になったとき（Focused イベント）に、分離ウィンドウの前面扱いを外す
pub fn clear_foreground() {
    crate::winutil::FG_DETACHED.store(0, std::sync::atomic::Ordering::Relaxed);
}

pub fn mark_foreground(id: usize) {
    if let Some(i) = info(id) {
        crate::winutil::FG_DETACHED.store(i.hwnd, std::sync::atomic::Ordering::Relaxed);
    }
}

pub fn window_rects() -> Vec<(usize, Rect)> {
    REG.with(|r| {
        r.borrow()
            .wins
            .iter()
            .filter_map(|w| {
                let mut rc = RECT::default();
                unsafe { GetWindowRect(HWND(w.hwnd as *mut _), &mut rc).ok()? };
                Some((w.id, Rect::from_win(rc)))
            })
            .collect()
    })
}

/// ドロップ先の判定に使うメイン窓の範囲と、外縁の猶予（px）。
/// 窓の縁から NEAR px の内側の帯（画面いっぱいの窓は作業領域の端から EDGE px とタスクバーの上）で離したら
/// 「新しい窓へ分離」にする。窓の外まで持っていかなくても分離できる
pub fn drop_main_rect(hwnd: isize, threshold_px: i32) -> Option<(Rect, i32)> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    const EDGE: i32 = 48;
    const NEAR: i32 = 40;
    let r = hwnd_rect(hwnd)?;
    let wa = unsafe {
        let mon = MonitorFromWindow(HWND(hwnd as *mut _), MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return Some((r, threshold_px));
        }
        Rect::from_win(mi.rcWork)
    };
    let c = Rect { left: r.left.max(wa.left), top: r.top.max(wa.top), right: r.right.min(wa.right), bottom: r.bottom.min(wa.bottom) };
    let covers = c.left <= wa.left + 2 && c.top <= wa.top + 2 && c.right >= wa.right - 2 && c.bottom >= wa.bottom - 2;
    // 窓の外に出さなくても、縁のすぐ内側（NEAR px）で離せば分離（画面いっぱいの窓は帯を少し広く）
    let _ = threshold_px;
    Some(if covers { (c.inflate(-EDGE), 0) } else { (r.inflate(-NEAR), 0) })
}

pub fn hwnd_rect(hwnd: isize) -> Option<Rect> {
    let mut rc = RECT::default();
    unsafe { GetWindowRect(HWND(hwnd as *mut _), &mut rc).ok()? };
    Some(Rect::from_win(rc))
}

/// 新しい分離ウィンドウを登録する（タブは attach_tab で足す）
pub fn register(window: Window, hwnd: isize) -> usize {
    REG.with(|r| {
        let mut reg = r.borrow_mut();
        let id = reg.next_id;
        reg.next_id += 1;
        reg.wins.push(DetachedWin { id, window, hwnd, tabs: Vec::new(), active: 0, fullscreen: false, pip: None });
        sync_hwnd_list(&reg);
        snap::install(hwnd);
        id
    })
}

pub fn add_tab(id: usize, sid: usize, make_active: bool) {
    REG.with(|r| {
        let mut reg = r.borrow_mut();
        for w in reg.wins.iter_mut() {
            w.tabs.retain(|s| *s != sid);
            if w.active == sid {
                w.active = w.tabs.first().copied().unwrap_or(0);
            }
        }
        if let Some(w) = reg.wins.iter_mut().find(|w| w.id == id) {
            w.tabs.push(sid);
            if make_active || w.active == 0 {
                w.active = sid;
            }
        }
    });
}

/// タブを外す（窓が空になったら prune_empty で閉じる）
pub fn remove_tab(sid: usize) {
    REG.with(|r| {
        let mut reg = r.borrow_mut();
        for w in reg.wins.iter_mut() {
            if w.tabs.contains(&sid) {
                w.tabs.retain(|s| *s != sid);
                if w.active == sid {
                    w.active = w.tabs.first().copied().unwrap_or(0);
                }
            }
        }
    });
}

pub fn set_active(id: usize, sid: usize) -> bool {
    REG.with(|r| {
        let mut reg = r.borrow_mut();
        if let Some(w) = reg.wins.iter_mut().find(|w| w.id == id && w.tabs.contains(&sid)) {
            w.active = sid;
            true
        } else {
            false
        }
    })
}

/// 窓の中のタブを順送り（Ctrl+Tab）・番号指定（Alt+1〜9）する
pub fn cycle_tab(id: usize, forward: bool) -> Option<usize> {
    REG.with(|r| {
        let mut reg = r.borrow_mut();
        let w = reg.wins.iter_mut().find(|w| w.id == id)?;
        if w.tabs.is_empty() {
            return None;
        }
        let i = w.tabs.iter().position(|s| *s == w.active).unwrap_or(0);
        let n = w.tabs.len();
        let next = if forward { (i + 1) % n } else { (i + n - 1) % n };
        w.active = w.tabs[next];
        Some(w.active)
    })
}

pub fn jump_tab(id: usize, idx: usize) -> Option<usize> {
    REG.with(|r| {
        let mut reg = r.borrow_mut();
        let w = reg.wins.iter_mut().find(|w| w.id == id)?;
        let sid = *w.tabs.get(idx)?;
        w.active = sid;
        Some(sid)
    })
}

pub fn set_title(id: usize, title: &str) {
    let title = &*crate::i18n::tr(title);
    REG.with(|r| {
        if let Some(w) = r.borrow().wins.iter().find(|w| w.id == id) {
            if w.window.title() != title {
                w.window.set_title(title);
            }
        }
    });
}

pub fn focus(id: usize) {
    REG.with(|r| {
        if let Some(w) = r.borrow().wins.iter().find(|w| w.id == id) {
            w.window.set_visible(true);
            w.window.set_minimized(false);
            w.window.set_focus();
        }
    });
}

pub fn toggle_fullscreen(id: usize) {
    REG.with(|r| {
        let mut reg = r.borrow_mut();
        if let Some(w) = reg.wins.iter_mut().find(|w| w.id == id) {
            w.fullscreen = !w.fullscreen;
            w.window.set_fullscreen(if w.fullscreen { Some(Fullscreen::Borderless(None)) } else { None });
        }
    });
}

/// v1.4.0（A-03）ミニ PiP の大きさと位置：作業領域の右下に、幅は画面の 3 割（最小 360px）・縦横比はそのまま
pub fn pip_rect(work: (i32, i32, i32, i32), inner: (u32, u32), bar_px: u32) -> [i32; 4] {
    let (l, t, r, b) = work;
    let w = (((r - l) as f32) * 0.3).max(360.0) as i32;
    let game_h = inner.1.saturating_sub(bar_px).max(1) as f32;
    let aspect = game_h / inner.0.max(1) as f32;
    let h = (w as f32 * aspect) as i32 + bar_px as i32;
    let m = 16;
    [(r - w - m).max(l), (b - h - m).max(t), w, h]
}

/// PiP の入り・切り。戻り値は新しい状態（true＝PiP 中）
pub fn toggle_pip(id: usize, bar_px: u32, always_on_top: bool) -> bool {
    use tao::dpi::{PhysicalPosition, PhysicalSize as PS};
    REG.with(|r| {
        let mut reg = r.borrow_mut();
        let Some(w) = reg.wins.iter_mut().find(|w| w.id == id) else { return false };
        if let Some(p) = w.pip.take() {
            crate::winutil::apply_window_opacity_and_passthrough(w.hwnd, 100, false);
            w.window.set_decorations(true);
            w.window.set_always_on_top(always_on_top);
            w.window.set_outer_position(PhysicalPosition::new(p.saved[0], p.saved[1]));
            w.window.set_inner_size(PS::new(p.saved[2].max(320) as u32, p.saved[3].max(200) as u32));
            return false;
        }
        if w.fullscreen {
            w.fullscreen = false;
            w.window.set_fullscreen(None);
        }
        let pos = w.window.outer_position().map(|p| (p.x, p.y)).unwrap_or((100, 100));
        let inner = w.window.inner_size();
        let saved = [pos.0, pos.1, inner.width as i32, inner.height as i32];
        let center = (pos.0 + inner.width as i32 / 2, pos.1 + inner.height as i32 / 2);
        let Some(work) = work_area_at(center) else { return false };
        let pr = pip_rect(work, (inner.width, inner.height), bar_px);
        w.window.set_decorations(false);
        w.window.set_always_on_top(true);
        w.window.set_inner_size(PS::new(pr[2] as u32, pr[3] as u32));
        // 枠（縁の太さ）の分だけ外側が大きくなるので、外側の大きさで右下に合わせ直す
        let outer = w.window.outer_size();
        let (l, t, r, b) = work;
        let x = (r - outer.width as i32 - 16).max(l);
        let y = (b - outer.height as i32 - 16).max(t);
        let _ = pr;
        w.window.set_outer_position(PhysicalPosition::new(x, y));
        let st = PipState { saved, opacity: 90, click_through: false };
        crate::winutil::apply_window_opacity_and_passthrough(w.hwnd, st.opacity, false);
        w.pip = Some(st);
        true
    })
}

/// PiP の不透明度（30〜100%）
pub fn pip_set_opacity(id: usize, pct: u8) {
    REG.with(|r| {
        if let Some(w) = r.borrow_mut().wins.iter_mut().find(|w| w.id == id) {
            if let Some(p) = w.pip.as_mut() {
                p.opacity = pct.clamp(30, 100);
                crate::winutil::apply_window_opacity_and_passthrough(w.hwnd, p.opacity, p.click_through);
            }
        }
    });
}

/// PiP の窓があれば、そのクリック透過をまとめて切り替える。戻り値：Some(新しい状態)／PiP が無ければ None
pub fn pip_toggle_click_through() -> Option<bool> {
    REG.with(|r| {
        let mut reg = r.borrow_mut();
        let on = !reg.wins.iter().filter_map(|w| w.pip).any(|p| p.click_through);
        let mut any = false;
        for w in reg.wins.iter_mut() {
            if let Some(p) = w.pip.as_mut() {
                any = true;
                p.click_through = on;
                crate::winutil::apply_window_opacity_and_passthrough(w.hwnd, p.opacity, on);
            }
        }
        any.then_some(on)
    })
}

/// ボスキー：すべての分離ウィンドウを隠す／戻す
pub fn set_all_visible(visible: bool) {
    REG.with(|r| {
        let mut reg = r.borrow_mut();
        reg.hidden_by_boss = !visible;
        for w in &reg.wins {
            w.window.set_visible(visible);
        }
    });
}

pub fn set_all_always_on_top(on: bool) {
    REG.with(|r| {
        // PiP は常に最前面のまま
        for w in r.borrow().wins.iter().filter(|w| w.pip.is_none()) {
            w.window.set_always_on_top(on);
        }
    });
}

/// 窓の外枠の位置・大きさ（物理 px）。ワークスペース保存と「前回の位置」記憶に使う
pub fn outer_bounds(id: usize) -> Option<[i32; 4]> {
    REG.with(|r| {
        let reg = r.borrow();
        let w = reg.wins.iter().find(|w| w.id == id)?;
        // PiP 中は小さい窓の大きさではなく、PiP にする前の位置と大きさを覚える
        if let Some(p) = w.pip {
            return Some(p.saved);
        }
        let p = w.window.outer_position().ok()?;
        let s = w.window.inner_size();
        Some([p.x, p.y, s.width as i32, s.height as i32])
    })
}

/// タブが無くなった窓を閉じる（tao の Window を捨てると HWND も消える）。閉じた窓の番号を返す
pub fn prune_empty() -> Vec<usize> {
    // 閉じる窓に付けていた設定・通知などを先にメインへ戻す（REG を借りたまま呼ばない）
    let closing: Vec<isize> = REG.with(|r| r.borrow().wins.iter().filter(|w| w.tabs.is_empty()).map(|w| w.hwnd).collect());
    for hwnd in closing {
        crate::native_host::release_popups_of(hwnd);
    }
    REG.with(|r| {
        let mut reg = r.borrow_mut();
        let gone: Vec<usize> = reg.wins.iter().filter(|w| w.tabs.is_empty()).map(|w| w.id).collect();
        reg.wins.retain(|w| !w.tabs.is_empty());
        sync_hwnd_list(&reg);
        gone
    })
}

/// 全タブ一覧（窓番号, sid）
pub fn all_tabs() -> Vec<(usize, usize)> {
    REG.with(|r| r.borrow().wins.iter().flat_map(|w| w.tabs.iter().map(move |s| (w.id, *s))).collect())
}

/// 新しい分離ウィンドウの初期サイズ（論理 px）：前回の記憶＞ゲームの解像度＋キーバー
/// v1.1.1 新しい分離ウィンドウが画面の外へはみ出さないように左上を寄せる（全部の値は物理 px）
pub fn fit_in(pos: (i32, i32), size: (i32, i32), work: (i32, i32, i32, i32)) -> (i32, i32) {
    let (l, t, r, b) = work;
    let x = pos.0.min(r - size.0).max(l);
    let y = pos.1.min(b - size.1).max(t);
    (x, y)
}

/// 点（ドロップした位置）があるモニターの作業領域（タスクバーを除く）
pub fn work_area_at(pt: (i32, i32)) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    unsafe {
        let mon = MonitorFromPoint(POINT { x: pt.0, y: pt.1 }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return None;
        }
        let w = mi.rcWork;
        Some((w.left, w.top, w.right, w.bottom))
    }
}

pub fn initial_size(cfg: &DetachConfig, key: &str, game_w: u32, game_h: u32, bar_h: f64, dpi: f64) -> (Option<(i32, i32)>, (u32, u32)) {
    if cfg.remember_detached_bounds {
        if let Some(b) = cfg.last_bounds.get(key) {
            let d = dpi.max(0.5);
            return (
                Some((b[0], b[1])),
                (((b[2] as f64) / d).round() as u32, ((b[3] as f64) / d).round() as u32),
            );
        }
    }
    let w = game_w.clamp(480, 1600);
    let h = ((game_h as f64) * (w as f64) / (game_w.max(1) as f64)).round() as u32 + bar_h.round() as u32;
    (None, (w, h.clamp(320, 1200)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pip_goes_to_bottom_right_keeping_aspect() {
        // 1920x1040 の作業領域・ゲーム 1280x720＋キーバー 36px
        let r = pip_rect((0, 0, 1920, 1040), (1280, 756), 36);
        assert_eq!(r[2], 576);
        assert_eq!(r[3], 324 + 36);
        assert_eq!(r[0] + r[2], 1920 - 16);
        assert_eq!(r[1] + r[3], 1040 - 16);
        // 小さい画面でも 360px は確保
        assert_eq!(pip_rect((0, 0, 1000, 700), (640, 400), 40)[2], 360);
    }

    #[test]
    fn new_window_stays_on_screen() {
        let work = (0, 0, 1920, 1040);
        // 右端で離した → 窓の幅だけ左へ寄せる
        assert_eq!(fit_in((1846, 484), (1320, 840), work), (600, 200));
        // 収まるならそのまま
        assert_eq!(fit_in((100, 100), (800, 600), work), (100, 100));
        // 窓が画面より大きいときは左上に合わせる
        assert_eq!(fit_in((500, 500), (2500, 1500), work), (0, 0));
    }

    #[test]
    fn detach_config_roundtrip_and_clamp() {
        let mut c = DetachConfig::default();
        c.on_close_detached = "close_game".into();
        c.last_bounds.insert("play.games.dmm.co.jp:aigis".into(), [10, 20, 960, 700]);
        let back = DetachConfig::from_json(&c.to_value());
        assert_eq!(back, c);
        let bad = DetachConfig::from_json(&json!({ "on_close_detached": "explode", "drag_out_threshold_px": 9999 }));
        assert_eq!(bad.on_close_detached, "redock_to_multiview");
        assert_eq!(bad.drag_out_threshold_px, 400);
        assert_eq!(DetachConfig::from_json(&Value::Null), DetachConfig::default());
    }

    #[test]
    fn initial_size_prefers_remembered_bounds() {
        let mut c = DetachConfig::default();
        let (pos, size) = initial_size(&c, "k", 960, 640, 36.0, 1.0);
        assert!(pos.is_none());
        assert_eq!(size, (960, 676));
        c.last_bounds.insert("k".into(), [100, 50, 1500, 1000]);
        let (pos, size) = initial_size(&c, "k", 960, 640, 36.0, 1.5);
        assert_eq!(pos, Some((100, 50)));
        assert_eq!(size, (1000, 667));
        c.remember_detached_bounds = false;
        assert!(initial_size(&c, "k", 960, 640, 36.0, 1.5).0.is_none());
    }
}
