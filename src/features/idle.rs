//! #2 アイドル自動省電力（放置検知モード）。
//!
//! Win32 `GetLastInputInfo` で無操作時間を見て、設定時間（既定 300 秒）を超えたら全タイルを
//! FPS 上限（既定 15fps）＋ソフト EcoQoS へ落とす。マウス・キーボードを触った瞬間に戻す。
//! 録画中・リプレイ待機中のゲームと、音が鳴っているゲーム（動画再生中の目安）は対象外。

use serde_json::Value;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdleConfig {
    pub enabled: bool,
    pub idle_timeout_sec: u64,
    pub idle_fps_limit: u32,
    pub apply_soft_eco_qos: bool,
    /// v1.4.0（A-01）ほかのアプリが全画面で前面のときも省電力にする（既定 ON）
    pub yield_fullscreen: bool,
    /// そのとき消音もする（既定 ON）
    pub yield_mute: bool,
    /// Windows を画面ロックしたら、すぐ消音と省電力にする（既定 ON）
    pub lock_saver: bool,
    /// 改善案：バッテリー駆動の間はゲームの FPS を 30 までにする（録画中のゲームは除く・既定 ON）
    pub battery_saver: bool,
    /// 改善案：PC 版ゲームが前面の間は、ブラウザ版のゲームを省電力＋消音にする（既定 ON）
    pub pc_front_saver: bool,
}

impl Default for IdleConfig {
    fn default() -> Self {
        IdleConfig { enabled: false, idle_timeout_sec: 300, idle_fps_limit: 15, apply_soft_eco_qos: true, yield_fullscreen: true, yield_mute: true, lock_saver: true, battery_saver: true, pc_front_saver: true }
    }
}

impl IdleConfig {
    pub fn from_json(v: &Value) -> Self {
        let mut c = IdleConfig::default();
        if !v.is_object() {
            return c;
        }
        if let Some(b) = v["enabled"].as_bool() { c.enabled = b; }
        if let Some(n) = v["idle_timeout_sec"].as_u64() { c.idle_timeout_sec = n.clamp(60, 3600); }
        if let Some(n) = v["idle_fps_limit"].as_u64() { c.idle_fps_limit = n.clamp(5, 30) as u32; }
        if let Some(b) = v["apply_soft_eco_qos"].as_bool() { c.apply_soft_eco_qos = b; }
        if let Some(b) = v["yield_fullscreen"].as_bool() { c.yield_fullscreen = b; }
        if let Some(b) = v["yield_mute"].as_bool() { c.yield_mute = b; }
        if let Some(b) = v["lock_saver"].as_bool() { c.lock_saver = b; }
        if let Some(b) = v["battery_saver"].as_bool() { c.battery_saver = b; }
        if let Some(b) = v["pc_front_saver"].as_bool() { c.pc_front_saver = b; }
        c
    }

    pub fn to_value(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "idle_timeout_sec": self.idle_timeout_sec,
            "idle_fps_limit": self.idle_fps_limit,
            "apply_soft_eco_qos": self.apply_soft_eco_qos,
            "yield_fullscreen": self.yield_fullscreen,
            "yield_mute": self.yield_mute,
            "lock_saver": self.lock_saver,
            "battery_saver": self.battery_saver,
            "pc_front_saver": self.pc_front_saver,
        })
    }
}

static ON_BATTERY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 改善案：いまバッテリーで動いているか（最後に poll_battery で見た値）
pub fn on_battery() -> bool {
    ON_BATTERY.load(std::sync::atomic::Ordering::Relaxed)
}

/// 電源の状態を見る。変わったら新しい値を返す（電源の無いデスクトップは常に false）
pub fn poll_battery() -> Option<bool> {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut st = SYSTEM_POWER_STATUS::default();
    let now = unsafe { GetSystemPowerStatus(&mut st) }.is_ok() && st.ACLineStatus == 0;
    let old = ON_BATTERY.swap(now, std::sync::atomic::Ordering::Relaxed);
    (old != now).then_some(now)
}

/// バッテリーのときの FPS（0 = 上限なしも 30 にする）
pub fn battery_fps(base: u32) -> u32 {
    if base == 0 { 30 } else { base.min(30) }
}

static IDLE_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_active(on: bool) {
    IDLE_ACTIVE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// v1.4.0（A-01）ほかのアプリの全画面に譲っている間（省電力・消音）
static YIELD_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static YIELD_MUTE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_yield(active: bool, mute: bool) {
    YIELD_ACTIVE.store(active, std::sync::atomic::Ordering::Relaxed);
    YIELD_MUTE.store(active && mute, std::sync::atomic::Ordering::Relaxed);
}

/// v1.5.0（D-02）--mute で始めた消音（F4 で解く）
static START_MUTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_start_muted(on: bool) {
    START_MUTED.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn start_muted() -> bool {
    START_MUTED.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn yielding() -> bool {
    YIELD_ACTIVE.load(std::sync::atomic::Ordering::Relaxed)
}

/// 譲っていて、消音もするとき
pub fn yield_muted() -> bool {
    YIELD_MUTE.load(std::sync::atomic::Ordering::Relaxed)
}

/// いま放置省電力モード中か（画面同期で FPS 上限を決めるときに読む）。ほかのアプリの全画面に譲っている間も同じ扱い
pub fn is_active() -> bool {
    IDLE_ACTIVE.load(std::sync::atomic::Ordering::Relaxed) || yielding()
}

/// 最後にマウス・キーボードを触ってからの秒数
pub fn idle_secs() -> u64 {
    unsafe {
        let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        if !GetLastInputInfo(&mut li).as_bool() {
            return 0;
        }
        (GetTickCount().wrapping_sub(li.dwTime) as u64) / 1000
    }
}

/// 省電力モードに入る／出るの判定（入るのは閾値以上、出るのは 2 秒以内に触ったとき）
#[derive(Debug, Default)]
pub struct IdleState {
    pub active: bool,
}

impl IdleState {
    /// 状態が変わったら Some(新しい状態)
    pub fn update(&mut self, idle_secs: u64, cfg: &IdleConfig) -> Option<bool> {
        let want = cfg.enabled && if self.active { idle_secs >= 2 } else { idle_secs >= cfg.idle_timeout_sec };
        if want != self.active {
            self.active = want;
            Some(want)
        } else {
            None
        }
    }
}

/// 省電力中のゲームごとの FPS 上限（録画中・音が鳴っているゲームはそのまま）
pub fn idle_fps_for(base_fps: u32, cfg: &IdleConfig, idle_active: bool, protected: bool, playing_audio: bool) -> u32 {
    if !idle_active || protected || playing_audio {
        return base_fps;
    }
    if base_fps == 0 {
        cfg.idle_fps_limit
    } else {
        base_fps.min(cfg.idle_fps_limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enters_after_timeout_and_leaves_on_input() {
        let cfg = IdleConfig { enabled: true, ..Default::default() };
        let mut st = IdleState::default();
        assert_eq!(st.update(299, &cfg), None);
        assert_eq!(st.update(300, &cfg), Some(true));
        assert_eq!(st.update(400, &cfg), None);
        assert_eq!(st.update(0, &cfg), Some(false), "触ったらすぐ戻る");
        let off = IdleConfig::default();
        let mut st2 = IdleState::default();
        assert_eq!(st2.update(9999, &off), None, "既定 OFF では入らない");
    }

    #[test]
    fn protected_and_audio_sessions_keep_their_fps() {
        let cfg = IdleConfig { enabled: true, ..Default::default() };
        assert_eq!(idle_fps_for(0, &cfg, true, false, false), 15);
        assert_eq!(idle_fps_for(60, &cfg, true, false, false), 15);
        assert_eq!(idle_fps_for(10, &cfg, true, false, false), 10);
        assert_eq!(idle_fps_for(60, &cfg, true, true, false), 60, "録画中は落とさない");
        assert_eq!(idle_fps_for(60, &cfg, true, false, true), 60, "音が鳴っている（動画など）は落とさない");
        assert_eq!(idle_fps_for(60, &cfg, false, false, false), 60);
    }

    #[test]
    fn idle_secs_is_readable() {
        let _ = idle_secs();
    }
}
