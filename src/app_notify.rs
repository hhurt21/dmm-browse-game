//! 通知・アラート・サイドパネル・読み込み表示（main.rs から移したもの。中身は変えていない）

#[allow(unused_imports)]
use super::*;

/// ギャラリーで見せるフォルダ（録画・リプレイ・GIF・スクショ）
/// アラートが出た瞬間、リプレイを待機中なら直前を保存する（その録画の対象のゲームのときだけ）
pub(crate) fn alert_replay(recorder: &mut recorder::RecordingController, settings: &config::Settings, s: Option<&Session>) {
    let Some(s) = s else { return };
    let st = recorder.ui_state();
    if !settings.v08.alert_save_replay || !st.replay_active || st.target_sid != Some(s.sid) {
        return;
    }
    let gid = s.entry.as_ref().map(|g| g.id.clone()).unwrap_or_else(|| "game".to_string());
    recorder.save_replay(gid, settings.recording.clone());
}

pub(crate) fn notify_event(
    settings: &config::Settings,
    kind: &str,
    msg: &str,
    action: Option<(String, Value)>,
    toast_ms: u32,
) {
    let (_, h, _) = watch::now_local_hm();
    let in_night = settings.night_on && features::night::in_window(h, settings.night_start, settings.night_end);
    let quiet = sidekit::quiet();
    let (sound, toast, webhook) = features::notify_cfg::eval_route(&settings.notify, kind, in_night, quiet);
    if toast {
        native_host::toast(msg, action, toast_ms.into(), false);
    }
    if sound {
        features::notify_cfg::play_sound(&settings.notify.wav_path);
    }
    if webhook && !settings.v08.alert_webhook_url.is_empty() {
        features::alerts::post_webhook(settings.v08.alert_webhook_url.clone(), msg.to_string());
    }
}

pub(crate) fn media_dirs_for(
    settings: &config::Settings,
    dir: &std::path::Path,
    clip_dir: &std::path::Path,
    shot_dir: &std::path::Path,
) -> Vec<features::gallery::MediaDir> {
    let (rec, rep) = settings.recording.resolve_output_dirs(dir);
    features::gallery::media_dirs(rec, rep, clip_dir.to_path_buf(), shot_dir.to_path_buf())
}

/// サイドパネルの中身（表示中のゲーム・タイマー・デイリー・スタミナ・周回・通信）
pub(crate) fn panel_json(sessions: &[Session], vm: ViewMode, fsid: Option<usize>, timers: &timer::TimerStore, kit: &sidekit::KitData, settings: &config::Settings) -> Value {
    let cur = focus_target(vm, fsid, sessions).and_then(|id| sessions.iter().find(|s| s.sid == id));
    json!({
        "timers": timers.to_json(timer::now_unix_i64()),
        "kit": kit.panel_value(&sidekit::local_now()),
        "cur": cur.and_then(|s| s.entry.as_ref()).map(|e| json!({ "key": e.key(), "name": e.name })).unwrap_or(Value::Null),
        "net": watch::net_snapshot(),
        "quiet": sidekit::quiet(),
        "dnd_manual": settings.kit.dnd_manual,
        "pre_notify": settings.kit.pre_notify,
        "tour": settings.kit.tour,
    })
}

pub(crate) fn push_panel(sessions: &[Session], vm: ViewMode, fsid: Option<usize>, timers: &timer::TimerStore, kit: &sidekit::KitData, settings: &config::Settings) {
    if native_host::side_panel_visible() {
        native_host::side_panel_update(panel_json(sessions, vm, fsid, timers, kit, settings));
    }
}

/// #9：そのゲームの窓（分離していればその窓）を点滅させ、全体管理ビューのタイルを 3 秒赤くする
pub(crate) fn alert_flash(sessions: &[Session], sid: Option<usize>) {
    let hwnd = sid
        .and_then(|id| sessions.iter().find(|s| s.sid == id))
        .and_then(|s| s.detached_win)
        .and_then(window_detach::info)
        .map(|i| i.hwnd)
        .unwrap_or_else(native_host::main_hwnd);
    native_host::flash_window(hwnd);
    if let Some(id) = sid {
        sidekit::flash(id);
    }
}

/// #27：同期フォルダへ写す（裏で）。終わったら件数を知らせる
pub(crate) fn run_mirror(dir: &std::path::Path, mirror_dir: &str, proxy: &EventLoopProxy<UserEvent>) {
    let (a, b, px) = (dir.to_path_buf(), std::path::PathBuf::from(mirror_dir), proxy.clone());
    bg_worker::run(move || {
        let n = sidekit::mirror(&a, &b);
        let _ = px.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "mirror_done", "n": n }).to_string() });
    });
}

/// #29：コマンドパレットの中身
pub(crate) fn palette_commands(games: &[config::GameEntry], sessions: &[Session]) -> Vec<Value> {
    let mut v: Vec<Value> = Vec::new();
    for s in sessions {
        v.push(json!({ "label": format!("🎮 {} に切り替え", s.label()), "msg": { "t": "launcher_switch_session", "sid": s.sid } }));
    }
    for g in games {
        if !sessions.iter().any(|s| s.key() == g.key()) {
            v.push(json!({ "label": format!("▶ {} を起動", g.name), "msg": { "t": "launcher_play", "id": g.id, "host": g.host, "new_window": false, "in_window": true } }));
        }
    }
    let fixed: [(&str, &str, &str, Value); 24] = [
        ("📋 サイドパネルを開く／閉じる", "kit_set", "panel_toggle", json!(true)),
        ("🖥️ 全体管理ビュー（Ctrl+M）", "mv_toggle", "", Value::Null),
        ("🔊 音量ミキサー", "open_mixer", "", Value::Null),
        ("🔒 誤爆防止ロック（表示中のゲーム・Ctrl+Shift+X）", "input_lock", "", Value::Null),
        ("✂ 範囲を切り抜いて拡大表示（もう一度でやめる）", "crop_toggle", "", Value::Null),
        ("⚙ 設定（F9）", "key", "vk", json!(0x78)),
        ("🏠 ランチャー（F7）", "key", "vk", json!(0x76)),
        ("🔄 読み直す（F5）", "key", "vk", json!(0x74)),
        ("🔇 消音／解除（F4）", "key", "vk", json!(0x73)),
        ("📸 撮影（F10）", "key", "vk", json!(0x79)),
        ("⛶ 全画面（F11）", "key", "vk", json!(0x7A)),
        ("🔕 通知のおやすみ／解除", "kit_set", "dnd_toggle", json!(true)),
        ("🔁 周回 ＋1（Ctrl+Shift+L）", "lap_hotkey", "", Value::Null),
        ("📐 縦横比の固定／解除", "kit_set", "aspect_toggle", json!(true)),
        ("🪟 窓を小さく（50%）", "scale", "value", json!("0.5")),
        ("🪟 窓を 75%", "scale", "value", json!("0.75")),
        ("🪟 窓を等倍（100%）", "scale", "value", json!("1")),
        ("↙ 分離ウィンドウを全部戻す（Ctrl+Shift+M）", "redock_all", "", Value::Null),
        ("◫ 分離ウィンドウを左右に並べる", "detach_arrange", "layout", json!("h")),
        ("⊟ 分離ウィンドウを上下に並べる", "detach_arrange", "layout", json!("v")),
        ("⊞ 分離ウィンドウを 4 分割で並べる", "detach_arrange", "layout", json!("4")),
        ("🔖 しおりを打つ（Ctrl+Shift+J・録画とリプレイ用）", "mark", "", Value::Null),
        ("🧹 メモリを解放", "mem_purge", "", Value::Null),
        ("☁ 同期フォルダへ今すぐ写す", "mirror_now", "", Value::Null),
    ];
    for (label, t, k, val) in fixed {
        let mut msg = json!({ "t": t });
        if !k.is_empty() {
            msg[k] = val;
        }
        v.push(json!({ "label": label, "msg": msg }));
    }
    v
}

pub(crate) fn aggregate_load_progress<'a>(iter: impl Iterator<Item = &'a watch::LoadProgress>) -> Option<watch::LoadProgress> {
    let mut active_any = false;
    let mut sum_done = 0u32;
    let mut sum_total = 0u32;
    let mut sum_active = 0u32;
    let mut max_longest = 0u32;
    let mut min_idle_active = u32::MAX;
    let mut sum_loaded_kb = 0u32;
    let mut sum_expected_kb = 0u32;
    let mut max_seq = 0u32;
    let mut any = false;
    for p in iter {
        any = true;
        sum_done = sum_done.saturating_add(p.done);
        sum_total = sum_total.saturating_add(p.total);
        sum_active = sum_active.saturating_add(p.active);
        max_longest = max_longest.max(p.longest_secs);
        sum_loaded_kb = sum_loaded_kb.saturating_add(p.loaded_kb);
        sum_expected_kb = sum_expected_kb.saturating_add(p.expected_kb);
        max_seq = max_seq.wrapping_add(p.seq);
        if p.active > 0 {
            active_any = true;
            min_idle_active = min_idle_active.min(p.idle_secs);
        }
    }
    if !any {
        return None;
    }
    Some(watch::LoadProgress {
        done: sum_done,
        total: sum_total.max(sum_done),
        active: sum_active,
        longest_secs: max_longest,
        idle_secs: if active_any { min_idle_active } else { 0 },
        loaded_kb: sum_loaded_kb,
        expected_kb: sum_expected_kb,
        finished_ms: if active_any { 0 } else { 1 },
        seq: max_seq,
    })
}

pub(crate) fn refresh_loading_hud(
    main_hwnd: isize,
    view_mode: ViewMode,
    sessions: &[Session],
    loads: &HashMap<usize, watch::LoadProgress>,
    settings: &config::Settings,
    hidden: bool,
) {
    if hidden || !settings.show_loading_gauge {
        native_host::loading_hud_hide();
        return;
    }
    if let Some(dw) = window_detach::foreground_win().and_then(window_detach::info) {
        if dw.visible && !dw.minimized {
            native_host::loading_hud(dw.hwnd, loads.get(&dw.active).copied());
            return;
        }
    }
    match view_mode {
        ViewMode::Launcher => native_host::loading_hud_hide(),
        ViewMode::Single(sid) => native_host::loading_hud(main_hwnd, loads.get(&sid).copied()),
        ViewMode::MultiView => {
            let agg = aggregate_load_progress(
                sessions
                    .iter()
                    .filter(|s| !window_detach::is_shown(s.sid))
                    .filter_map(|s| loads.get(&s.sid)),
            );
            native_host::loading_hud(main_hwnd, agg);
        }
    }
}
