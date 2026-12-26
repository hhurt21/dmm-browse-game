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
pub mod fast_cors;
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
pub mod near_dns;
pub mod night;
pub mod normalizer;
pub mod ocr;
pub mod pc_games;
pub mod stores;
pub mod privacy;
pub mod workspace;

use serde_json::Value;

/// 非同期処理の結果
#[derive(Debug, Clone)]
pub enum FeatureEvent {
    /// #1 HUD：セッションごとの専用プロセスの RAM（MB）と状態
    HudStats(Vec<hud::TileStat>),
    /// #6 画面アラート：指定領域の平均色（sid, ルール番号, RGB）
    AlertColor { sid: usize, rule: usize, rgb: [f32; 3] },
    /// 改善案：見た目の見張り（GRID×GRID の平均色）
    AlertImage { sid: usize, rule: usize, grid: Vec<u8> },
    /// 改善案：色・見た目のアラートが鳴った（知らせ方はここに 1 つ）
    AlertFire { sid: usize, rule: usize, kind: &'static str },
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
    /// リプレイ待機中にアラートが出たら、その瞬間の直前を自動で保存する（既定 ON）
    pub alert_save_replay: bool,
    /// 改善案：月曜に先週のプレイ時間のまとめを通知する（既定 ON）
    pub weekly_summary: bool,
    /// 改善案：タグ「毎日」「日課」のゲームを、決めた時刻までに開いていなければ知らせる（既定 OFF）
    pub daily_check: bool,
    pub daily_check_time: String,
    /// 最後に知らせた日（同じ日に 2 回出さない）
    pub daily_check_last: String,
    /// 改善案：続けて遊んだら休憩を知らせる（分。0 = しない・既定）
    pub break_remind_min: u32,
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
            alert_save_replay: true,
            weekly_summary: true,
            daily_check: false,
            daily_check_time: "21:00".to_string(),
            daily_check_last: String::new(),
            break_remind_min: 0,
        }
    }
}

/// "21:00" → (21, 0)
pub fn parse_hhmm(s: &str) -> Option<(u8, u8)> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m) = (h.trim().parse::<u8>().ok()?, m.trim().parse::<u8>().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

/// 改善案：タグに「毎日」か「日課」がある
pub fn is_daily_tag(tags: &str) -> bool {
    tags.split([',', '、', ' ', '　', '/']).any(|t| matches!(t.trim(), "毎日" | "日課" | "毎日開く"))
}

/// 改善案：開き忘れの知らせを出すか。出すなら対象の名前を返す（出したら daily_check_last を今日にする）
pub fn daily_check_due(cfg: &mut V08Config, today: &str, h: u8, m: u8, games: &[(String, bool)]) -> Option<Vec<String>> {
    if !cfg.daily_check || cfg.daily_check_last == today {
        return None;
    }
    let (th, tm) = parse_hhmm(&cfg.daily_check_time)?;
    if (h, m) < (th, tm) {
        return None;
    }
    let names: Vec<String> = games.iter().filter(|(_, opened)| !opened).map(|(n, _)| n.clone()).collect();
    if games.is_empty() {
        return None;
    }
    cfg.daily_check_last = today.to_string();
    (!names.is_empty()).then_some(names)
}

/// 改善案：休憩の知らせの数え方。遊んでいる 2 秒ごとに `playing = true` で呼ぶ。
/// 5 分以上ゲームを開いていなければ数え直す。知らせる時に true（そこから数え直す）
#[derive(Default)]
pub struct BreakTimer {
    play: u64,
    gap: u64,
}

impl BreakTimer {
    pub fn tick(&mut self, playing: bool, secs: u64, limit_min: u32) -> bool {
        if limit_min == 0 {
            self.play = 0;
            return false;
        }
        if !playing {
            self.gap += secs;
            if self.gap >= 300 {
                self.play = 0;
            }
            return false;
        }
        self.gap = 0;
        self.play += secs;
        if self.play >= limit_min as u64 * 60 {
            self.play = 0;
            return true;
        }
        false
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
        if let Some(b) = v["alert_save_replay"].as_bool() { c.alert_save_replay = b; }
        if let Some(b) = v["weekly_summary"].as_bool() { c.weekly_summary = b; }
        if let Some(b) = v["daily_check"].as_bool() { c.daily_check = b; }
        if let Some(s) = v["daily_check_time"].as_str().filter(|s| parse_hhmm(s).is_some()) {
            c.daily_check_time = s.trim().to_string();
        }
        if let Some(n) = v["break_remind_min"].as_u64() {
            c.break_remind_min = if n == 0 { 0 } else { n.clamp(15, 600) as u32 };
        }
        if let Some(s) = v["daily_check_last"].as_str() {
            c.daily_check_last = s.chars().take(10).collect();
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
            "alert_save_replay": self.alert_save_replay,
            "weekly_summary": self.weekly_summary,
            "daily_check": self.daily_check,
            "daily_check_time": self.daily_check_time,
            "daily_check_last": self.daily_check_last,
            "break_remind_min": self.break_remind_min,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn break_timer_counts_play_and_resets_after_gap() {
        let mut b = BreakTimer::default();
        assert!(!b.tick(true, 3600, 0), "0 分はしない");
        for _ in 0..29 {
            assert!(!b.tick(true, 60, 30));
        }
        assert!(!b.tick(false, 120, 30), "短い休みは数え直さない");
        assert!(b.tick(true, 60, 30));
        for _ in 0..10 {
            b.tick(true, 60, 30);
        }
        b.tick(false, 300, 30);
        for _ in 0..29 {
            assert!(!b.tick(true, 60, 30), "5 分休んだら数え直す");
        }
        assert_eq!(V08Config::from_json(&json!({ "break_remind_min": 5 })).break_remind_min, 15);
    }

    #[test]
    fn daily_check_once_after_time() {
        assert!(is_daily_tag("育成, 毎日"));
        assert!(is_daily_tag("日課"));
        assert!(!is_daily_tag("毎日ログボ"));
        let mut c = V08Config { daily_check: true, ..V08Config::default() };
        let g = vec![("A".to_string(), false), ("B".to_string(), true)];
        assert_eq!(daily_check_due(&mut c, "2026-12-12", 20, 59, &g), None, "時刻の前は出さない");
        assert_eq!(daily_check_due(&mut c, "2026-12-12", 21, 0, &g), Some(vec!["A".to_string()]));
        assert_eq!(daily_check_due(&mut c, "2026-12-12", 22, 0, &g), None, "同じ日に 2 回出さない");
        assert_eq!(daily_check_due(&mut c, "2026-12-13", 22, 0, &[("A".to_string(), true)]), None);
        assert_eq!(c.daily_check_last, "2026-12-13", "全部開いた日も覚える");
        let back = V08Config::from_json(&c.to_value());
        assert_eq!(back, c);
        c.daily_check = false;
        assert_eq!(daily_check_due(&mut c, "2026-12-14", 22, 0, &g), None);
    }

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
