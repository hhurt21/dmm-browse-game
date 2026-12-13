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
        if now.duration_since(t0) >= timeout && !self.fired.contains(&sid) {
            self.fired.insert(sid);
            self.armed = None;
            return Some(sid);
        }
        None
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
        .filter(|(_, t)| now.duration_since(*t) >= need)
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
}
