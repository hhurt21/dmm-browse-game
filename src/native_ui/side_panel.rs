//! v1.3.0 #7 サイドパネル（独立した小窓・位置と大きさを覚える）。
//! タブ：タイマー（#19 残り時間順・1 分前通知）／スタミナ（#20 全回復の逆算）／デイリー（#21 曜日別・リセット時刻）／
//! 周回（#15 カウンターとメモ・CSV）／通信（#5 相手先ごとの遅れと CPU）。
//! 残り時間は 1 秒ごとにこの画面で数え直す（main から毎秒は送らない）

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::any::Any;

use serde_json::Value;

use super::layout::Rect;
use super::theme;
use super::widgets::Btn;
use super::{Action, Ui, View};

#[derive(Default)]
pub struct SidePanel {
    /// main から：{ timers, kit:{checks,stamina,laps}, cur:{key,name}, net, quiet, dnd_manual, pre_notify }
    pub data: Value,
    tab: usize,
    ev_kind: usize,
    weekly: bool,
    reset_i: usize,
    days: u8,
    /// v1.6.0（⑧）表示中のゲーム用として足す
    bind: bool,
    memo_seeded: String,
    memo_synced_text: String,
}

const ED_T_LABEL: u64 = 0x5D01;
const ED_T_MIN: u64 = 0x5D02;
const ED_S_CUR: u64 = 0x5D03;
const ED_S_MAX: u64 = 0x5D04;
const ED_S_PER: u64 = 0x5D05;
const ED_C_TEXT: u64 = 0x5D06;
const ED_L_NOTE: u64 = 0x5D07;
const ED_E_TITLE: u64 = 0x5D08;
const ED_E_WHEN: u64 = 0x5D09;
const ED_MEMO: u64 = 0x5D0A;
const RESETS: [u8; 3] = [0, 4, 5];
const DOW: [&str; 7] = ["日", "月", "火", "水", "木", "金", "土"];

fn hm(unix: i64) -> String {
    // 時刻の表示だけ（日本時間の前提を持たず、今からの差で出す）。秒まで入れて数える（23:00 を 22:59 にしない）
    let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let now = crate::timer::now_unix_i64();
    let secs_now = st.wHour as i64 * 3600 + st.wMinute as i64 * 60 + st.wSecond as i64;
    let total = secs_now + (unix - now);
    let t = total.rem_euclid(86400) / 60;
    let days = total.div_euclid(86400);
    let d = match days {
        0 => String::new(),
        1 => "明日 ".to_string(),
        n => {
            // 2 日以上先は「12/31」のように日付で
            let (m, dd) = crate::sidekit::month_day_after(st.wYear as i64, st.wMonth as u32, st.wDay as u32, n);
            format!("{m}/{dd} ")
        }
    };
    format!("{d}{:02}:{:02}", t / 60, t % 60)
}

impl SidePanel {
    fn kit(&self, ui: &mut Ui, op: &str, extra: Value) {
        let mut v = json!({ "t": "kit", "op": op, "game": self.data["cur"]["key"], "name": self.data["cur"]["name"] });
        if let (Some(m), Value::Object(e)) = (v.as_object_mut(), extra) {
            m.extend(e);
        }
        ui.send(v);
    }

    fn timers(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        let now = crate::timer::now_unix_i64();
        let mut list: Vec<Value> = self.data["timers"].as_array().cloned().unwrap_or_default();
        list.retain(|t| t["enabled"].as_bool() == Some(true));
        // カウントダウンを残り時間の短い順、そのあと毎日の通知
        list.ssort_by_key(|t| if t["kind"] == "countdown" { t["fire_at_unix"].as_i64().unwrap_or(0) } else { i64::MAX });
        if list.is_empty() {
            ui.text(Rect::new(x, y, w, 22.0), "動いているタイマーはありません", theme::FS, theme::SUB, false, 0);
            y += 26.0;
        }
        for t in list.iter().take(12) {
            let id = t["id"].as_u64().unwrap_or(0);
            let label = t["label"].as_str().unwrap_or("");
            let (txt, col) = if t["kind"] == "countdown" {
                let left = t["fire_at_unix"].as_i64().unwrap_or(0) - now;
                (format!("あと {}（{}）", crate::sidekit::left_text(left), hm(now + left)), if left <= 60 { theme::WARN } else { theme::OK })
            } else {
                (format!("毎日 {:02}:{:02}", t["hour"].as_u64().unwrap_or(0), t["minute"].as_u64().unwrap_or(0)), theme::SUB)
            };
            ui.text(Rect::new(x, y, w - 64.0, 18.0), label, theme::FS, theme::TEXT, true, 0);
            if ui.button_sz(Rect::new(x + w - 60.0, y, 60.0, 22.0), "止める", Btn::Normal, theme::FS_SMALL) {
                ui.send(json!({ "t": "timer_toggle", "id": id }));
            }
            ui.text(Rect::new(x, y + 19.0, w - 64.0, 18.0), &txt, theme::FS_SMALL, col, false, 0);
            y += 44.0;
        }
        y += 4.0;
        ui.hline(x, y, w, theme::BORDER);
        y += 8.0;
        let label = ui.edit(ED_T_LABEL, Rect::new(x, y, w - 128.0, 28.0), "", "名前（例: 遠征）");
        let mins = ui.edit(ED_T_MIN, Rect::new(x + w - 122.0, y, 54.0, 28.0), "", "分");
        if ui.button(Rect::new(x + w - 62.0, y, 62.0, 28.0), "追加", Btn::Primary) {
            if let Ok(m) = mins.trim().parse::<u64>() {
                ui.send(json!({ "t": "timer_add", "kind": "countdown", "label": label.trim(), "mins": m, "game_key": self.data["cur"]["key"] }));
                ui.set_edit(ED_T_LABEL, "");
                ui.set_edit(ED_T_MIN, "");
            }
        }
        y += 34.0;
        let (i, h) = ui.button_row(x, y, w, &[("15分", Btn::Normal), ("30分", Btn::Normal), ("1時間", Btn::Normal), ("3時間", Btn::Normal)], 26.0);
        if let Some(i) = i {
            let m = [15u64, 30, 60, 180][i];
            let l = if label.trim().is_empty() { format!("{m}分タイマー") } else { label.trim().to_string() };
            ui.send(json!({ "t": "timer_add", "kind": "countdown", "label": l, "mins": m, "game_key": self.data["cur"]["key"] }));
        }
        y += h + 6.0;
        let pre = self.data["pre_notify"].as_bool() != Some(false);
        let (c, h) = ui.check(x, y, w, "終わる 1 分前にも知らせる", pre, None);
        if c {
            ui.send_kv("kit_set", "pre_notify", json!(!pre));
        }
        y + h
    }

    /// v1.4.0（A-04）イベント終了・メンテの予定（全部のゲームを近い順に）
    fn events(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        let now = crate::timer::now_unix_i64();
        let list = self.data["kit"]["events"].as_array().cloned().unwrap_or_default();
        if list.is_empty() {
            y += ui.note(x, y, w, "イベントの終わり・メンテの時刻を入れておくと、近い順に並べて 24 時間前・1 時間前・その時刻に知らせます。");
        }
        for e in list.iter().take(20) {
            let at = e["at"].as_i64().unwrap_or(0);
            let left = at - now;
            let kind = crate::sidekit::EVENT_KINDS[e["kind"].as_u64().unwrap_or(0).min(2) as usize];
            let game = e["game_name"].as_str().unwrap_or("");
            let head = if game.is_empty() { format!("{kind}：{}", e["title"].as_str().unwrap_or("")) } else { format!("{game}　{kind}：{}", e["title"].as_str().unwrap_or("")) };
            ui.text(Rect::new(x, y, w - 52.0, 18.0), &head, theme::FS, theme::TEXT, true, 0);
            if ui.button_sz(Rect::new(x + w - 46.0, y, 46.0, 20.0), "削除", Btn::Normal, theme::FS_SMALL) {
                self.kit(ui, "event_del", json!({ "id": e["id"] }));
            }
            let (txt, col) = if left <= 0 {
                ("終わりました".to_string(), theme::SUB)
            } else if left >= 86400 {
                (format!("あと {}日{}時間（{}）", left / 86400, (left % 86400) / 3600, hm(at)), theme::OK)
            } else {
                (format!("あと {}（{}）", crate::sidekit::left_text(left), hm(at)), if left <= 3600 { theme::WARN } else { theme::OK })
            };
            ui.text(Rect::new(x, y + 19.0, w, 18.0), &txt, theme::FS_SMALL, col, false, 0);
            y += 44.0;
        }
        ui.hline(x, y, w, theme::BORDER);
        y += 8.0;
        let (i, h) = ui.choice_row(x, y, w, &crate::sidekit::EVENT_KINDS, Some(self.ev_kind), 26.0);
        if let Some(i) = i {
            self.ev_kind = i;
        }
        y += h + 4.0;
        let title = ui.edit(ED_E_TITLE, Rect::new(x, y, w, 28.0), "", "名前（例: 冬イベント）");
        y += 34.0;
        let when = ui.edit(ED_E_WHEN, Rect::new(x, y, w - 68.0, 28.0), "", "日時（例: 12/10 15:00）");
        if ui.button(Rect::new(x + w - 62.0, y, 62.0, 28.0), "追加", Btn::Primary) && !when.trim().is_empty() {
            self.kit(ui, "event_add", json!({ "title": title.trim(), "when": when.trim(), "kind": self.ev_kind }));
            ui.set_edit(ED_E_TITLE, "");
            ui.set_edit(ED_E_WHEN, "");
        }
        y += 34.0;
        y += ui.note(x, y, w, "表示中のゲームに紐づけます。年を省くと今年（過ぎていれば来年）、時刻を省くと 23:59 です。");
        y
    }

    fn stamina(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        let key = self.data["cur"]["key"].as_str().unwrap_or("").to_string();
        let name = self.data["cur"]["name"].as_str().unwrap_or("").to_string();
        if key.is_empty() {
            ui.text(Rect::new(x, y, w, 22.0), "ゲームを表示すると使えます", theme::FS, theme::SUB, false, 0);
            return y + 26.0;
        }
        let now = crate::timer::now_unix_i64();
        let all = self.data["kit"]["stamina"].as_array().cloned().unwrap_or_default();
        ui.text(Rect::new(x, y, w, 20.0), &name, theme::FS_MID, theme::TEXT, true, 0);
        y += 26.0;
        if let Some(s) = all.iter().find(|s| s["game"] == key.as_str()) {
            let full = s["full_at"].as_i64().unwrap_or(now);
            let line = if full <= now {
                format!("満タン（{} / {}）", s["max"], s["max"])
            } else {
                format!("今 {} / {}　全回復 {}（あと {}）", s["cur"], s["max"], hm(full), crate::sidekit::left_text(full - now))
            };
            y += ui.text_wrap(x, y, w, &line, theme::FS, theme::OK, true) + 6.0;
            if full > now && ui.button(Rect::new(x, y, w, 28.0), "⏰ 全回復をタイマーにする", Btn::Green) {
                self.kit(ui, "stamina_timer", json!({}));
            }
            y += 36.0;
        }
        let cw = (w - 16.0) / 3.0;
        ui.text(Rect::new(x, y, cw, 18.0), "今の値", theme::FS_SMALL, theme::SUB, false, 0);
        ui.text(Rect::new(x + cw + 8.0, y, cw, 18.0), "上限", theme::FS_SMALL, theme::SUB, false, 0);
        ui.text(Rect::new(x + 2.0 * (cw + 8.0), y, cw, 18.0), "1 回復の分", theme::FS_SMALL, theme::SUB, false, 0);
        y += 20.0;
        let cur = ui.edit(ED_S_CUR, Rect::new(x, y, cw, 28.0), "", "45");
        let max = ui.edit(ED_S_MAX, Rect::new(x + cw + 8.0, y, cw, 28.0), "", "120");
        let per = ui.edit(ED_S_PER, Rect::new(x + 2.0 * (cw + 8.0), y, cw, 28.0), "", "3 / 2:30");
        y += 34.0;
        if ui.button(Rect::new(x, y, w, 28.0), "この値で計算して覚える", Btn::Primary) {
            self.kit(ui, "stamina_set", json!({ "cur": cur.trim(), "max": max.trim(), "per": per.trim() }));
        }
        y += 34.0;
        y += ui.note(x, y, w, "今の値を入れ直すたびに計算し直します。1 回復の分は「3」や「2:30」（2 分 30 秒）のように入れます。");
        y
    }

    fn daily(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        let checks = self.data["kit"]["checks"].as_array().cloned().unwrap_or_default();
        let mut any = false;
        for (title, weekly) in [("今日のデイリー", false), ("今週のウィークリー", true)] {
            let items: Vec<&Value> = checks.iter().filter(|c| c["weekly"].as_bool() == Some(weekly) && c["shown"].as_bool() == Some(true)).collect();
            if items.is_empty() {
                continue;
            }
            any = true;
            let done = items.iter().filter(|c| c["done"].as_bool() == Some(true)).count();
            ui.text(Rect::new(x, y, w, 20.0), &format!("{title}（{done} / {}）", items.len()), theme::FS, theme::hex(0x9DB7FF), true, 0);
            y += 24.0;
            for c in items {
                let on = c["done"].as_bool() == Some(true);
                let id = c["id"].as_u64().unwrap_or(0);
                let gname = c["game_name"].as_str().unwrap_or("");
                let label = if gname.is_empty() { c["text"].as_str().unwrap_or("").to_string() } else { format!("［{gname}］{}", c["text"].as_str().unwrap_or("")) };
                let (clk, h) = ui.check(x, y, w - 52.0, &label, on, None);
                if clk {
                    self.kit(ui, "check_toggle", json!({ "id": id }));
                }
                if ui.button_sz(Rect::new(x + w - 46.0, y, 46.0, 20.0), "削除", Btn::Normal, theme::FS_SMALL) {
                    self.kit(ui, "check_del", json!({ "id": id }));
                }
                y += h + 2.0;
            }
            y += 6.0;
        }
        if !any {
            y += ui.note(x, y, w, "やることを足すと、リセット時刻に自動でチェックが外れます。");
        }
        // v1.6.0（⑧）デイリー巡回
        let tour = self.data["tour"].as_bool() == Some(true);
        if ui.button(Rect::new(x, y, w, 26.0), if tour { "🚶 デイリー巡回：ON（ゲーム用のやることが全部済んだら次のゲームへ）" } else { "🚶 デイリー巡回：OFF" }, if tour { Btn::On } else { Btn::Normal }) {
            ui.send(json!({ "t": "kit_set", "tour_toggle": true }));
        }
        y += 32.0;
        ui.hline(x, y, w, theme::BORDER);
        y += 8.0;
        let text = ui.edit(ED_C_TEXT, Rect::new(x, y, w, 28.0), "", "やること（例: 曜日クエスト）");
        y += 34.0;
        let (i, h) = ui.choice_row(x, y, w, &["デイリー", "ウィークリー"], Some(self.weekly as usize), 26.0);
        if let Some(i) = i {
            self.weekly = i == 1;
        }
        y += h + 4.0;
        let (i, h) = ui.choice_row(x, y, w, &["0時更新", "4時更新", "5時更新"], Some(self.reset_i), 26.0);
        if let Some(i) = i {
            self.reset_i = i;
        }
        y += h + 4.0;
        if self.days == 0 {
            self.days = 0x7F;
        }
        // デイリーは出す曜日、ウィークリーはリセットの曜日（1 つ）
        let bw = (w - 6.0 * 4.0) / 7.0;
        for (i, d) in DOW.iter().enumerate() {
            let on = if self.weekly { (self.days.trailing_zeros() as usize) == i && self.days.count_ones() == 1 } else { self.days & (1 << i) != 0 };
            if ui.button_sz(Rect::new(x + i as f32 * (bw + 4.0), y, bw, 26.0), d, if on { Btn::On } else { Btn::Normal }, theme::FS_SMALL) {
                self.days = if self.weekly { 1 << i } else { self.days ^ (1 << i) };
            }
        }
        y += 32.0;
        let cur_name = self.data["cur"]["name"].as_str().unwrap_or("").to_string();
        if !cur_name.is_empty() {
            let (clk, h) = ui.check(x, y, w, &format!("「{cur_name}」のやることにする（巡回に使う）"), self.bind, None);
            if clk {
                self.bind = !self.bind;
            }
            y += h + 4.0;
        }
        if ui.button(Rect::new(x, y, w, 28.0), "＋ 追加", Btn::Primary) && !text.trim().is_empty() {
            let dow = if self.weekly && self.days.count_ones() == 1 { self.days.trailing_zeros() } else { 1 };
            let days = if self.weekly { 0x7F } else { self.days.max(1) };
            self.kit(ui, "check_add", json!({ "text": text.trim(), "weekly": self.weekly, "days": days, "reset_h": RESETS[self.reset_i], "reset_dow": dow, "bind": self.bind && !cur_name.is_empty() }));
            ui.set_edit(ED_C_TEXT, "");
        }
        y + 34.0
    }

    fn laps(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        let key = self.data["cur"]["key"].as_str().unwrap_or("").to_string();
        if key.is_empty() {
            ui.text(Rect::new(x, y, w, 22.0), "ゲームを表示すると使えます", theme::FS, theme::SUB, false, 0);
            return y + 26.0;
        }
        let lap = self.data["kit"]["laps"].as_array().and_then(|a| a.iter().find(|l| l["game"] == key.as_str()).cloned()).unwrap_or(Value::Null);
        let (day, _) = crate::watch::now_local();
        let today = if lap["day"] == day.as_str() { lap["today"].as_u64().unwrap_or(0) } else { 0 };
        ui.text(Rect::new(x, y, w, 20.0), self.data["cur"]["name"].as_str().unwrap_or(""), theme::FS_MID, theme::TEXT, true, 0);
        y += 26.0;
        ui.text(Rect::new(x, y, w, 40.0), &format!("{} 周", lap["count"].as_u64().unwrap_or(0)), 30.0, theme::OK, true, 1);
        y += 42.0;
        ui.text(Rect::new(x, y, w, 18.0), &format!("今日 {today} 周"), theme::FS, theme::SUB, false, 1);
        y += 26.0;
        let (i, h) = ui.button_row(x, y, w, &[("＋1 周", Btn::Green), ("−1", Btn::Normal), ("0 に戻す", Btn::Normal)], 34.0);
        match i {
            Some(0) => self.kit(ui, "lap", json!({ "delta": 1 })),
            Some(1) => self.kit(ui, "lap", json!({ "delta": -1 })),
            Some(2) => self.kit(ui, "lap_reset", json!({})),
            _ => {}
        }
        y += h + 4.0;
        y += ui.note(x, y, w, "Ctrl+Shift+L でも ＋1 できます（表示中のゲーム）。");
        let note = ui.edit(ED_L_NOTE, Rect::new(x, y, w - 76.0, 28.0), "", "ドロップメモ（例: SR 1 枚）");
        if ui.button(Rect::new(x + w - 70.0, y, 70.0, 28.0), "記録", Btn::Primary) && !note.trim().is_empty() {
            self.kit(ui, "lap_note", json!({ "note": note.trim() }));
            ui.set_edit(ED_L_NOTE, "");
        }
        y += 36.0;
        // v1.4.0（C-02）集計
        let st = &self.data["kit"]["stats"];
        let open = st["game"] == key.as_str();
        let (i, h) = ui.button_row(
            x,
            y,
            w,
            &[(if open { "📊 集計を閉じる" } else { "📊 集計を見る" }, if open { Btn::On } else { Btn::Normal }), ("🏆 戦果カード", Btn::Normal), ("📂 CSV のフォルダ", Btn::Normal)],
            28.0,
        );
        match i {
            Some(0) => self.kit(ui, "lap_stats", json!({ "close": open })),
            // v1.5.0（C-05）周回・ドロップ・最新のスクショを 1 枚に（shots に保存・クリップボードにも）
            Some(1) => ui.send(json!({ "t": "result_card", "game": key })),
            Some(2) => self.kit(ui, "lap_folder", json!({})),
            _ => {}
        }
        y += h + 6.0;
        if open {
            y = self.lap_stats_view(ui, x, y, w, &st["v"].clone());
        }
        y
    }

    /// 集計：1 周の時間・1 時間の周回・ドロップ率と見込み・直近 7 日の棒グラフ
    fn lap_stats_view(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32, v: &Value) -> f32 {
        let total = v["total"].as_u64().unwrap_or(0);
        if total == 0 {
            return y + ui.note(x, y, w, "まだ周回の記録がありません。");
        }
        let avg = v["avg_secs"].as_i64().unwrap_or(0);
        let line = if avg > 0 {
            format!("合計 {total} 周・今日 {} 周　1 周 {}分{:02}秒・1 時間に約 {} 周", v["today"], avg / 60, avg % 60, v["per_hour"])
        } else {
            format!("合計 {total} 周・今日 {} 周（続けて回ると 1 周の時間が出ます）", v["today"])
        };
        y += ui.text_wrap(x, y, w, &line, theme::FS, theme::OK, true) + 6.0;
        let drops = v["drops"].as_array().cloned().unwrap_or_default();
        if !drops.is_empty() {
            ui.text(Rect::new(x, y, w, 18.0), "ドロップ（メモの回数 ÷ 周回）", theme::FS_SMALL, theme::SUB, true, 0);
            y += 20.0;
            for d in &drops {
                let ph = d["per_hour"].as_f64().unwrap_or(0.0);
                let t = format!("{}　{} 回・{}%{}", d["note"].as_str().unwrap_or(""), d["n"], d["rate"], if ph > 0.0 { format!("・1 時間に約 {ph} 個") } else { String::new() });
                y += ui.text_wrap(x, y, w, &t, theme::FS_SMALL, theme::TEXT, false) + 2.0;
            }
            y += 4.0;
        }
        let days = v["days"].as_array().cloned().unwrap_or_default();
        if !days.is_empty() {
            ui.text(Rect::new(x, y, w, 18.0), "直近 7 日の周回", theme::FS_SMALL, theme::SUB, true, 0);
            y += 36.0;
            let maxn = days.iter().map(|d| d["n"].as_u64().unwrap_or(0)).max().unwrap_or(1).max(1) as f32;
            let bw = (w / days.len().max(1) as f32).min(48.0);
            let gh = 60.0;
            for (i, d) in days.iter().enumerate() {
                let n = d["n"].as_u64().unwrap_or(0);
                let bh = (n as f32 / maxn * gh).max(2.0);
                let bx = x + i as f32 * bw;
                ui.round(Rect::new(bx + 4.0, y + gh - bh, bw - 8.0, bh), 3.0, theme::hex(0x3B82F6));
                ui.text(Rect::new(bx, y + gh - bh - 16.0, bw, 14.0), &n.to_string(), theme::FS_SMALL - 1.0, theme::TEXT, false, 1);
                let md: String = d["day"].as_str().unwrap_or("").chars().skip(5).collect();
                ui.text(Rect::new(bx, y + gh + 2.0, bw, 14.0), &md.replace('-', "/"), theme::FS_SMALL - 1.5, theme::SUB, false, 1);
            }
            y += gh + 22.0;
        }
        y
    }

    fn net(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        let n = &self.data["net"];
        let cpu = n["cpu"].as_u64().unwrap_or(0);
        let hosts = n["hosts"].as_array().cloned().unwrap_or_default();
        let worst = hosts.iter().map(|h| h["avg"].as_u64().unwrap_or(0)).max().unwrap_or(0);
        // どちらが重いかの目安：このアプリが PC 全体の CPU の 85% 以上を使う → PC、平均の応答が 1 秒を超える → サーバーか回線
        let verdict = if cpu >= 85 {
            ("PC の処理が詰まっています（CPU）", theme::WARN)
        } else if worst >= 1000 {
            ("サーバーか回線が遅れています", theme::WARN)
        } else if hosts.is_empty() {
            ("まだ通信がありません", theme::SUB)
        } else {
            ("問題なし", theme::OK)
        };
        ui.text(Rect::new(x, y, w, 20.0), verdict.0, theme::FS_MID, verdict.1, true, 0);
        y += 26.0;
        ui.text(Rect::new(x, y, w, 18.0), &format!("このアプリの CPU {cpu}%（PC 全体に対して）"), theme::FS, theme::SUB, false, 0);
        y += 26.0;
        let cols = [w - 150.0, 34.0, 56.0, 60.0];
        for (i, t) in ["相手先", "件数", "平均", "最大"].iter().enumerate() {
            let cx = x + cols[..i].iter().sum::<f32>();
            ui.text(Rect::new(cx, y, cols[i], 18.0), t, theme::FS_SMALL, theme::SUB, true, if i == 0 { 0 } else { 2 });
        }
        y += 22.0;
        for h in &hosts {
            let err = h["err"].as_u64().unwrap_or(0);
            let avg = h["avg"].as_u64().unwrap_or(0);
            let col = if err > 0 || avg >= 1000 { theme::WARN } else { theme::TEXT };
            let host = h["host"].as_str().unwrap_or("");
            let vals = [
                if err > 0 { format!("{host}（失敗 {err}）") } else { host.to_string() },
                h["n"].to_string(),
                format!("{avg}ms"),
                format!("{}ms", h["max"]),
            ];
            for (i, t) in vals.iter().enumerate() {
                let cx = x + cols[..i].iter().sum::<f32>();
                ui.text(Rect::new(cx, y, cols[i], 18.0), t, theme::FS_SMALL, col, false, if i == 0 { 0 } else { 2 });
            }
            y += 20.0;
        }
        y += 8.0;
        y += ui.note(x, y, w, "ゲームの通信だけを、最大 10 分ぶん数えます（中身は読みません）。F9「軽量化・遷移」で通信の見張りを切っていると数えません。");
        y
    }

    fn memo(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        let cur_key = self.data["cur"]["key"].as_str().unwrap_or("").to_string();
        let cur_name = self.data["cur"]["name"].as_str().unwrap_or("").to_string();
        if cur_key.is_empty() {
            y += ui.note(x, y, w, "ゲームを起動して選択すると、そのゲーム専用の攻略メモ・チェックリストを使えます。");
            return y;
        }
        ui.text(Rect::new(x, y, w, 22.0), &format!("📝 {cur_name} の攻略メモ"), theme::FS_MID, theme::TEXT, true, 0);
        y += 26.0;
        let entry = self.data["kit"]["memos"].as_array().and_then(|a| a.iter().find(|m| m["game"].as_str() == Some(cur_key.as_str()))).cloned();
        let saved_text = entry.as_ref().and_then(|m| m["text"].as_str()).unwrap_or("").to_string();
        let overlay_on = entry.as_ref().and_then(|m| m["overlay"].as_bool()).unwrap_or(false);
        // 入力欄は 1 行なので、改行は「／」で見せる（チェックを付けた後は改行で保存されている）
        let edit_text = saved_text.replace("\r\n", "\n").replace('\n', "／");
        let txt = ui.edit(ED_MEMO, Rect::new(x, y, w, 28.0), &edit_text, "「／」で改行（例: - [ ] 遠征回収／- [ ] 結晶任務）");
        if self.memo_seeded != cur_key || self.memo_synced_text != saved_text {
            ui.set_edit(ED_MEMO, &edit_text);
            self.memo_seeded = cur_key.clone();
            self.memo_synced_text = saved_text.clone();
        }
        y += 34.0;
        let (bi, bh) = ui.button_row(x, y, w, &[("💾 メモを保存", Btn::Primary), ("＋ チェック行 ([ ])", Btn::Normal)], 26.0);
        match bi {
            Some(0) => ui.send(json!({ "t": "memo_set", "game": cur_key, "text": txt, "overlay": overlay_on })),
            Some(1) => {
                let next = if txt.trim().is_empty() { "- [ ] ".to_string() } else { format!("{txt}／- [ ] ") };
                ui.set_edit(ED_MEMO, &next);
            }
            _ => {}
        }
        y += bh + 8.0;
        let (ov_hit, ch) = ui.check(x, y, w, "ゲーム画面の右上に半透明で常駐表示（クリック透過）", overlay_on, None);
        if ov_hit {
            ui.send(json!({ "t": "memo_set", "game": cur_key, "text": saved_text, "overlay": !overlay_on }));
        }
        y += ch + 10.0;
        let norm = saved_text.replace('／', "\n");
        let lines: Vec<&str> = norm.lines().collect();
        if lines.is_empty() {
            y += ui.note(x, y, w, "ヒント：「- [ ] 目標」を入れると下にチェックボタンが出てワンクリックで完了にできます。");
        } else {
            for (idx, line) in lines.iter().enumerate() {
                let t = line.trim_start();
                if let Some(rest) = t.strip_prefix("- [ ] ").or_else(|| t.strip_prefix("[ ] ")) {
                    if ui.button_sz(Rect::new(x, y, w, 24.0), &format!("☐ {rest}"), Btn::Normal, theme::FS_SMALL) {
                        ui.send(json!({ "t": "memo_toggle_line", "game": cur_key, "idx": idx }));
                    }
                    y += 28.0;
                } else if let Some(rest) = t.strip_prefix("- [x] ").or_else(|| t.strip_prefix("[x] ")) {
                    if ui.button_sz(Rect::new(x, y, w, 24.0), &format!("☑ {rest}"), Btn::On, theme::FS_SMALL) {
                        ui.send(json!({ "t": "memo_toggle_line", "game": cur_key, "idx": idx }));
                    }
                    y += 28.0;
                } else if !t.is_empty() {
                    ui.text(Rect::new(x + 4.0, y, w - 8.0, 20.0), t, theme::FS_SMALL, theme::SUB, false, 0);
                    y += 22.0;
                }
            }
        }
        y
    }
}

impl View for SidePanel {
    fn timer_ms(&self) -> u32 {
        1000
    }

    fn on_close(&mut self, out: &mut Vec<Action>) -> bool {
        out.push(Action { sid: None, msg: json!({ "t": "kit_set", "panel_open": false }) });
        true
    }

    fn frame(&mut self, ui: &mut Ui) {
        let full = ui.full();
        ui.clear(theme::BG);
        let x = 12.0;
        let w = full.w - 24.0;
        let mut y = 10.0;
        let quiet = self.data["quiet"].as_bool() == Some(true);
        let manual = self.data["dnd_manual"].as_bool() == Some(true);
        ui.text(Rect::new(x, y, w - 120.0, 24.0), if quiet { "🔕 通知おやすみ中" } else { "📋 サイドパネル" }, theme::FS_MID, if quiet { theme::WARN } else { theme::TEXT }, true, 0);
        if ui.button_sz(Rect::new(x + w - 116.0, y, 116.0, 24.0), if manual { "おやすみ解除" } else { "通知をおやすみ" }, if manual { Btn::On } else { Btn::Normal }, theme::FS_SMALL) {
            ui.send_kv("kit_set", "dnd_manual", json!(!manual));
        }
        y += 32.0;
        let (i, h) = ui.choice_row(x, y, w, &["タイマー", "予定", "スタミナ", "デイリー", "周回", "通信", "メモ"], Some(self.tab), 28.0);
        if let Some(i) = i {
            self.tab = i;
        }
        y += h + 8.0;
        let view = Rect::new(0.0, y, full.w, full.h - y);
        let off = ui.scroll_begin(0x5D00, view);
        let y0 = y - off;
        let bottom = match self.tab {
            0 => self.timers(ui, x, y0, w),
            1 => self.events(ui, x, y0, w),
            2 => self.stamina(ui, x, y0, w),
            3 => self.daily(ui, x, y0, w),
            4 => self.laps(ui, x, y0, w),
            5 => self.net(ui, x, y0, w),
            _ => self.memo(ui, x, y0, w),
        };
        ui.scroll_end(0x5D00, view, bottom + 12.0, off);
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}
