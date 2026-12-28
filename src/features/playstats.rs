//! v1.5.0（C-04）プレイ時間とメモリの統計：日別・ゲーム別のプレイ時間（直近 60 日）、時間帯（0〜23 時）の合計、
//! ゲーム別のメモリ（平均・最大）。playstats.json に保存する（書き込みは bg_worker）

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

#[derive(Clone, Default)]
pub struct PlayStats {
    /// 日付 → ゲームキー → 秒
    days: BTreeMap<String, BTreeMap<String, u64>>,
    hours: [u64; 24],
    names: BTreeMap<String, String>,
    /// ゲームキー → (最大 MB, 合計 MB, 回数)
    mem: BTreeMap<String, (u64, u64, u64)>,
    /// 改善案：週のまとめを出した月曜の日付（同じ週に 2 回出さない）
    weekly_last: String,
    /// まだ保存していない分。別ウィンドウ（別プロセス）も同じファイルに足すので、増えた分だけを足して書く
    fresh: Option<Box<PlayStats>>,
}

const KEEP_DAYS: usize = 60;

impl PlayStats {
    pub fn load(dir: &Path) -> Self {
        Self::read(dir).unwrap_or_default()
    }

    fn read(dir: &Path) -> Option<Self> {
        let v: Value = crate::config::read_json(&dir.join("playstats.json"))?;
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
        s.weekly_last = v["weekly_last"].as_str().unwrap_or("").to_string();
        if let Some(o) = v["mem"].as_object() {
            for (k, x) in o {
                s.mem.insert(k.clone(), (x["peak"].as_u64().unwrap_or(0), x["sum"].as_u64().unwrap_or(0), x["n"].as_u64().unwrap_or(0)));
            }
        }
        Some(s)
    }

    /// `add` の分を足す
    fn absorb(&mut self, add: &PlayStats) {
        for (d, per) in &add.days {
            let m = self.days.entry(d.clone()).or_default();
            for (k, s) in per {
                *m.entry(k.clone()).or_default() += s;
            }
        }
        for (h, s) in self.hours.iter_mut().zip(add.hours) {
            *h += s;
        }
        for (k, n) in &add.names {
            if self.names.get(k) != Some(n) {
                self.names.insert(k.clone(), n.clone());
            }
        }
        for (k, (p, s, n)) in &add.mem {
            let e = self.mem.entry(k.clone()).or_default();
            *e = (e.0.max(*p), e.1 + s, e.2 + n);
            // 平均が古い値に引きずられすぎないよう、回数は 10 万回で頭打ちにする
            if e.2 > 100_000 {
                e.1 = e.1 / e.2 * 100_000;
                e.2 = 100_000;
            }
        }
        if add.weekly_last > self.weekly_last {
            self.weekly_last = add.weekly_last.clone();
        }
        while self.days.len() > KEEP_DAYS {
            self.days.pop_first();
        }
    }

    fn add(&mut self, one: PlayStats) {
        self.absorb(&one);
        self.fresh.get_or_insert_default().absorb(&one);
    }

    /// 別ウィンドウが足した分も入れて読み直す（統計を見せる・週のまとめを出す前）
    pub fn refresh(&mut self, dir: &Path) {
        crate::bg_worker::flush(std::time::Duration::from_millis(300));
        if let Some(mut s) = Self::read(dir) {
            if let Some(f) = self.fresh.take() {
                s.absorb(&f);
                s.fresh = Some(f);
            }
            *self = s;
        }
    }

    pub fn save_if_dirty(&mut self, dir: &Path) {
        let Some(fresh) = self.fresh.take() else { return };
        let (mine, dir) = (self.clone(), dir.to_path_buf());
        crate::bg_worker::run(move || {
            // 読めないときは、この窓が持っている全部を書く
            let all = match Self::read(&dir) {
                Some(mut s) => {
                    s.absorb(&fresh);
                    s
                }
                None => mine,
            };
            all.write(&dir);
        });
    }

    fn write(&self, dir: &Path) {
        let v = json!({
            "days": self.days,
            "hours": self.hours.to_vec(),
            "names": self.names,
            "mem": self.mem.iter().map(|(k, (p, s, n))| (k.clone(), json!({ "peak": p, "sum": s, "n": n }))).collect::<serde_json::Map<String, Value>>(),
            "weekly_last": self.weekly_last,
        });
        if let Ok(t) = serde_json::to_string(&v) {
            crate::config::atomic_write(&dir.join("playstats.json"), t.as_bytes());
        }
    }

    pub fn add_secs(&mut self, key: &str, name: &str, date: &str, hour: u8, secs: u64) {
        let mut one = PlayStats::default();
        one.days.entry(date.to_string()).or_default().insert(key.to_string(), secs);
        one.hours[(hour as usize).min(23)] = secs;
        one.names.insert(key.to_string(), name.to_string());
        self.add(one);
    }

    pub fn add_mem(&mut self, key: &str, mb: u64) {
        if mb == 0 {
            return;
        }
        let mut one = PlayStats::default();
        one.mem.insert(key.to_string(), (mb, mb, 1));
        self.add(one);
    }

    /// 今日、週のまとめを見る必要があるか
    pub fn weekly_pending(&self, today: &str) -> bool {
        weekday(today) == Some(1) && self.weekly_last != today
    }

    /// 改善案：月曜なら先週（7 日前〜昨日）のまとめを返す。1 週に 1 回だけ（出したら覚える）。
    /// 先週ひとつも遊んでいなければ何も出さない
    pub fn weekly_due(&mut self, today: &str, now_names: &BTreeMap<String, String>) -> Option<String> {
        if !self.weekly_pending(today) {
            return None;
        }
        self.add(PlayStats { weekly_last: today.to_string(), ..Default::default() });
        self.week_text(today, now_names)
    }

    fn week_sum(&self, today: &str, from: i64, to: i64) -> BTreeMap<String, u64> {
        let mut m: BTreeMap<String, u64> = BTreeMap::new();
        for back in from..=to {
            if let Some(d) = shift_date(today, -back) {
                for (k, s) in self.days.get(&d).into_iter().flatten() {
                    *m.entry(k.clone()).or_default() += s;
                }
            }
        }
        m
    }

    fn week_text(&self, today: &str, now_names: &BTreeMap<String, String>) -> Option<String> {
        let last = self.week_sum(today, 1, 7);
        let total: u64 = last.values().sum();
        if total < 60 {
            return None;
        }
        let before: u64 = self.week_sum(today, 8, 14).values().sum();
        let mut list: Vec<(String, u64)> = last.into_iter().filter(|x| x.1 > 0).collect();
        list.ssort_by_key(|x| std::cmp::Reverse(x.1));
        let name = |k: &str| now_names.get(k).filter(|n| !n.trim().is_empty()).cloned().unwrap_or_else(|| self.name(k));
        let mut t = format!("【先週のプレイ時間】合計 {}", hm(total));
        if before > 0 {
            let (sign, d) = if total >= before { ("＋", total - before) } else { ("−", before - total) };
            t.push_str(&format!("（前の週より {sign}{}）", hm(d)));
        }
        for (i, (k, s)) in list.iter().take(3).enumerate() {
            t.push_str(&format!("\n{}. {} {}", i + 1, name(k), hm(*s)));
        }
        if list.len() > 3 {
            t.push_str(&format!("\nほか {} 本", list.len() - 3));
        }
        Some(t)
    }

    fn name(&self, k: &str) -> String {
        self.names.get(k).cloned().unwrap_or_else(|| k.to_string())
    }

    /// 統計タブに出す中身：直近 7 日のゲーム別、直近 14 日の日別、時間帯、メモリ。
    /// 「直近」は今日から数えた暦の日付（記録のある日だけを数えると、しばらく遊ばなかったとき古い日が「直近」に出ていた）。
    /// `now_names` は今の登録名（記録した時の題名が「Now loading...」などのままのことがある）
    pub fn view(&self, today: &str, now_names: &BTreeMap<String, String>) -> Value {
        let recent = |n: i64| -> Vec<String> { (0..n).rev().filter_map(|back| shift_date(today, -back)).collect() };
        let mut week: BTreeMap<String, u64> = BTreeMap::new();
        for d in recent(7) {
            for (k, s) in self.days.get(&d).into_iter().flatten() {
                *week.entry(k.clone()).or_default() += s;
            }
        }
        let mut week_v: Vec<(String, u64)> = week.into_iter().filter(|x| x.1 > 0).collect();
        week_v.ssort_by_key(|x| std::cmp::Reverse(x.1));
        let days: Vec<Value> = recent(14)
            .into_iter()
            .map(|d| {
                let secs: u64 = self.days.get(&d).map(|per| per.values().sum()).unwrap_or(0);
                json!({ "date": d, "secs": secs })
            })
            .collect();
        let name = |k: &str| now_names.get(k).filter(|n| !n.trim().is_empty()).cloned().unwrap_or_else(|| self.name(k));
        let mut mem: Vec<(String, u64, u64)> = self.mem.iter().filter(|(_, v)| v.2 > 0).map(|(k, (p, s, n))| (k.clone(), *p, s / n)).collect();
        mem.ssort_by_key(|x| std::cmp::Reverse(x.2));
        json!({
            "week": week_v.iter().take(10).map(|(k, s)| json!({ "name": name(k), "secs": s })).collect::<Vec<_>>(),
            "days": days,
            "hours": self.hours.to_vec(),
            "mem": mem.iter().take(10).map(|(k, p, a)| json!({ "name": name(k), "peak": p, "avg": a })).collect::<Vec<_>>(),
        })
    }
}

/// 秒 → 「3時間5分」「12分」
pub fn hm(secs: u64) -> String {
    let m = secs / 60;
    if m >= 60 {
        format!("{} 時間 {} 分", m / 60, m % 60)
    } else {
        format!("{m} 分")
    }
}

/// "YYYY-MM-DD" の曜日（0 = 日曜、1 = 月曜 … 6 = 土曜）
pub fn weekday(ymd: &str) -> Option<u32> {
    let mut it = ymd.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, d) = (it.next()??, it.next()??, it.next()??);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    const T: [i64; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if m < 3 { y - 1 } else { y };
    Some((y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + T[(m - 1) as usize] + d).rem_euclid(7) as u32)
}

/// "YYYY-MM-DD" を n 日ずらす（グレゴリオ暦）
fn shift_date(ymd: &str, n: i64) -> Option<String> {
    let mut it = ymd.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, d) = (it.next()??, it.next()??, it.next()??);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // 日付 → 通し日（1970-01-01 = 0）
    let (yy, mm) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let z = era * 146097 + doe - 719468 + n;
    // 通し日 → 日付
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekly_summary_on_monday_once() {
        assert_eq!(weekday("2026-12-14"), Some(1));
        assert_eq!(weekday("2026-12-12"), Some(6));
        assert_eq!(weekday("2024-02-29"), Some(4));
        let mut s = PlayStats::default();
        s.add_secs("a", "ゲームA", "2026-12-08", 21, 3600);
        s.add_secs("b", "ゲームB", "2026-12-13", 21, 600);
        s.add_secs("a", "ゲームA", "2026-12-01", 21, 1200);
        let names = BTreeMap::new();
        assert!(s.weekly_due("2026-12-13", &names).is_none(), "日曜は出さない");
        let t = s.weekly_due("2026-12-14", &names).unwrap();
        assert!(t.contains("合計 1 時間 10 分"), "{t}");
        assert!(t.contains("＋50 分"), "{t}");
        assert!(t.contains("1. ゲームA 1 時間 0 分"), "{t}");
        assert!(s.weekly_due("2026-12-14", &names).is_none(), "同じ日に 2 回出さない");
        let mut e = PlayStats::default();
        assert!(e.weekly_due("2026-12-14", &names).is_none(), "遊んでいなければ出さない");
    }

    #[test]
    fn two_windows_add_up_in_one_file() {
        let d = crate::test_util::TestTempDir::new("playstats_shared");
        let mut a = PlayStats::load(&d);
        a.add_secs("x", "X", "2026-12-23", 9, 100);
        a.save_if_dirty(&d);
        let mut b = PlayStats::load(&d);
        b.add_secs("y", "Y", "2026-12-23", 9, 30);
        b.add_mem("y", 500);
        a.add_secs("x", "X", "2026-12-23", 9, 5);
        b.save_if_dirty(&d);
        a.save_if_dirty(&d);
        a.save_if_dirty(&d); // 変わっていなければ足さない
        a.add_secs("x", "X", "2026-12-23", 9, 1);
        a.refresh(&d);
        assert_eq!(a.days["2026-12-23"], BTreeMap::from([("x".to_string(), 106), ("y".to_string(), 30)]));
        assert_eq!(a.hours[9], 136);
        a.save_if_dirty(&d);
        let end = PlayStats::load(&d);
        assert_eq!(end.hours[9], 136);
        assert_eq!(end.mem["y"], (500, 500, 1));
    }

    #[test]
    fn sums_week_days_hours_and_memory() {
        let mut s = PlayStats::default();
        for d in 1..=10 {
            s.add_secs("a", "ゲームA", &format!("2026-12-{d:02}"), 21, 60);
        }
        s.add_secs("b", "ゲームB", "2026-12-10", 8, 600);
        s.add_mem("a", 800);
        s.add_mem("a", 1200);
        let v = s.view("2026-12-10", &BTreeMap::new());
        // 直近 7 日：A は 7 日 × 60 秒、B は 600 秒 → B が先
        assert_eq!(v["week"][0]["name"], "ゲームB");
        assert_eq!(v["week"][1]["secs"], 420);
        assert_eq!(v["days"].as_array().unwrap().len(), 14);
        assert_eq!(v["days"][13]["date"], "2026-12-10");
        assert_eq!(v["days"][0]["date"], "2026-11-27");
        assert_eq!(v["days"][0]["secs"], 0);
        assert_eq!(v["hours"][21], 600);
        assert_eq!(v["mem"][0]["peak"], 1200);
        assert_eq!(v["mem"][0]["avg"], 1000);
        for d in 1..=70 {
            s.add_secs("a", "ゲームA", &format!("2027-{:02}-{:02}", 1 + d / 28, 1 + d % 28), 0, 1);
        }
        assert!(s.days.len() <= KEEP_DAYS);
    }

    #[test]
    fn recent_means_calendar_days_and_uses_current_names() {
        let mut s = PlayStats::default();
        s.add_secs("a", "Now loading...", "2026-11-01", 9, 600);
        s.add_secs("b", "ゲームB", "2026-12-09", 9, 60);
        let mut names = BTreeMap::new();
        names.insert("b".to_string(), "新しい名前".to_string());
        let v = s.view("2026-12-11", &names);
        // 11/01 は 7 日より前なので出ない
        assert_eq!(v["week"].as_array().unwrap().len(), 1);
        assert_eq!(v["week"][0]["name"], "新しい名前");
        let total: u64 = v["days"].as_array().unwrap().iter().map(|d| d["secs"].as_u64().unwrap()).sum();
        assert_eq!(total, 60);
    }

    #[test]
    fn shift_date_crosses_months_and_leap_years() {
        assert_eq!(shift_date("2026-03-01", -1).as_deref(), Some("2026-02-28"));
        assert_eq!(shift_date("2028-03-01", -1).as_deref(), Some("2028-02-29"));
        assert_eq!(shift_date("2026-12-31", 1).as_deref(), Some("2027-01-01"));
        assert_eq!(shift_date("bad", 1), None);
    }
}
