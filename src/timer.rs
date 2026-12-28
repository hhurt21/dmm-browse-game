//! 内蔵タイマー＆リマインダー管理（timers.json）。
//! 遠征・スタミナ回復などのカウントダウン通知や、デイリー更新時刻の毎日通知を提供する。

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimerItem {
    pub id: u64,
    pub label: String,
    /// `"countdown"` または `"daily"`
    pub kind: String,
    pub fire_at_unix: i64,
    pub hour: u8,
    pub minute: u8,
    pub enabled: bool,
    pub fired_date: String,
    /// 紐づくゲームキー（`"host:id"`・空文字は汎用タイマー）
    pub game_key: String,
    /// 発火時にウィンドウと対象ゲームを自動で前面表示するか
    pub auto_focus: bool,
    /// `"notify"` | `"reload_game"` | `"reload_all"`
    pub action: String,
}

pub fn norm_timer_action(raw: &str) -> String {
    match raw {
        "reload_game" => "reload_game".to_string(),
        "reload_all" => "reload_all".to_string(),
        _ => "notify".to_string(),
    }
}

impl TimerItem {
    pub fn to_json(&self, now_unix: i64) -> Value {
        let remaining_secs = if self.kind == "countdown" && self.enabled {
            self.fire_at_unix.saturating_sub(now_unix).max(0)
        } else {
            0
        };
        json!({
            "id": self.id,
            "label": self.label,
            "kind": self.kind,
            "fire_at_unix": self.fire_at_unix,
            "hour": self.hour,
            "minute": self.minute,
            "enabled": self.enabled,
            "fired_date": self.fired_date,
            "remaining_secs": remaining_secs,
            "game_key": self.game_key,
            "auto_focus": self.auto_focus,
            "action": self.action,
        })
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let id = v["id"].as_u64()?;
        let label = v["label"].as_str().unwrap_or("タイマー").trim().to_string();
        let kind = match v["kind"].as_str().unwrap_or("countdown") {
            "daily" => "daily".to_string(),
            _ => "countdown".to_string(),
        };
        let fire_at_unix = v["fire_at_unix"].as_i64().unwrap_or(0);
        let hour = v["hour"].as_u64().unwrap_or(0).min(23) as u8;
        let minute = v["minute"].as_u64().unwrap_or(0).min(59) as u8;
        let enabled = v["enabled"].as_bool().unwrap_or(true);
        let fired_date = v["fired_date"].as_str().unwrap_or("").to_string();
        let game_key = v["game_key"].as_str().unwrap_or("").trim().to_string();
        let auto_focus = v["auto_focus"].as_bool().unwrap_or(false);
        let action = norm_timer_action(v["action"].as_str().unwrap_or("notify"));
        Some(TimerItem {
            id,
            label: if label.is_empty() { "タイマー".into() } else { label },
            kind,
            fire_at_unix,
            hour,
            minute,
            enabled,
            fired_date,
            game_key,
            auto_focus,
            action,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct TimerStore {
    pub items: Vec<TimerItem>,
    pub next_id: u64,
    watch: crate::shared_save::Watch,
}

pub fn now_unix_i64() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl TimerStore {
    pub fn load(dir: &Path) -> Self {
        let p = dir.join("timers.json");
        let mut store = TimerStore { next_id: 1, ..Default::default() };
        store.watch.seen(&p);
        if let Some(Value::Array(arr)) = crate::config::read_json(&p) {
            for v in arr {
                if let Some(item) = TimerItem::from_json(&v) {
                    store.next_id = store.next_id.max(item.id.saturating_add(1));
                    store.items.push(item);
                }
            }
        }
        store
    }

    pub fn save(&self, dir: &Path) {
        let arr: Vec<Value> = self
            .items
            .iter()
            .map(|t| {
                json!({
                    "id": t.id,
                    "label": t.label,
                    "kind": t.kind,
                    "fire_at_unix": t.fire_at_unix,
                    "hour": t.hour,
                    "minute": t.minute,
                    "enabled": t.enabled,
                    "fired_date": t.fired_date,
                    "game_key": t.game_key,
                    "auto_focus": t.auto_focus,
                    "action": t.action,
                })
            })
            .collect();
        if let Ok(text) = serde_json::to_string_pretty(&Value::Array(arr)) {
            self.watch.write(dir.join("timers.json"), text.into_bytes());
        }
    }

    /// 2 秒ごとの見回り：期限が来たタイマーを返す。別ウィンドウ（別プロセス）も同じファイルを使うので、
    /// 書き換えられていたら読み直す。保存は通知の係の窓だけがする
    pub fn tick(&mut self, dir: &Path, on_duty: bool, now_unix: i64, date: &str, hour: u8, min: u8) -> Vec<TimerItem> {
        // 先に手元で見る：係の窓が「鳴らした」と書いた後に読むと、この窓のゲームへの操作を逃す
        let mut fired = self.poll_due(now_unix, date, hour, min);
        if self.watch.changed(&dir.join("timers.json")) {
            let next_id = self.next_id;
            *self = Self::load(dir);
            self.next_id = self.next_id.max(next_id);
            for t in self.poll_due(now_unix, date, hour, min) {
                if !fired.iter().any(|f| f.id == t.id) {
                    fired.push(t);
                }
            }
        }
        if on_duty && !fired.is_empty() {
            self.save(dir);
        }
        fired
    }

    pub fn add_countdown_ext(
        &mut self,
        label: &str,
        mins: u64,
        now_unix: i64,
        game_key: &str,
        auto_focus: bool,
        action: &str,
    ) -> TimerItem {
        let mins = mins.clamp(1, 24 * 60);
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        let clean = label.trim();
        let item = TimerItem {
            id,
            label: if clean.is_empty() {
                format!("{mins} 分タイマー")
            } else {
                clean.to_string()
            },
            kind: "countdown".to_string(),
            fire_at_unix: now_unix + (mins as i64) * 60,
            hour: 0,
            minute: 0,
            enabled: true,
            fired_date: String::new(),
            game_key: game_key.trim().to_string(),
            auto_focus,
            action: norm_timer_action(action),
        };
        self.items.push(item.clone());
        item
    }

    #[allow(dead_code)]
    pub fn add_countdown(&mut self, label: &str, mins: u64, now_unix: i64) -> TimerItem {
        self.add_countdown_ext(label, mins, now_unix, "", false, "notify")
    }

    pub fn add_daily_ext(
        &mut self,
        label: &str,
        hour: u8,
        minute: u8,
        game_key: &str,
        auto_focus: bool,
        action: &str,
    ) -> TimerItem {
        let hour = hour.min(23);
        let minute = minute.min(59);
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        let clean = label.trim();
        let item = TimerItem {
            id,
            label: if clean.is_empty() {
                format!("毎日 {hour:02}:{minute:02} 通知")
            } else {
                clean.to_string()
            },
            kind: "daily".to_string(),
            fire_at_unix: 0,
            hour,
            minute,
            enabled: true,
            fired_date: String::new(),
            game_key: game_key.trim().to_string(),
            auto_focus,
            action: norm_timer_action(action),
        };
        self.items.push(item.clone());
        item
    }

    #[allow(dead_code)]
    pub fn add_daily(&mut self, label: &str, hour: u8, minute: u8) -> TimerItem {
        self.add_daily_ext(label, hour, minute, "", false, "notify")
    }

    pub fn toggle(&mut self, id: u64, now_unix: i64) -> bool {
        if let Some(t) = self.items.iter_mut().find(|x| x.id == id) {
            t.enabled = !t.enabled;
            if t.enabled && t.kind == "countdown" && t.fire_at_unix <= now_unix {
                // 期限切れのカウントダウンを再有効化した場合は 5 分で再セット
                t.fire_at_unix = now_unix + 300;
            }
            return true;
        }
        false
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|x| x.id != id);
        self.items.len() != before
    }

    pub fn to_json(&self, now_unix: i64) -> Value {
        Value::Array(self.items.iter().map(|t| t.to_json(now_unix)).collect())
    }

    /// 期限に達したタイマーを抽出し、状態（カウントダウン無効化・デイリー発火日記録）を更新する
    pub fn poll_due(
        &mut self,
        now_unix: i64,
        local_date: &str,
        local_hour: u8,
        local_min: u8,
    ) -> Vec<TimerItem> {
        let mut fired = Vec::new();
        for t in &mut self.items {
            if !t.enabled {
                continue;
            }
            if t.kind == "countdown" {
                if t.fire_at_unix > 0 && now_unix >= t.fire_at_unix {
                    t.enabled = false;
                    fired.push(t.clone());
                }
            } else if t.kind == "daily"
                && t.hour == local_hour
                && t.minute == local_min
                && t.fired_date != local_date
            {
                t.fired_date = local_date.to_string();
                fired.push(t.clone());
            }
        }
        fired
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_fires_once_and_disables() {
        let mut st = TimerStore::default();
        let item = st.add_countdown("遠征帰還", 10, 1000);
        assert!(item.enabled);
        assert!(st.poll_due(1599, "2026-11-27", 12, 0).is_empty());
        let fired = st.poll_due(1600, "2026-11-27", 12, 10);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].label, "遠征帰還");
        assert!(st.poll_due(1605, "2026-11-27", 12, 10).is_empty());
    }

    #[test]
    fn two_windows_share_timers() {
        let d = crate::test_util::TestTempDir::new("timers_shared");
        let gap = || std::thread::sleep(std::time::Duration::from_millis(20));
        let mut a = TimerStore::load(&d);
        a.add_countdown("A", 10, 1000);
        a.save(&d);
        let mut b = TimerStore::load(&d);
        gap();
        // b が足した分は a に届き、a が鳴らした後も消えない
        b.add_countdown("B", 60, 1000);
        b.save(&d);
        assert!(a.tick(&d, true, 1100, "2026-12-23", 1, 0).is_empty());
        assert_eq!(a.items.len(), 2);
        gap();
        assert_eq!(a.tick(&d, true, 1600, "2026-12-23", 1, 0).len(), 1);
        // 係でない b も 1 回だけ受け取る（自分のゲームへの操作のため）
        assert_eq!(b.tick(&d, false, 1600, "2026-12-23", 1, 0).len(), 1);
        assert!(b.tick(&d, false, 1602, "2026-12-23", 1, 0).is_empty());
        let end = TimerStore::load(&d);
        assert_eq!(end.items.iter().map(|t| t.enabled).collect::<Vec<_>>(), [false, true]);
    }

    #[test]
    fn daily_timer_fires_once_per_day() {
        let mut st = TimerStore::default();
        st.add_daily("デイリー更新", 5, 0);
        assert!(st.poll_due(2000, "2026-11-27", 4, 59).is_empty());
        let f1 = st.poll_due(2001, "2026-11-27", 5, 0);
        assert_eq!(f1.len(), 1);
        // 同じ日の同じ分には2回鳴らない
        assert!(st.poll_due(2020, "2026-11-27", 5, 0).is_empty());
        // 翌日になればまた鳴る
        let f2 = st.poll_due(90000, "2026-11-28", 5, 0);
        assert_eq!(f2.len(), 1);
    }

    #[test]
    fn timer_store_persists_roundtrip() {
        let tmp = crate::test_util::TestTempDir::new("dmm_fast_timer_test");
        let mut st = TimerStore::default();
        st.add_countdown_ext("テスト", 15, 1000, "play.games.dmm.co.jp:aigis", true, "reload_game");
        st.add_daily_ext("日課", 4, 0, "", false, "reload_all");
        st.save(&tmp);

        let loaded = TimerStore::load(&tmp);
        assert_eq!(loaded.items.len(), 2);
        assert_eq!(loaded.items[0].label, "テスト");
        assert_eq!(loaded.items[0].game_key, "play.games.dmm.co.jp:aigis");
        assert!(loaded.items[0].auto_focus);
        assert_eq!(loaded.items[0].action, "reload_game");
        assert_eq!(loaded.items[1].hour, 4);
        assert_eq!(loaded.items[1].action, "reload_all");
    }
}
