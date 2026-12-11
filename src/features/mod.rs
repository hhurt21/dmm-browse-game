//! v0.8.0〜v0.9.0 の追加機能（設計書 2 章の 10 選）。
//!
//! どの機能もゲームの JavaScript・DOM・通信には触らず、画面の撮影結果・WebView2/Win32 の公式 API・
//! WASAPI の音量だけを使う。重い処理は専用スレッドで行い、結果は `UserEvent::Feature` で UI スレッドへ返す。

pub mod adaptive;
pub mod alerts;
pub mod arg_presets;
pub mod bench;
pub mod cold_reload;
pub mod diag;
pub mod fs_yield;
pub mod game_pack;
pub mod hotkeys;
pub mod notify_cfg;
pub mod perf_diag;
pub mod playstats;
pub mod qpreset;
pub mod shader_dl;
pub mod still;
pub mod storage_rot;
pub mod updater;
pub mod gallery;
pub mod hud;
pub mod idle;
pub mod padmap;
pub mod marks;
pub mod night;
pub mod normalizer;
pub mod ocr;
pub mod pc_games;
pub mod privacy;
pub mod workspace;

use serde_json::{json, Value};

/// 非同期処理の結果
#[derive(Debug, Clone)]
pub enum FeatureEvent {
    /// #1 HUD：セッションごとの専用プロセスの RAM（MB）と状態
    HudStats(Vec<hud::TileStat>),
    /// #6 画面アラート：指定領域の平均色（sid, ルール番号, RGB）
    AlertColor { sid: usize, rule: usize, rgb: [f32; 3] },
    /// #4・#5 の重い処理（切り出し・圧縮・結合・OCR）の結果
    JobDone { kind: String, ok: bool, message: String, path: Option<std::path::PathBuf> },
    /// #5 OCR の結果テキスト
    OcrText(Result<String, String>),
    /// #10 ベンチマークの 1 秒ごとの記録の合図
    BenchTick,
    /// v1.0 7章 3 層目：モニタ点灯・ロック解除からの復帰
    DisplayWake,
}

/// settings.json の `v08_features`
#[derive(Clone, Debug, PartialEq)]
pub struct V08Config {
    pub perf_hud_enabled: bool,
    pub idle: idle::IdleConfig,
    pub privacy_masks: Vec<privacy::PrivacyMask>,
    pub audio_normalizer_enabled: bool,
    pub cold_reload: cold_reload::ColdReloadConfig,
    pub alerts: Vec<alerts::AlertRule>,
    /// 通知先の Discord Webhook（空なら Windows の通知だけ）
    pub alert_webhook_url: String,
}

impl Default for V08Config {
    fn default() -> Self {
        V08Config {
            perf_hud_enabled: true,
            idle: idle::IdleConfig::default(),
            privacy_masks: Vec::new(),
            audio_normalizer_enabled: false,
            cold_reload: cold_reload::ColdReloadConfig::default(),
            alerts: Vec::new(),
            alert_webhook_url: String::new(),
        }
    }
}

impl V08Config {
    pub fn from_json(v: &Value) -> Self {
        let mut c = V08Config::default();
        if !v.is_object() {
            return c;
        }
        if let Some(b) = v["perf_hud_enabled"].as_bool() { c.perf_hud_enabled = b; }
        c.idle = idle::IdleConfig::from_json(&v["idle_power_save"]);
        if let Some(arr) = v["privacy_masks"].as_array() {
            c.privacy_masks = arr.iter().filter_map(privacy::PrivacyMask::from_json).take(64).collect();
        }
        if let Some(b) = v["audio_normalizer_enabled"].as_bool() { c.audio_normalizer_enabled = b; }
        c.cold_reload = cold_reload::ColdReloadConfig::from_json(&v["cold_reload_schedule"]);
        if let Some(arr) = v["alerts"].as_array() {
            c.alerts = arr.iter().filter_map(alerts::AlertRule::from_json).take(32).collect();
        }
        if let Some(s) = v["alert_webhook_url"].as_str() {
            c.alert_webhook_url = alerts::sanitize_webhook(s);
        }
        c
    }

    pub fn to_value(&self) -> Value {
        json!({
            "perf_hud_enabled": self.perf_hud_enabled,
            "idle_power_save": self.idle.to_value(),
            "privacy_masks": self.privacy_masks.iter().map(|m| m.to_value()).collect::<Vec<_>>(),
            "audio_normalizer_enabled": self.audio_normalizer_enabled,
            "cold_reload_schedule": self.cold_reload.to_value(),
            "alerts": self.alerts.iter().map(|a| a.to_value()).collect::<Vec<_>>(),
            "alert_webhook_url": self.alert_webhook_url,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v08_defaults_match_design_and_roundtrip() {
        let c = V08Config::default();
        assert!(c.perf_hud_enabled);
        assert!(!c.idle.enabled);
        assert_eq!(c.idle.idle_timeout_sec, 300);
        assert_eq!(c.idle.idle_fps_limit, 15);
        assert!(c.idle.apply_soft_eco_qos);
        assert!(!c.audio_normalizer_enabled);
        assert!(!c.cold_reload.enabled);
        assert_eq!(c.cold_reload.time_hhmm, "04:00");
        assert_eq!(c.cold_reload.require_idle_sec, 600);
        assert_eq!(V08Config::from_json(&c.to_value()), c);
        assert_eq!(V08Config::from_json(&Value::Null), c);
    }
}
