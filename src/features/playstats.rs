//! v1.5.0（C-04）プレイ時間とメモリの統計：日別・ゲーム別のプレイ時間（直近 60 日）、時間帯（0〜23 時）の合計、
//! ゲーム別のメモリ（平均・最大）。playstats.json に保存する（書き込みは bg_worker）

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Value};

#[derive(Default)]
pub struct PlayStats {
    /// 日付 → ゲームキー → 秒
    days: BTreeMap<String, BTreeMap<String, u64>>,
    hours: [u64; 24],
    names: BTreeMap<String, String>,
    /// ゲームキー → (最大 MB, 合計 MB, 回数)
    mem: BTreeMap<String, (u64, u64, u64)>,
    dirty: bool,
}

const KEEP_DAYS: usize = 60;

impl PlayStats {
    pub fn load(dir: &Path) -> Self {
        let v: Value = std::fs::read_to_string(dir.join("playstats.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        let mut s = PlayStats::default();
        if let Some(o) = v["days"].as_object() {
            for (d, per) in o {
                let m: BTreeMap<String, u64> = per.as_object().map(|p| p.iter().filter_map(|(k, x)| Some((k.clone(), x.as_u64()?))).collect()).unwrap_or_default();
                s.days.insert(d.clone(), m);
            }
        }
        if let Some(a) = v["hours"].as_array() {
            for (i, x) in a.iter().take(24).enumerate() {
                s.hours[i] = x.as_u64().unwrap_or(0);
            }
        }
        if let Some(o) = v["names"].as_object() {
            s.names = o.iter().filter_map(|(k, x)| Some((k.clone(), x.as_str()?.to_string()))).collect();
        }
        if let Some(o) = v["mem"].as_object() {
            for (k, x) in o {
                s.mem.insert(k.clone(), (x["peak"].as_u64().unwrap_or(0), x["sum"].as_u64().unwrap_or(0), x["n"].as_u64().unwrap_or(0)));
            }
        }
        s
    }

    pub fn save_if_dirty(&mut self, dir: &Path) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let v = json!({
            "days": self.days,
            "hours": self.hours.to_vec(),
            "names": self.names,
            "mem": self.mem.iter().map(|(k, (p, s, n))| (k.clone(), json!({ "peak": p, "sum": s, "n": n }))).collect::<serde_json::Map<String, Value>>(),
        });
        if let Ok(t) = serde_json::to_string(&v) {
            crate::bg_worker::write(dir.join("playstats.json"), t.into_bytes());
        }
    }

    pub fn add_secs(&mut self, key: &str, name: &str, date: &str, hour: u8, secs: u64) {
        *self.days.entry(date.to_string()).or_default().entry(key.to_string()).or_default() += secs;
        self.hours[(hour as usize).min(23)] += secs;
        if self.names.get(key).map(|n| n != name).unwrap_or(true) {
            self.names.insert(key.to_string(), name.to_string());
        }
        while self.days.len() > KEEP_DAYS {
            let first = self.days.keys().next().cloned();
            if let Some(f) = first {
                self.days.remove(&f);
            }
        }
        self.dirty = true;
    }

    pub fn add_mem(&mut self, key: &str, mb: u64) {
        if mb == 0 {
            return;
        }
        let e = self.mem.entry(key.to_string()).or_default();
        e.0 = e.0.max(mb);
        // 平均が古い値に引きずられすぎないよう、回数は 10 万回で頭打ちにする
        if e.2 >= 100_000 {
            e.1 = e.1 / e.2 * 99_999;
            e.2 = 99_999;
        }
        e.1 += mb;
        e.2 += 1;
        self.dirty = true;
    }

    fn name(&self, k: &str) -> String {
        self.names.get(k).cloned().unwrap_or_else(|| k.to_string())
    }

    /// 統計タブに出す中身：直近 7 日のゲーム別、直近 14 日の日別、時間帯、メモリ
    pub fn view(&self) -> Value {
        let mut week: BTreeMap<String, u64> = BTreeMap::new();
        for per in self.days.values().rev().take(7) {
            for (k, s) in per {
                *week.entry(k.clone()).or_default() += s;
            }
        }
        let mut week_v: Vec<(String, u64)> = week.into_iter().collect();
        week_v.sort_by_key(|x| std::cmp::Reverse(x.1));
        let days: Vec<Value> = self
            .days
            .iter()
            .rev()
            .take(14)
            .rev()
            .map(|(d, per)| json!({ "date": d, "secs": per.values().sum::<u64>() }))
            .collect();
        let mut mem: Vec<(String, u64, u64)> = self.mem.iter().filter(|(_, v)| v.2 > 0).map(|(k, (p, s, n))| (k.clone(), *p, s / n)).collect();
        mem.sort_by_key(|x| std::cmp::Reverse(x.2));
        json!({
            "week": week_v.iter().take(10).map(|(k, s)| json!({ "name": self.name(k), "secs": s })).collect::<Vec<_>>(),
            "days": days,
            "hours": self.hours.to_vec(),
            "mem": mem.iter().take(10).map(|(k, p, a)| json!({ "name": self.name(k), "peak": p, "avg": a })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_week_days_hours_and_memory() {
        let mut s = PlayStats::default();
        for d in 1..=10 {
            s.add_secs("a", "ゲームA", &format!("2026-12-{d:02}"), 21, 60);
        }
        s.add_secs("b", "ゲームB", "2026-12-10", 8, 600);
        s.add_mem("a", 800);
        s.add_mem("a", 1200);
        let v = s.view();
        // 直近 7 日：A は 7 日 × 60 秒、B は 600 秒 → B が先
        assert_eq!(v["week"][0]["name"], "ゲームB");
        assert_eq!(v["week"][1]["secs"], 420);
        assert_eq!(v["days"].as_array().unwrap().len(), 10);
        assert_eq!(v["hours"][21], 600);
        assert_eq!(v["mem"][0]["peak"], 1200);
        assert_eq!(v["mem"][0]["avg"], 1000);
        for d in 1..=70 {
            s.add_secs("a", "ゲームA", &format!("2027-{:02}-{:02}", 1 + d / 28, 1 + d % 28), 0, 1);
        }
        assert!(s.days.len() <= KEEP_DAYS);
    }
}
