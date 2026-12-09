//! Phase 3：全体管理ビューの上部バーとタイル見出し（見出しの下はゲームの WebView2 が重なる）。
//! 見出しのドラッグで並べ替え・窓の外へ出すと分離（行き先の判定は従来どおり main.rs の drag_start / drag_end）。
//! ダブルクリックで単体拡大、HUD（実メモリと状態）は見出しの右に出す。

use std::time::Instant;

use serde_json::{json, Value};

use super::launcher::Launcher;
use super::layout::{HStack, Rect};
use super::theme;
use super::widgets::Btn;
use super::Ui;

#[derive(Default)]
pub struct MvState {
    drag: Option<(usize, f32, f32, bool)>,
    last_click: Option<(usize, Instant)>,
    ws_open: bool,
}

const ID_DRAG: u64 = 0xD7A7;
/// 上部バーの高さ（session::MV_TOP_H と同じ）と 1 段の高さ
const TOP_H: f32 = 62.0;
const ROW_H: f32 = 26.0;
const HDR_FS: f32 = 12.5;
const ID_WS: u64 = 0x1A20;

fn hud_detail(hud: &Value, sid: usize) -> Option<String> {
    let t = hud["tiles"].as_array()?.iter().find(|t| t["sid"].as_u64() == Some(sid as u64))?;
    Some(format!(
        "このゲーム専用プロセス：実メモリ {} MB ／ 確保 {} MB（{} 個）",
        t["ram_mb"].as_u64().unwrap_or(0),
        t["private_mb"].as_u64().unwrap_or(0),
        t["procs"].as_u64().unwrap_or(0)
    ))
}

fn hud_for(hud: &Value, sid: usize) -> Option<(String, bool, bool)> {
    if hud["enabled"].as_bool() != Some(true) {
        return None;
    }
    let t = hud["tiles"].as_array()?.iter().find(|t| t["sid"].as_u64() == Some(sid as u64))?;
    let badge = t["badge"].as_str().unwrap_or("");
    Some((format!("{} {}MB", badge, t["private_mb"].as_u64().unwrap_or(0)), badge.contains("Eco"), badge.contains("休止")))
}

fn hud_sum(hud: &Value) -> String {
    if hud["enabled"].as_bool() != Some(true) {
        return String::new();
    }
    let mut s = format!("RAM 合計 {} MB", hud["total_mb"].as_u64().unwrap_or(0));
    if let Some(b) = hud["vram_budget_mb"].as_u64().filter(|b| *b > 0) {
        s += &format!(" ・ VRAM {} / {b} MB", hud["vram_mb"].as_u64().unwrap_or(0));
    }
    if let Some(d) = hud["detached_windows"].as_u64().filter(|d| *d > 0) {
        s += &format!(" ・ 分離 {d} 窓");
    }
    if let Some(d) = hud["dropped"].as_u64().filter(|d| *d > 0) {
        s += &format!(" ・ 録画ドロップ {d}");
    }
    if hud["idle_saver"].as_bool() == Some(true) {
        s += " ・ 🍃 放置省電力中";
    }
    s
}

pub fn frame(l: &mut Launcher, ui: &mut Ui) {
    let d = l.data.clone();
    let full = ui.full();
    ui.clear(theme::hex(0x090C14));
    let tiles = d["tiles"].as_array().cloned().unwrap_or_default();
    let fullscreen = d["mv_fullscreen"].as_bool() == Some(true);
    if fullscreen {
        ui.fill(Rect::new(0.0, 0.0, full.w, 10.0), theme::hex(0x101829));
    } else {
        top_bar(l, ui, &d, tiles.len(), full.w);
    }
    if tiles.is_empty() {
        empty(l, ui, full);
        return;
    }
    let hover_sid = {
        let (mx, my) = ui.mouse();
        tiles.iter().find(|t| tile_rect(t).contains(mx, my)).and_then(|t| t["sid"].as_u64()).map(|s| s as usize)
    };
    let spot_layout = d["mv_layout"].as_str() == Some("spotlight");
    for t in &tiles {
        tile_header(l, ui, t, hover_sid, spot_layout);
    }
    // ドラッグの終わり
    if let Some((sid, _, _, started)) = l.mv.drag {
        if !ui.mouse_down() {
            if started {
                ui.send_kv("drag_end", "sid", json!(sid));
                if let Some(to) = hover_sid.filter(|s| *s != sid) {
                    ui.send(json!({ "t": "mv_reorder", "from_sid": sid, "to_sid": to }));
                }
            }
            l.mv.drag = None;
            ui.set_active(None);
            ui.redraw = true;
        }
    }
}

fn tile_rect(t: &Value) -> Rect {
    Rect::new(t["x"].as_f64().unwrap_or(0.0) as f32, t["y"].as_f64().unwrap_or(0.0) as f32, t["w"].as_f64().unwrap_or(0.0) as f32, t["h"].as_f64().unwrap_or(0.0) as f32)
}

fn top_bar(l: &mut Launcher, ui: &mut Ui, d: &Value, n: usize, w: f32) {
    let bar = Rect::new(0.0, 0.0, w, TOP_H);
    ui.fill(bar, theme::hex(0x101829));
    ui.hline(0.0, TOP_H - 1.0, w, theme::hex(0x26324E));
    let mut hs = HStack::new(Rect::new(8.0, 3.0, w - 16.0, ROW_H), ROW_H, 5.0);
    let title = format!("🖥️ 全体管理ビュー（起動中 {n} 件）");
    let tw = ui.measure(&title, theme::FS_MID, true) + 8.0;
    ui.text(hs.next(tw), &title, theme::FS_MID, theme::TEXT, true, 0);
    // 窓が狭いときは文字を小さくして、2 段に収める（3 段目はタイルの下に隠れてしまう）
    let fs = if w < 1500.0 { theme::FS_SMALL } else { theme::FS };
    let pad = if w < 1500.0 { 12.0 } else { 18.0 };
    let small = |ui: &mut Ui, hs: &mut HStack, label: &str, kind: Btn, tip: &str| -> bool {
        let bw = ui.measure(label, fs, true) + pad;
        let r = hs.next(bw);
        let c = ui.button_sz(r, label, kind, fs);
        if !tip.is_empty() {
            ui.tip(r, tip);
        }
        c
    };
    if l.mv.ws_open {
        let list = l.workspaces.as_array().cloned().unwrap_or_default();
        for ws in &list {
            let name = ws["name"].as_str().unwrap_or("").to_string();
            if small(ui, &mut hs, &format!("▶ {name} に戻す"), Btn::Primary, "保存したワークスペース（窓の配置）に戻す") {
                ui.send_kv("ws_apply", "name", json!(name));
                l.mv.ws_open = false;
            }
        }
        let er = hs.next(150.0);
        let nm = ui.edit(ID_WS, er, "", "配置の名前（例：周回用）");
        if small(ui, &mut hs, "💾 今の配置を保存", Btn::Normal, "今のゲームの並び・分離ウィンドウの位置を名前を付けて保存") {
            let n = nm.trim();
            ui.send(json!({ "t": "ws_save", "name": if n.is_empty() { "周回用" } else { n } }));
            ui.set_edit(ID_WS, "");
            l.mv.ws_open = false;
        }
        if small(ui, &mut hs, "× 閉じる", Btn::Normal, "") {
            l.mv.ws_open = false;
        }
    } else {
        let layout = d["mv_layout"].as_str().unwrap_or("auto");
        for (k, label, tip) in [
            ("auto", "自動格子", "台数に合わせて自動で格子状に並べる"),
            ("cols2", "2列", "2 列で並べる"),
            ("cols3", "3列", "3 列で並べる"),
            ("spotlight", "⭐ 主画面+一覧", "⭐ を付けたゲームを大きく、ほかを横に小さく並べる"),
        ] {
            if small(ui, &mut hs, label, if layout == k { Btn::On } else { Btn::Normal }, tip) {
                ui.send_kv("mv_layout", "layout", json!(k));
            }
        }
        if small(ui, &mut hs, "🗂 配置…", Btn::Normal, "保存したワークスペース（窓の配置）に戻す／今の配置を保存する") {
            l.mv.ws_open = true;
            ui.send_t("ws_list");
        }
        let sum = hud_sum(&l.hud);
        if !sum.is_empty() {
            let sw = ui.measure(&sum, theme::FS, false) + 8.0;
            let r = hs.next(sw);
            ui.text(r, &sum, theme::FS, theme::hex(0xB9C9EF), false, 0);
            ui.tip(r, "起動中のゲーム全体の実メモリ（RAM）と GPU メモリ（VRAM）の使用量");
        }
    }
    // 2 段目（幅が足りないときは同じ HStack で折り返す）
    let ka = d["keep_bg_active"].as_bool() != Some(false);
    let fps = d["gpu_fps_limit"].as_u64().unwrap_or(0);
    let infps = d["mv_inactive_fps"].as_u64().unwrap_or(30);
    let focus_audio = d["mute_inactive_games"].as_bool() == Some(true);
    let gm = d["global_muted"].as_bool() == Some(true);
    let tw = d["tile_watch"].as_bool() == Some(true);
    let mut hs2 = HStack::new(Rect::new(8.0, ROW_H + 7.0, w - 16.0, ROW_H), ROW_H, 5.0);
    let items: Vec<(String, Btn)> = vec![
        (if ka { "⚡ 常時動作: ON".into() } else { "💤 常時動作: OFF".into() }, if ka { Btn::On } else { Btn::Normal }),
        (if fps > 0 { format!("🎞️ {fps}fps") } else { "🎞️ FPS: 無制限".into() }, if fps > 0 { Btn::On } else { Btn::Normal }),
        (if infps > 0 { format!("🪫 裏FPS: {infps}") } else { "🪫 裏FPS: 共通".into() }, if infps > 0 { Btn::On } else { Btn::Normal }),
        ("🔊 選択のみ音声".into(), if focus_audio { Btn::On } else { Btn::Normal }),
        (if gm { "🔊 全ミュート解除".into() } else { "🔇 全消音".into() }, if gm { Btn::Danger } else { Btn::Normal }),
        ("🔄 全再読込".into(), Btn::Normal),
        ("🧹 メモリ解放".into(), Btn::Normal),
        ("📸 全撮影".into(), Btn::Normal),
        (
            if d["rec_full"].as_bool() == Some(true) { format!("■ 全画面録画 {}:{:02}", d["rec_full_elapsed"].as_u64().unwrap_or(0) / 60, d["rec_full_elapsed"].as_u64().unwrap_or(0) % 60) } else { "🎬 全画面録画".into() },
            if d["rec_full"].as_bool() == Some(true) { Btn::Rec } else { Btn::Normal },
        ),
        ("■ 全停止".into(), Btn::Danger),
        ("👁 静止の見張り".into(), if tw { Btn::On } else { Btn::Normal }),
        ("🏠 ランチャーへ".into(), Btn::Primary),
    ];
    const TIPS: [&str; 12] = [
        "ONにするとクリックしていない裏ゲームでもアニメーション・動画・進行が止まりません（負荷が高いときはOFFにできます）",
        "全ゲーム共通の FPS 上限を切り替えます（無制限 → 60fps → 30fps → 15fps）",
        "非選択タイルの省負荷 FPS 上限（30fps → 15fps → 共通）",
        "選択中（クリックした）ゲームの音だけを鳴らし、他を自動消音します（F9 で「消さずに小さくする」にもできます）",
        "すべてのゲームの音を消す／戻す",
        "起動中のすべてのゲームを 2 秒ずつずらして読み直す（録画中のゲームは飛ばす）",
        "読み直さずにメモリを解放する（GC・画像キャッシュ掃除）",
        "起動中のすべてのゲームのスクショを撮る",
        "全画面録画：全体管理ビューを全タイル・見出しごと 1 本の動画に録画／停止して保存。ゲームごとに録るときはタイルの「● 録画」",
        "起動中のすべてのゲームを一括終了します",
        "画面が 30 秒ほぼ変わらないタイルを黄色の枠に、そのあと大きく変わったら赤い枠にします（6 秒ごとに縮小画像で確かめます）",
        "ランチャー（マイゲーム一覧）へ戻る（ゲームは動いたまま）",
    ];
    for (i, (label, kind)) in items.iter().enumerate() {
        if small(ui, &mut hs2, label, *kind, TIPS[i]) {
            match i {
                0 => ui.send_kv("perf", "keep_bg_active", json!(!ka)),
                1 => {
                    let order = [0u64, 60, 30, 15];
                    let next = order[(order.iter().position(|v| *v == fps).unwrap_or(0) + 1) % 4];
                    ui.send_kv("display", "gpu_fps_limit", json!(next));
                }
                2 => {
                    let order = [30u64, 15, 0];
                    let next = order[(order.iter().position(|v| *v == infps).unwrap_or(0) + 1) % 3];
                    ui.send_kv("display", "mv_inactive_fps", json!(next));
                }
                3 => ui.send_kv("display", "mute_inactive_games", json!(!focus_audio)),
                4 => ui.send_kv("display", "muted", json!(!gm)),
                5 => ui.send_t("mv_reload_all"),
                6 => ui.send_t("mem_purge"),
                7 => ui.send_t("mv_shot_all"),
                8 => ui.send_t("toggle_full_rec"),
                9 => {
                    if n > 0 {
                        ui.send(json!({
                            "t": "confirm", "title": "起動中ゲームをすべて停止",
                            "body": format!("現在起動中の {n} 件のゲームをすべて終了してもよろしいですか？"),
                            "ok": { "t": "mv_close_all" },
                        }));
                    }
                }
                10 => ui.send_kv("display", "tile_watch", json!(!tw)),
                _ => ui.send_t("mv_exit"),
            }
        }
    }
}

fn empty(l: &mut Launcher, ui: &mut Ui, full: Rect) {
    let r = Rect::new(0.0, TOP_H, full.w, full.h - TOP_H).center_in(720.0, 260.0);
    ui.text(Rect::new(r.x, r.y, r.w, 30.0), "起動中のゲームはありません", theme::FS_BIG, theme::TEXT, true, 1);
    ui.text(Rect::new(r.x, r.y + 34.0, r.w, 22.0), "お気に入りを一括起動するか、下のゲームを選んでください", theme::FS, theme::SUB, false, 1);
    if ui.button(Rect::new(r.x + r.w / 2.0 - 250.0, r.y + 70.0, 240.0, 34.0), "🚀 お気に入りを一括起動", Btn::Primary) {
        ui.send_t("launcher_launch_favorites");
    }
    if ui.button(Rect::new(r.x + r.w / 2.0 + 10.0, r.y + 70.0, 240.0, 34.0), "🏠 ランチャーに戻る", Btn::Normal) {
        ui.send_t("mv_exit");
    }
    let games = l.data["games"].as_array().cloned().unwrap_or_default();
    let mut hs = HStack::new(Rect::new(r.x, r.y + 120.0, r.w, 28.0), 28.0, 8.0);
    for g in games.iter().take(8) {
        let label = format!("▶ {}", g["name"].as_str().unwrap_or(""));
        let bw = ui.btn_w(&label, theme::FS).min(240.0);
        if ui.button(hs.next(bw), &label, Btn::Normal) {
            ui.send(json!({ "t": "launcher_play", "id": g["id"], "host": g["host"] }));
        }
    }
}

fn tile_header(l: &mut Launcher, ui: &mut Ui, t: &Value, hover_sid: Option<usize>, spot_layout: bool) {
    let sid = t["sid"].as_u64().unwrap_or(0) as usize;
    let r = tile_rect(t);
    let hh = t["hdr_h"].as_f64().unwrap_or(28.0) as f32;
    let hdr = Rect::new(r.x, r.y, r.w, hh);
    let focused = t["focused"].as_bool() == Some(true);
    // v1.3.0 #9：アラート・固まり・タイマー完了から 3 秒は枠を赤く太くする
    let flash = t["flash"].as_bool() == Some(true);
    let still = t["still"].as_bool() == Some(true);
    let stalled = t["stalled"].as_bool() == Some(true) || flash;
    let spot = t["spotlight"].as_bool() == Some(true);
    let dragging = l.mv.drag.map(|d| d.0 == sid && d.3).unwrap_or(false);
    let drop_target = l.mv.drag.map(|d| d.3 && d.0 != sid && hover_sid == Some(sid)).unwrap_or(false);
    let border = if drop_target {
        theme::hex(0xFFD166)
    } else if stalled {
        theme::hex(0xFF6B6B)
    } else if still {
        theme::hex(0xF5D142)
    } else if focused {
        theme::hex(0x4AE39E)
    } else if spot {
        theme::hex(0xF5BD42)
    } else {
        theme::hex(0x2A3756)
    };
    // 枠（ゲームの周り 1px は見える）
    ui.stroke(r, 0.0, border, if flash { 4.0 } else if still { 3.0 } else if focused || drop_target { 2.0 } else { 1.0 });
    ui.fill(hdr, if stalled { theme::hex(0x451C22) } else if focused { theme::hex(0x16362C) } else if dragging { theme::hex(0x223055) } else { theme::hex(0x141C2E) });
    // 右側のボタン（右から並べる）
    let mut x = hdr.right() - 4.0;
    let by = hdr.y + 3.0;
    let bh = hh - 6.0;
    let muted = t["muted"].as_bool() == Some(true);
    let rec = t["recording"].as_bool() == Some(true);
    let locked = t["locked"].as_bool() == Some(true);
    let btns: [(&str, Btn, &str, &str); 8] = [
        ("■ 停止", Btn::Danger, "launcher_close_session", "このゲームを停止"),
        ("🔄", Btn::Normal, "mv_reload_session", "再読込 (F5)"),
        ("⬈ 分離", Btn::Primary, "mv_detach", "このゲームを別ウィンドウへ分離（読み直しなし）。見出しを窓の外へドラッグしても分離できます"),
        ("🔍", Btn::Normal, "mv_expand", "1画面に拡大表示（見出しのダブルクリックでも）"),
        ("⭐", if spot { Btn::On } else { Btn::Normal }, "mv_spotlight", "主画面（スポットライト）に指定"),
        (if muted { "🔇" } else { "🔊" }, if muted { Btn::Danger } else { Btn::On }, "mv_toggle_session_mute", "このゲームのミュート切替"),
        (if locked { "🔒" } else { "🔓" }, if locked { Btn::Warn } else { Btn::Normal }, "input_lock", "誤爆防止ロック：このゲームのマウス操作を止める（もう一度押すか Ctrl+Shift+X で解除）"),
        (if rec { "■ 録画中" } else { "● 録画" }, if rec { Btn::Rec } else { Btn::Normal }, "toggle_video_rec", "このゲームだけを録画（MP4）／停止。ほかのタイルと同時に何本でも録れます（ゲームごとに別ファイル）"),
    ];
    let mut btn_left = x;
    for (label, kind, t_msg, tip) in btns {
        let bw = ui.measure(label, HDR_FS, true) + 14.0;
        if x - bw < hdr.x + 120.0 {
            break;
        }
        let br = Rect::new(x - bw, by, bw, bh);
        if ui.button_sz(br, label, kind, HDR_FS) {
            ui.send(json!({ "t": t_msg, "sid": sid }));
        }
        ui.tip(br, tip);
        x -= bw + 3.0;
        btn_left = x;
    }
    // 音量
    if x - 84.0 > hdr.x + 160.0 {
        let vol = t["volume"].as_f64().unwrap_or(100.0);
        let sr = Rect::new(x - 80.0, by, 76.0, bh);
        let s = ui.slider(0x4D56_0000 + sid as u64, sr, vol, 0.0, 100.0, 5.0);
        if let Some(v) = s.committed {
            ui.send(json!({ "t": "mv_session_volume", "sid": sid, "volume": v as u64 }));
        }
        ui.tip(sr, &format!("このゲームの音量 ({:.0}%)", s.value));
        x -= 84.0;
        btn_left = x;
    }
    // 名前・FPS・HUD
    let mut nx = hdr.x + 8.0;
    let fps = t["fps"].as_u64().unwrap_or(0);
    let mut right_items: Vec<(String, theme::Rgba)> = vec![(if fps > 0 { format!("{fps}fps") } else { "--".into() }, if fps > 0 && fps < 15 { theme::hex(0xFFD166) } else { theme::hex(0x9FB4DE) })];
    if let Some((txt, eco, sleep)) = hud_for(&l.hud, sid) {
        right_items.push((txt, if eco { theme::hex(0x9FF0C0) } else if sleep { theme::hex(0xFFD38A) } else { theme::hex(0xCFE0FF) }));
    }
    // v1.1.1 超解像が主役のタイルで動いているときの印
    if spot && crate::upscale::pill().0 {
        right_items.insert(0, ("✨ 超解像".into(), theme::hex(0x9FF0C0)));
    }
    let mut rx = btn_left;
    for (txt, c) in right_items.iter().rev() {
        let w = ui.measure(txt, theme::FS_SMALL, true) + 12.0;
        if rx - w < nx + 80.0 {
            continue;
        }
        let rr = Rect::new(rx - w, hdr.y + 5.0, w - 2.0, hh - 10.0);
        ui.round(rr, 4.0, theme::hex(0x101829));
        ui.text(rr, txt, theme::FS_SMALL, *c, true, 1);
        if txt.ends_with("fps") || txt == "--" {
            ui.tip(rr, "このゲームの今の描画 FPS");
        } else {
            let d = hud_detail(&l.hud, sid).unwrap_or_default();
            ui.tip(rr, &format!("{d}\n状態：⚡高速・🍃EcoQoS（効率モード）・💤休止"));
        }
        rx -= w + 2.0;
    }
    let prefix = if stalled { "⚠️ " } else if focused { "🟢 " } else { "" };
    let name = format!("{prefix}{}", t["name"].as_str().unwrap_or(""));
    ui.text(Rect::new(nx, hdr.y, (rx - nx - 4.0).max(10.0), hh), &name, theme::FS_MID, theme::hex(0xEEF3FF), true, 0);
    nx += 0.0;
    let _ = nx;
    // 見出しの空いた所：クリック＝選択、ダブルクリック＝拡大、ドラッグ＝並べ替え・分離
    let grab = Rect::new(hdr.x, hdr.y, (rx - hdr.x).max(0.0), hh);
    if ui.hover(grab) && l.mv.drag.is_none() {
        ui.set_hand();
    }
    ui.tip(grab, "ドラッグで並べ替え・窓の外へ出すと分離 / 中クリックまたは主画面以外のダブルクリックで主画面と入替");
    if ui.mclicked(grab) {
        ui.send_kv("mv_spotlight_swap", "sid", json!(sid));
    }
    if l.mv.drag.is_none() && ui.pressed_in(grab) && ui.active().is_none() {
        // 押した位置で覚える（描き直しが遅れて、もう離した後でも正しく判定する）
        let (mx, my) = ui.press_pos();
        l.mv.drag = Some((sid, mx, my, false));
        ui.set_active(Some(ID_DRAG));
    }
    if let Some((dsid, sx, sy, started)) = l.mv.drag {
        if dsid == sid && !started && (ui.mouse_down() || ui.released_moved()) {
            let (mx, my) = ui.mouse();
            if (mx - sx).abs() + (my - sy).abs() > 6.0 || ui.released_moved() {
                // v1.1.1 素早く動かして離したとき（描き直しの前に離した）もドラッグとして扱う
                l.mv.drag = Some((sid, sx, sy, true));
                ui.send_kv("drag_start", "sid", json!(sid));
            }
        }
        let started = l.mv.drag.map(|d| d.3).unwrap_or(started);
        if dsid == sid && !ui.mouse_down() && !started && grab.contains(sx, sy) {
            // 押して離した（動かさない）＝クリック
            let now = Instant::now();
            let dbl = l.mv.last_click.map(|(s, at)| s == sid && now.duration_since(at).as_millis() < 450).unwrap_or(false);
            if dbl {
                if spot_layout && !spot {
                    ui.send_kv("mv_spotlight_swap", "sid", json!(sid));
                } else {
                    ui.send_kv("mv_expand", "sid", json!(sid));
                }
                l.mv.last_click = None;
            } else {
                ui.send_kv("tile_focus", "sid", json!(sid));
                l.mv.last_click = Some((sid, now));
            }
        }
    }
}
