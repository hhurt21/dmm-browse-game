//! #9 深夜・アイドル時限定の安全コールドリロード予約。
//!
//! 縮まない Wasm メモリの肥大化に対して、指定時刻（既定 4:00）か「RAM 上限超え」のときに、
//! 無操作が `require_idle_sec`（既定 600 秒）以上続いている場合だけゲームを読み直す。
//! 操作中・録画中・リプレイ待機中のゲームは絶対に読み直さない。

use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColdReloadConfig {
    pub enabled: bool,
    pub time_hhmm: String,
    pub require_idle_sec: u64,
}

impl Default for ColdReloadConfig {
    fn default() -> Self {
        ColdReloadConfig { enabled: false, time_hhmm: "04:00".to_string(), require_idle_sec: 600 }
    }
}

pub fn parse_hhmm(s: &str) -> Option<(u32, u32)> {
    let (h, m) = s.trim().split_once(':')?;
    let h: u32 = h.trim().parse().ok()?;
    let m: u32 = m.trim().parse().ok()?;
    (h < 24 && m < 60).then_some((h, m))
}

impl ColdReloadConfig {
    pub fn from_json(v: &Value) -> Self {
        let mut c = ColdReloadConfig::default();
        if !v.is_object() {
            return c;
        }
        if let Some(b) = v["enabled"].as_bool() { c.enabled = b; }
        if let Some(t) = v["time_hhmm"].as_str() {
            if let Some((h, m)) = parse_hhmm(t) {
                c.time_hhmm = format!("{h:02}:{m:02}");
            }
        }
        if let Some(n) = v["require_idle_sec"].as_u64() { c.require_idle_sec = n.clamp(120, 7200); }
        c
    }

    pub fn to_value(&self) -> Value {
        json!({ "enabled": self.enabled, "time_hhmm": self.time_hhmm, "require_idle_sec": self.require_idle_sec })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Scheduled,
    MemoryLimit,
}

#[derive(Debug, Default)]
pub struct ColdReloadState {
    /// 予約時刻で読み直した日（"YYYY-MM-DD"）
    pub last_scheduled_date: String,
    /// RAM 上限で読み直したときの経過秒（見回り時刻の基準）
    pub last_mem_reload_at: Option<u64>,
}

/// 見回りごとの判定。`now_secs` は起動からの秒、`hm` は今の時刻（時, 分）。
/// 予約時刻から 2 時間以内に、無操作が続いたときだけ 1 日 1 回だけ実行する
pub fn decide(
    cfg: &ColdReloadConfig,
    st: &ColdReloadState,
    date: &str,
    hm: (u32, u32),
    idle_secs: u64,
    ram_over_limit: bool,
    now_secs: u64,
) -> Option<Trigger> {
    if !cfg.enabled || idle_secs < cfg.require_idle_sec {
        return None;
    }
    if let Some((h, m)) = parse_hhmm(&cfg.time_hhmm) {
        let target = h * 60 + m;
        let cur = hm.0 * 60 + hm.1;
        let since = (cur + 24 * 60 - target) % (24 * 60);
        if since < 120 && st.last_scheduled_date != date {
            return Some(Trigger::Scheduled);
        }
    }
    if ram_over_limit && st.last_mem_reload_at.map(|t| now_secs.saturating_sub(t) >= 3600).unwrap_or(true) {
        return Some(Trigger::MemoryLimit);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> ColdReloadConfig {
        ColdReloadConfig { enabled: true, ..Default::default() }
    }

    #[test]
    fn scheduled_once_per_day_only_when_idle() {
        let st = ColdReloadState::default();
        assert_eq!(decide(&on(), &st, "2026-11-29", (4, 0), 600, false, 0), Some(Trigger::Scheduled));
        assert_eq!(decide(&on(), &st, "2026-11-29", (4, 0), 599, false, 0), None, "操作中は読み直さない");
        assert_eq!(decide(&on(), &st, "2026-11-29", (5, 59), 900, false, 0), Some(Trigger::Scheduled));
        assert_eq!(decide(&on(), &st, "2026-11-29", (6, 0), 900, false, 0), None, "2 時間を過ぎたら見送る");
        assert_eq!(decide(&on(), &st, "2026-11-29", (3, 59), 900, false, 0), None);
        let done = ColdReloadState { last_scheduled_date: "2026-11-29".into(), ..Default::default() };
        assert_eq!(decide(&on(), &done, "2026-11-29", (4, 30), 900, false, 0), None);
        assert_eq!(decide(&ColdReloadConfig::default(), &st, "d", (4, 0), 9999, true, 0), None, "既定 OFF");
    }

    #[test]
    fn crossing_midnight_schedule() {
        let mut c = on();
        c.time_hhmm = "23:30".into();
        let st = ColdReloadState::default();
        assert_eq!(decide(&c, &st, "d", (0, 15), 900, false, 0), Some(Trigger::Scheduled));
    }

    #[test]
    fn memory_trigger_has_one_hour_cooldown() {
        let st = ColdReloadState { last_scheduled_date: "d".into(), last_mem_reload_at: Some(1000) };
        assert_eq!(decide(&on(), &st, "d", (12, 0), 900, true, 2000), None);
        assert_eq!(decide(&on(), &st, "d", (12, 0), 900, true, 4600), Some(Trigger::MemoryLimit));
    }

    #[test]
    fn hhmm_parsing() {
        assert_eq!(parse_hhmm("04:00"), Some((4, 0)));
        assert_eq!(parse_hhmm("4:5"), Some((4, 5)));
        assert_eq!(parse_hhmm("24:00"), None);
        assert_eq!(ColdReloadConfig::from_json(&json!({"time_hhmm":"7:5"})).time_hhmm, "07:05");
    }
}
