//! #7 通知サウンド差し替え（`.wav`）＆通知種別ごとの静音／Webhook ルーティング。

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Value};

#[link(name = "winmm")]
extern "system" {
    fn PlaySoundW(pszSound: *const u16, hmod: isize, fdwSound: u32) -> i32;
}

const SND_ASYNC: u32 = 0x0001;
const SND_NODEFAULT: u32 = 0x0002;
const SND_FILENAME: u32 = 0x0002_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotifyRoute {
    pub sound: bool,
    pub toast: bool,
    pub webhook: bool,
    pub night_webhook_only: bool,
}

impl Default for NotifyRoute {
    fn default() -> Self {
        Self { sound: true, toast: true, webhook: true, night_webhook_only: false }
    }
}

pub const CATEGORIES: &[(&str, &str)] = &[
    ("timer", "タイマー・予定"),
    ("stamina", "スタミナ満タン"),
    ("alert", "画面・音のアラート"),
    ("stall", "通信止まり・メモリ警告"),
    ("still", "静止の見張り"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotifyConfig {
    pub wav_path: String,
    pub routes: BTreeMap<String, NotifyRoute>,
}

impl Default for NotifyConfig {
    fn default() -> Self {
        let mut routes = BTreeMap::new();
        for &(k, _) in CATEGORIES {
            routes.insert(k.to_string(), NotifyRoute::default());
        }
        Self { wav_path: String::new(), routes }
    }
}

impl NotifyConfig {
    pub fn route(&self, kind: &str) -> NotifyRoute {
        self.routes.get(kind).copied().unwrap_or_default()
    }

    pub fn from_json(v: &Value) -> Self {
        let mut c = Self::default();
        if let Some(p) = v["wav_path"].as_str() {
            c.wav_path = p.trim().to_string();
        }
        if let Some(obj) = v["routes"].as_object() {
            for &(k, _) in CATEGORIES {
                if let Some(r) = obj.get(k) {
                    c.routes.insert(
                        k.to_string(),
                        NotifyRoute {
                            sound: r["sound"].as_bool().unwrap_or(true),
                            toast: r["toast"].as_bool().unwrap_or(true),
                            webhook: r["webhook"].as_bool().unwrap_or(true),
                            night_webhook_only: r["night_webhook_only"].as_bool().unwrap_or(false),
                        },
                    );
                }
            }
        }
        c
    }

    pub fn to_value(&self) -> Value {
        let mut r = serde_json::Map::new();
        for &(k, _) in CATEGORIES {
            let rt = self.route(k);
            r.insert(
                k.to_string(),
                json!({
                    "sound": rt.sound,
                    "toast": rt.toast,
                    "webhook": rt.webhook,
                    "night_webhook_only": rt.night_webhook_only,
                }),
            );
        }
        json!({
            "wav_path": self.wav_path,
            "routes": Value::Object(r),
        })
    }
}

pub fn eval_route(cfg: &NotifyConfig, kind: &str, in_night: bool, quiet: bool) -> (bool, bool, bool) {
    let r = cfg.route(kind);
    if quiet {
        return (false, false, r.webhook);
    }
    if in_night && r.night_webhook_only {
        return (false, false, r.webhook);
    }
    (r.sound, r.toast, r.webhook)
}

pub fn is_valid_wav(path: &str) -> bool {
    let t = path.trim();
    if t.is_empty() {
        return false;
    }
    let p = Path::new(t);
    t.to_ascii_lowercase().ends_with(".wav") && p.is_file()
}

pub fn play_sound(wav_path: &str) {
    if crate::sidekit::quiet() {
        return;
    }
    if is_valid_wav(wav_path) {
        let wide: Vec<u16> = wav_path.trim().encode_utf16().chain(Some(0)).collect();
        let ok = unsafe { PlaySoundW(wide.as_ptr(), 0, SND_FILENAME | SND_ASYNC | SND_NODEFAULT) };
        if ok != 0 {
            return;
        }
    }
    crate::native_host::chime();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_and_json_work() {
        let mut c = NotifyConfig::default();
        c.wav_path = "C:\\sounds\\ping.wav".into();
        c.routes.insert("still".into(), NotifyRoute { sound: true, toast: true, webhook: true, night_webhook_only: true });
        assert_eq!(eval_route(&c, "still", false, false), (true, true, true));
        assert_eq!(eval_route(&c, "still", true, false), (false, false, true));
        assert_eq!(eval_route(&c, "timer", false, true), (false, false, true));
        let back = NotifyConfig::from_json(&c.to_value());
        assert_eq!(back, c);
        assert!(!is_valid_wav(""));
        assert!(!is_valid_wav("not_exist.mp3"));
    }
}
