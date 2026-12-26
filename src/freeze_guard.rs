//! v1.0 7章：WebView2 ゲーム本体の長時間フリーズ対策（4 層）。
//!
//! 1. GPU / レンダラー異常の種類ごとの扱い（GPU 終了の自動復旧は設定で切替、応答なしは通知）
//! 2. 操作起点の描画フリーズ検知：表示中のゲームを触ったあと、`draw_hang_timeout_sec` 秒以上
//!    「描画の要求（FPS）」も「通信の応答」も無いときだけ知らせる。静止したタイトル画面・裏タブ・無操作では発火しない
//! 3. モニタ消灯・ロックからの復帰で、表示中の WebView2 を見え方だけ付け直す（IsVisible の入れ直し）
//! 4. 予防リフレッシュ：連続稼働 N 時間＋無操作 M 分＋録画していないときだけ、1 本ずつ読み直す

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FreezeGuardConfig {
    pub auto_recover_gpu_exit: bool,
    pub draw_hang_detect_enabled: bool,
    pub draw_hang_timeout_sec: u64,
    pub draw_hang_auto_reload: bool,
    pub resync_on_display_wake: bool,
    /// 0 = OFF（3 / 4 / 6 時間）
    pub preventive_reload_hours: u64,
    pub preventive_reload_idle_min: u64,
    /// #22 1 本のゲームのメモリがこれを超えたら読み直す（MB）。0 = OFF（既定）
    pub mem_swap_mb: u64,
    /// #53 前回のゲームを開き直すとき、最後に見ていた 1 本だけ読み込む（既定 OFF）
    pub lazy_restore: bool,
    /// #53 この分数見ていないゲームのタブを閉じる。0 = OFF（既定）
    pub idle_tab_close_min: u64,
}

impl Default for FreezeGuardConfig {
    fn default() -> Self {
        FreezeGuardConfig {
            auto_recover_gpu_exit: true,
            draw_hang_detect_enabled: true,
            draw_hang_timeout_sec: 20,
            draw_hang_auto_reload: false,
            resync_on_display_wake: true,
            preventive_reload_hours: 0,
            preventive_reload_idle_min: 10,
            mem_swap_mb: 0,
            lazy_restore: false,
            idle_tab_close_min: 0,
        }
    }
}

impl FreezeGuardConfig {
    pub fn from_json(v: &Value) -> Self {
        let mut c = FreezeGuardConfig::default();
        if !v.is_object() {
            return c;
        }
        if let Some(b) = v["auto_recover_gpu_exit"].as_bool() { c.auto_recover_gpu_exit = b; }
        if let Some(b) = v["draw_hang_detect_enabled"].as_bool() { c.draw_hang_detect_enabled = b; }
        if let Some(n) = v["draw_hang_timeout_sec"].as_u64() { c.draw_hang_timeout_sec = n.clamp(10, 300); }
        if let Some(b) = v["draw_hang_auto_reload"].as_bool() { c.draw_hang_auto_reload = b; }
        if let Some(b) = v["resync_on_display_wake"].as_bool() { c.resync_on_display_wake = b; }
        if let Some(n) = v["preventive_reload_hours"].as_u64() {
            c.preventive_reload_hours = if matches!(n, 3 | 4 | 6) { n } else { 0 };
        }
        if let Some(n) = v["preventive_reload_idle_min"].as_u64() { c.preventive_reload_idle_min = n.clamp(5, 120); }
        if let Some(n) = v["mem_swap_mb"].as_u64() {
            c.mem_swap_mb = if MEM_SWAP_CHOICES.contains(&n) { n } else { 0 };
        }
        if let Some(b) = v["lazy_restore"].as_bool() { c.lazy_restore = b; }
        if let Some(n) = v["idle_tab_close_min"].as_u64() {
            c.idle_tab_close_min = if IDLE_TAB_CHOICES.contains(&n) { n } else { 0 };
        }
        c
    }

    pub fn to_value(&self) -> Value {
        json!({
            "auto_recover_gpu_exit": self.auto_recover_gpu_exit,
            "draw_hang_detect_enabled": self.draw_hang_detect_enabled,
            "draw_hang_timeout_sec": self.draw_hang_timeout_sec,
            "draw_hang_auto_reload": self.draw_hang_auto_reload,
            "resync_on_display_wake": self.resync_on_display_wake,
            "preventive_reload_hours": self.preventive_reload_hours,
            "preventive_reload_idle_min": self.preventive_reload_idle_min,
            "mem_swap_mb": self.mem_swap_mb,
            "lazy_restore": self.lazy_restore,
            "idle_tab_close_min": self.idle_tab_close_min,
        })
    }
}

// ---- 通信の最後の応答時刻（watch.rs の CDP 監視が書き込む） ----

fn net_map() -> &'static Mutex<HashMap<usize, Instant>> {
    static M: OnceLock<Mutex<HashMap<usize, Instant>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn note_network(sid: usize) {
    if let Ok(mut m) = net_map().lock() {
        m.insert(sid, Instant::now());
    }
}

pub fn last_network(sid: usize) -> Option<Instant> {
    net_map().lock().ok().and_then(|m| m.get(&sid).copied())
}

pub fn forget_network(sid: usize) {
    if let Ok(mut m) = net_map().lock() {
        m.remove(&sid);
    }
}

// ---- 2 層目：操作起点の描画フリーズ検知 ----

#[derive(Debug, Default)]
pub struct HangWatch {
    /// (sid, 最初に操作した時刻)。生きている合図（描画・通信）が来たら外す
    armed: Option<(usize, Instant)>,
    /// 一度知らせたゲーム（生きている合図が来るまで再通知しない）
    fired: HashSet<usize>,
}

impl HangWatch {
    /// 表示中のゲームを触ったとき。すでに同じゲームで待っているなら最初の時刻のまま
    pub fn on_input(&mut self, sid: usize, now: Instant) {
        match self.armed {
            Some((s, _)) if s == sid => {}
            _ => self.armed = Some((sid, now)),
        }
    }

    /// 表示が変わった・最小化した・録画で守るなど、見張りをやめるとき
    pub fn disarm(&mut self) {
        self.armed = None;
    }

    /// 見回り。`last_draw` は FPS>0 の報告の最終時刻、`last_net` は通信応答の最終時刻（不明なら None）。
    /// 通信の情報が取れない（CDP 監視 OFF）ときは誤検知を避けて判定しない
    pub fn check(
        &mut self,
        now: Instant,
        last_draw: Option<Instant>,
        last_net: Option<Instant>,
        net_known: bool,
        timeout: Duration,
    ) -> Option<usize> {
        let (sid, t0) = self.armed?;
        let alive = last_draw.map(|t| t > t0).unwrap_or(false) || last_net.map(|t| t > t0).unwrap_or(false);
        if alive {
            self.armed = None;
            self.fired.remove(&sid);
            return None;
        }
        if !net_known {
            return None;
        }
        if now.saturating_duration_since(t0) >= timeout && !self.fired.contains(&sid) {
            self.fired.insert(sid);
            self.armed = None;
            return Some(sid);
        }
        None
    }

}

// ---- #55 GPU プロセスだけが落ちたとき ----

/// 見え方を付け直してから、描画が戻るのを待つ長さ。過ぎたら従来どおり読み直す
pub const GPU_RECOVER_WAIT: Duration = Duration::from_secs(8);
/// 落ちる直前にこの長さ以内の FPS の報告があったゲームだけ「描画が戻ったか」を確かめられる
pub const GPU_FPS_FRESH: Duration = Duration::from_secs(15);

/// GPU プロセスが落ちても、すぐには読み直さない（ゲームの進み具合とログインを保つ）。
/// WebView2 は GPU プロセスを自分で立ち上げ直すので、見え方を付け直して描画が戻るかを待つ。
/// 戻ったかは FPS の報告（描画の要求）で見る。報告が来ていないゲームは確かめられないので従来どおり読み直す
#[derive(Debug, Default)]
pub struct GpuRecover {
    /// (sid, 付け直した時刻)
    pending: HashMap<usize, Instant>,
}

impl GpuRecover {
    /// 読み直さずに待てるか（表示中で、落ちる直前まで FPS の報告があった）
    pub fn can_wait(shown: bool, fps_updated_at: Option<Instant>, now: Instant) -> bool {
        shown && fps_updated_at.map(|t| now.saturating_duration_since(t) <= GPU_FPS_FRESH).unwrap_or(false)
    }

    pub fn start(&mut self, sid: usize, now: Instant) {
        self.pending.entry(sid).or_insert(now);
    }

    pub fn is_pending(&self, sid: usize) -> bool {
        self.pending.contains_key(&sid)
    }

    pub fn forget(&mut self, sid: usize) {
        self.pending.remove(&sid);
    }

    /// 見回り。描画が戻ったものは外す。待ち時間を過ぎても戻らないもの（読み直す）を返す
    pub fn due(&mut self, now: Instant, last_draw: impl Fn(usize) -> Option<Instant>) -> Vec<usize> {
        let mut out = Vec::new();
        self.pending.retain(|&sid, t0| {
            if last_draw(sid).map(|t| t > *t0).unwrap_or(false) {
                return false;
            }
            if now.saturating_duration_since(*t0) >= GPU_RECOVER_WAIT {
                out.push(sid);
                return false;
            }
            true
        });
        out.sort_unstable();
        out
    }
}

// ---- #54 GDI・USER ハンドルの見張り ----
// Windows は 1 プロセスあたり GDI・USER とも既定 10,000 個まで。使い切ると画面が描けなくなるので、
// 近づいたら一度だけ知らせ、記録にも残す

/// 既定の上限（レジストリで変えていない Windows の値）
pub const GUI_HANDLE_LIMIT: u32 = 10_000;
/// この割合を超えたら知らせる
pub const GUI_HANDLE_WARN: u32 = 8_000;
/// 見る間隔
pub const GUI_HANDLE_EVERY: Duration = Duration::from_secs(300);

/// このプロセスの GDI と USER の数（GDI, USER）
#[cfg(windows)]
pub fn gui_handles() -> (u32, u32) {
    use windows::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS};
    unsafe {
        let p = GetCurrentProcess();
        (GetGuiResources(p, GR_GDIOBJECTS), GetGuiResources(p, GR_USEROBJECTS))
    }
}

#[derive(Default)]
pub struct GuiHandleWatch {
    last_check: Option<Instant>,
    warned: bool,
}

/// 見回りの結果
#[derive(Debug, PartialEq, Eq)]
pub enum GuiHandleNote {
    /// 記録だけ（gdi, user）
    Log(u32, u32),
    /// 上限に近い。一度だけ知らせる（gdi, user）
    Warn(u32, u32),
}

impl GuiHandleWatch {
    /// 測る時刻か
    pub fn due(&mut self, now: Instant) -> bool {
        if self.last_check.is_some_and(|t| now.saturating_duration_since(t) < GUI_HANDLE_EVERY) {
            return false;
        }
        self.last_check = Some(now);
        true
    }

    /// 測った数を見て、知らせるか決める。上限から十分下がったらまた知らせられるようにする
    pub fn judge(&mut self, gdi: u32, user: u32) -> GuiHandleNote {
        let top = gdi.max(user);
        if top >= GUI_HANDLE_WARN && !self.warned {
            self.warned = true;
            return GuiHandleNote::Warn(gdi, user);
        }
        if top < GUI_HANDLE_WARN / 2 {
            self.warned = false;
        }
        GuiHandleNote::Log(gdi, user)
    }
}

// ---- #22 メモリが増えたゲームを読み直す（既定 OFF） ----

/// 設定で選べる値（MB）。0 = OFF
pub const MEM_SWAP_CHOICES: [u64; 4] = [0, 1536, 2048, 3072];
/// 同じゲームはこの間隔より短く読み直さない
pub const MEM_SWAP_COOLDOWN: Duration = Duration::from_secs(30 * 60);
/// 測る間隔（2 回続けて超えたら読み直す）
pub const MEM_SWAP_EVERY: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct MemSwap {
    last_check: Option<Instant>,
    over: HashMap<usize, u8>,
    last_swap: HashMap<usize, Instant>,
}

impl MemSwap {
    /// `samples`：(ゲーム, メモリ MB, 今読み直してよいか)。2 回続けて超えたもののうち一番大きい 1 本を返す
    pub fn pick(&mut self, limit_mb: u64, samples: &[(usize, u64, bool)], now: Instant) -> Option<usize> {
        if limit_mb == 0 {
            self.over.clear();
            return None;
        }
        if self.last_check.is_some_and(|t| now.saturating_duration_since(t) < MEM_SWAP_EVERY) {
            return None;
        }
        self.last_check = Some(now);
        self.over.retain(|sid, _| samples.iter().any(|x| x.0 == *sid));
        let mut best: Option<(usize, u64)> = None;
        for &(sid, mb, allowed) in samples {
            if mb < limit_mb {
                self.over.remove(&sid);
                continue;
            }
            let n = self.over.entry(sid).or_insert(0);
            *n = n.saturating_add(1);
            let cooled = self.last_swap.get(&sid).is_none_or(|t| now.saturating_duration_since(*t) >= MEM_SWAP_COOLDOWN);
            if *n >= 2 && allowed && cooled && best.is_none_or(|b| mb > b.1) {
                best = Some((sid, mb));
            }
        }
        let (sid, _) = best?;
        self.over.remove(&sid);
        self.last_swap.insert(sid, now);
        Some(sid)
    }
}

// ---- #53 見ていないゲームのタブを閉じる（既定 OFF） ----

/// 設定で選べる値（分）。0 = OFF
pub const IDLE_TAB_CHOICES: [u64; 4] = [0, 30, 45, 60];

#[derive(Default)]
pub struct IdleTabs {
    seen: HashMap<usize, Instant>,
}

impl IdleTabs {
    /// `tabs`：(ゲーム, 今見えているか, 閉じてはいけないか)。見ないまま `close_min` 分たった一番古い 1 本を返す
    pub fn pick(&mut self, close_min: u64, tabs: &[(usize, bool, bool)], now: Instant) -> Option<usize> {
        self.seen.retain(|sid, _| tabs.iter().any(|t| t.0 == *sid));
        for &(sid, shown, keep) in tabs {
            let e = self.seen.entry(sid).or_insert(now);
            if shown || keep {
                *e = now;
            }
        }
        if close_min == 0 {
            return None;
        }
        let limit = Duration::from_secs(close_min * 60);
        let (sid, _) = self
            .seen
            .iter()
            .filter(|(_, t)| now.saturating_duration_since(**t) >= limit)
            .min_by_key(|(sid, t)| (**t, **sid))
            .map(|(s, t)| (*s, *t))?;
        self.seen.remove(&sid);
        Some(sid)
    }
}

// ---- 4 層目：予防リフレッシュ ----

/// 読み直す候補：録画していない・稼働が N 時間を超えた中で一番古いもの（無操作が M 分以上のときだけ）
pub fn pick_preventive(
    cfg: &FreezeGuardConfig,
    idle_secs: u64,
    any_recording: bool,
    sessions_fresh_at: &[(usize, Instant)],
    now: Instant,
) -> Option<usize> {
    if cfg.preventive_reload_hours == 0 || any_recording || idle_secs < cfg.preventive_reload_idle_min * 60 {
        return None;
    }
    let need = Duration::from_secs(cfg.preventive_reload_hours * 3600);
    sessions_fresh_at
        .iter()
        .filter(|(_, t)| now.saturating_duration_since(*t) >= need)
        .min_by_key(|(_, t)| *t)
        .map(|(sid, _)| *sid)
}

// ---- 3 層目：モニタ消灯・ロックからの復帰 ----

pub mod wake {
    use std::sync::Mutex;

    use tao::event_loop::EventLoopProxy;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Power::{RegisterPowerSettingNotification, POWERBROADCAST_SETTING};
    use windows::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
    use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_WINDOW_HANDLE, PBT_POWERSETTINGCHANGE, WM_POWERBROADCAST, WM_WTSSESSION_CHANGE};

    use crate::session::UserEvent;

    const WTS_SESSION_LOCK: usize = 0x7;
    const WTS_SESSION_UNLOCK: usize = 0x8;

    /// Windows が画面ロック中か
    static LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    pub fn locked() -> bool {
        LOCKED.load(std::sync::atomic::Ordering::Relaxed)
    }

    static PROXY: Mutex<Option<EventLoopProxy<UserEvent>>> = Mutex::new(None);

    fn notify() {
        if let Ok(g) = PROXY.lock() {
            if let Some(p) = g.as_ref() {
                let px = p.clone();
                // 復帰直後は GPU・画面の準備が整っていないことがあるので 500ms 待つ
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    let _ = px.send_event(UserEvent::Feature(crate::features::FeatureEvent::DisplayWake));
                });
            }
        }
    }

    unsafe extern "system" fn subclass_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
        if msg == WM_POWERBROADCAST && wp.0 as u32 == PBT_POWERSETTINGCHANGE && lp.0 != 0 {
            let s = &*(lp.0 as *const POWERBROADCAST_SETTING);
            if s.PowerSetting == GUID_CONSOLE_DISPLAY_STATE && s.DataLength >= 4 {
                // 0 = 消灯, 1 = 点灯, 2 = 暗転
                if s.Data[0] == 1 {
                    notify();
                }
            }
        } else if msg == WM_WTSSESSION_CHANGE && wp.0 == WTS_SESSION_LOCK {
            LOCKED.store(true, std::sync::atomic::Ordering::Relaxed);
        } else if msg == WM_WTSSESSION_CHANGE && wp.0 == WTS_SESSION_UNLOCK {
            LOCKED.store(false, std::sync::atomic::Ordering::Relaxed);
            notify();
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }

    /// メインウィンドウに登録する（失敗しても何もしない）
    pub fn install(main_hwnd: isize, proxy: EventLoopProxy<UserEvent>) {
        if let Ok(mut g) = PROXY.lock() {
            *g = Some(proxy);
        }
        unsafe {
            let h = HWND(main_hwnd as *mut _);
            let _ = SetWindowSubclass(h, Some(subclass_proc), 0x5745, 0);
            let _ = RegisterPowerSettingNotification(h.into(), &GUID_CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE);
            let _ = WTSRegisterSessionNotification(h, NOTIFY_FOR_THIS_SESSION);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_title_screen_without_input_never_fires() {
        let mut h = HangWatch::default();
        let t0 = Instant::now();
        // 操作していない＝武装していない → FPS 0 のままでも何も起きない
        for s in 0..100 {
            assert_eq!(h.check(t0 + Duration::from_secs(s), None, None, true, Duration::from_secs(20)), None);
        }
    }

    #[test]
    fn input_then_no_draw_no_network_fires_once() {
        let mut h = HangWatch::default();
        let t0 = Instant::now();
        h.on_input(1, t0);
        h.on_input(1, t0 + Duration::from_secs(5)); // 連打しても最初の時刻のまま
        assert_eq!(h.check(t0 + Duration::from_secs(19), None, None, true, Duration::from_secs(20)), None);
        assert_eq!(h.check(t0 + Duration::from_secs(20), None, None, true, Duration::from_secs(20)), Some(1));
        h.on_input(1, t0 + Duration::from_secs(21));
        assert_eq!(h.check(t0 + Duration::from_secs(60), None, None, true, Duration::from_secs(20)), None, "知らせたあとは生きている合図が来るまで再通知しない");
    }

    #[test]
    fn draw_or_network_after_input_means_alive() {
        let mut h = HangWatch::default();
        let t0 = Instant::now();
        h.on_input(2, t0);
        assert_eq!(h.check(t0 + Duration::from_secs(30), Some(t0 + Duration::from_secs(1)), None, true, Duration::from_secs(20)), None);
        h.on_input(2, t0 + Duration::from_secs(40));
        assert_eq!(h.check(t0 + Duration::from_secs(70), None, Some(t0 + Duration::from_secs(45)), true, Duration::from_secs(20)), None);
        // 操作より前の描画は「生きている」に数えない
        h.on_input(2, t0 + Duration::from_secs(100));
        assert_eq!(h.check(t0 + Duration::from_secs(121), Some(t0 + Duration::from_secs(99)), None, true, Duration::from_secs(20)), Some(2));
    }

    #[test]
    fn unknown_network_disables_detection() {
        let mut h = HangWatch::default();
        let t0 = Instant::now();
        h.on_input(3, t0);
        assert_eq!(h.check(t0 + Duration::from_secs(99), None, None, false, Duration::from_secs(20)), None);
    }

    #[test]
    fn preventive_reload_guards() {
        let mut c = FreezeGuardConfig::default();
        let now = Instant::now();
        let old = now - Duration::from_secs(5 * 3600);
        let newer = now - Duration::from_secs(4 * 3600);
        let fresh = now - Duration::from_secs(60);
        let list = [(1, newer), (2, old), (3, fresh)];
        assert_eq!(pick_preventive(&c, 9999, false, &list, now), None, "既定 OFF");
        c.preventive_reload_hours = 3;
        assert_eq!(pick_preventive(&c, 9999, false, &list, now), Some(2), "一番古いものから");
        assert_eq!(pick_preventive(&c, 599, false, &list, now), None, "操作中は読み直さない");
        assert_eq!(pick_preventive(&c, 9999, true, &list, now), None, "録画中は読み直さない");
    }

    #[test]
    fn config_roundtrip_and_clamp() {
        let c = FreezeGuardConfig::from_json(&json!({"draw_hang_timeout_sec": 1, "preventive_reload_hours": 5}));
        assert_eq!(c.draw_hang_timeout_sec, 10);
        assert_eq!(c.preventive_reload_hours, 0);
        assert_eq!(FreezeGuardConfig::from_json(&c.to_value()), c);
        assert_eq!(FreezeGuardConfig::from_json(&Value::Null), FreezeGuardConfig::default());
    }

    #[test]
    fn gpu_recover_waits_for_frames_then_reloads() {
        let t0 = Instant::now();
        let mut g = GpuRecover::default();
        g.start(1, t0);
        g.start(2, t0);
        assert!(g.is_pending(1));
        // 1 は描画が戻った、2 は戻らない
        let draw = |sid: usize| (sid == 1).then(|| t0 + Duration::from_secs(1));
        assert!(g.due(t0 + Duration::from_secs(2), draw).is_empty(), "待ち時間の内は読み直さない");
        assert!(!g.is_pending(1), "描画が戻ったら外す");
        assert_eq!(g.due(t0 + GPU_RECOVER_WAIT, draw), vec![2], "戻らなければ読み直す");
        assert!(!g.is_pending(2));
        // 落ちる前の描画は「戻った」に数えない
        g.start(3, t0 + Duration::from_secs(5));
        assert_eq!(g.due(t0 + Duration::from_secs(5) + GPU_RECOVER_WAIT, |_| Some(t0)), vec![3]);
    }

    #[test]
    fn gpu_recover_only_waits_when_frames_are_measured() {
        let now = Instant::now() + Duration::from_secs(60);
        assert!(GpuRecover::can_wait(true, Some(now - Duration::from_secs(3)), now));
        assert!(!GpuRecover::can_wait(false, Some(now), now), "見えていないゲームは確かめられない");
        assert!(!GpuRecover::can_wait(true, None, now), "FPS の報告が無いゲームは確かめられない");
        assert!(!GpuRecover::can_wait(true, Some(now - GPU_FPS_FRESH - Duration::from_secs(1)), now));
    }

    #[test]
    fn gui_handles_warn_once_until_they_fall() {
        let mut w = GuiHandleWatch::default();
        assert_eq!(w.judge(500, 300), GuiHandleNote::Log(500, 300));
        assert_eq!(w.judge(8_100, 300), GuiHandleNote::Warn(8_100, 300));
        assert_eq!(w.judge(9_000, 300), GuiHandleNote::Log(9_000, 300));
        assert_eq!(w.judge(3_000, 300), GuiHandleNote::Log(3_000, 300));
        assert_eq!(w.judge(300, 8_500), GuiHandleNote::Warn(300, 8_500));
    }

    #[test]
    fn gui_handles_checked_every_five_minutes() {
        let mut w = GuiHandleWatch::default();
        let t = Instant::now();
        assert!(w.due(t));
        assert!(!w.due(t + Duration::from_secs(60)));
        assert!(w.due(t + GUI_HANDLE_EVERY));
    }

    #[test]
    fn new_options_start_off_and_reject_odd_values() {
        let c = FreezeGuardConfig::default();
        assert_eq!((c.mem_swap_mb, c.lazy_restore, c.idle_tab_close_min), (0, false, 0));
        let c = FreezeGuardConfig::from_json(&json!({"mem_swap_mb": 1536, "lazy_restore": true, "idle_tab_close_min": 45}));
        assert_eq!((c.mem_swap_mb, c.lazy_restore, c.idle_tab_close_min), (1536, true, 45));
        assert_eq!(FreezeGuardConfig::from_json(&c.to_value()), c);
        let c = FreezeGuardConfig::from_json(&json!({"mem_swap_mb": 100, "idle_tab_close_min": 5}));
        assert_eq!((c.mem_swap_mb, c.idle_tab_close_min), (0, 0));
    }

    #[test]
    fn mem_swap_needs_two_readings_and_cools_down() {
        let mut m = MemSwap::default();
        let t = Instant::now();
        let step = MEM_SWAP_EVERY;
        assert_eq!(m.pick(0, &[(1, 5000, true)], t), None);
        assert_eq!(m.pick(1536, &[(1, 1600, true), (2, 900, true)], t), None);
        assert_eq!(m.pick(1536, &[(1, 1600, true)], t + Duration::from_secs(5)), None, "測る間隔より前");
        assert_eq!(m.pick(1536, &[(1, 1600, true), (2, 900, true)], t + step), Some(1));
        assert_eq!(m.pick(1536, &[(1, 1700, true)], t + step * 2), None);
        assert_eq!(m.pick(1536, &[(1, 1700, true)], t + step * 3), None, "読み直したばかり");
        assert_eq!(m.pick(1536, &[(3, 2000, false)], t + step * 4), None);
        assert_eq!(m.pick(1536, &[(3, 2000, false)], t + step * 5), None, "今は読み直せない");
        assert_eq!(m.pick(1536, &[(3, 2000, true)], t + step * 6), Some(3));
    }

    #[test]
    fn idle_tabs_close_the_oldest_unseen_one() {
        let mut w = IdleTabs::default();
        let t = Instant::now();
        let m = |n: u64| t + Duration::from_secs(n * 60);
        assert_eq!(w.pick(30, &[(1, true, false), (2, false, false), (3, false, true)], t), None);
        assert_eq!(w.pick(30, &[(1, true, false), (2, false, false), (3, false, true)], m(29)), None);
        assert_eq!(w.pick(0, &[(1, false, false), (2, false, false)], m(31)), None, "OFF");
        assert_eq!(w.pick(30, &[(1, false, false), (2, false, false), (3, false, true)], m(31)), Some(2));
        assert_eq!(w.pick(30, &[(1, false, false), (3, false, true)], m(32)), None);
        assert_eq!(w.pick(30, &[(1, false, false), (3, false, true)], m(62)), Some(1));
    }
}

// ---- ゲーム自身のメモリ（上限が決まっているゲーム） ----

/// 使用量がこの割合（%）を超えたら知らせる
const GAME_MEM_WARN_PCT: u64 = 90;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameMemAlert {
    /// 上限が近い
    Low,
    /// メモリ切れなどでゲームの中身が止まった
    Stopped,
}

/// ゲームが使っているメモリ（MB）。上限が決まっているゲームだけ、ページから届く
#[derive(Clone, Copy, Default, Debug)]
pub struct GameMem {
    pub used: u32,
    pub max: u32,
    pub stopped: bool,
    warned: bool,
}

impl GameMem {
    /// 新しい数字を覚え、知らせることがあれば返す（同じことは 1 回だけ。読み直して減ったらまた知らせる）
    pub fn note(&mut self, used: u32, max: u32, stopped: bool) -> Option<GameMemAlert> {
        let newly_stopped = stopped && !self.stopped;
        self.used = used;
        self.max = max;
        self.stopped = stopped;
        if newly_stopped {
            return Some(GameMemAlert::Stopped);
        }
        let near = max > 0 && used as u64 * 100 >= max as u64 * GAME_MEM_WARN_PCT;
        let first = near && !self.warned && !stopped;
        self.warned = near;
        first.then_some(GameMemAlert::Low)
    }
}

#[cfg(test)]
mod game_mem_tests {
    use super::*;

    #[test]
    fn warns_once_near_the_limit_and_again_after_reload() {
        let mut m = GameMem::default();
        assert_eq!(m.note(148, 768, false), None);
        assert_eq!(m.note(691, 768, false), None, "90% の手前");
        assert_eq!(m.note(692, 768, false), Some(GameMemAlert::Low));
        assert_eq!(m.note(700, 768, false), None, "同じことは 1 回だけ");
        assert_eq!(m.note(765, 768, true), Some(GameMemAlert::Stopped));
        assert_eq!(m.note(765, 768, true), None);
        assert_eq!(m.note(40, 768, false), None, "読み直した");
        assert_eq!(m.note(700, 768, false), Some(GameMemAlert::Low));
        assert_eq!(GameMem::default().note(0, 0, false), None);
    }
}
