//! 音量・消音・FPS の計算（main.rs から移したもの。中身は変えていない）

#[allow(unused_imports)]
use super::*;

/// 全体音量の WASAPI 側。アプリ内部モードでは自分の音声セッションを 100% に戻すだけ
/// （以前の版が下げた値を Windows が覚えていて、他アプリの WebView2 に残っているのを直す）
pub(crate) fn spawn_volume_apply(vol_pct: u8, delay_ms: u64, internal: bool) {
    if !internal && vol_pct >= 100 {
        return;
    }
    let vol = if internal { 1.0 } else { (vol_pct as f32) / 100.0 };
    std::thread::spawn(move || {
        if delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        winutil::set_tree_volume(&non_iso_tree_pids(), vol);
    });
}

/// 使う人が自分で消した音（F4・--mute・ボスキー）。録画中のゲームでも止め、録画にも入れない
pub(crate) fn user_muted(settings: &config::Settings, boss_hidden: bool) -> bool {
    boss_hidden || settings.muted || features::idle::start_muted()
}

/// メインの録画機がどの音を録っているか
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RecAudio {
    Off,
    Game(usize),
    /// 窓まるごと（全体管理ビューの録画）
    WholeWindow,
    /// PC 版ゲーム（このアプリの消音とは関係がない）
    PcGame,
}

impl RecAudio {
    /// `full_inset` は窓まるごとの録画のときだけ 0 以上（REC_FULL_INSET）
    pub(crate) fn of(is_recording: bool, replay_active: bool, target: Option<usize>, full_inset: i32) -> Self {
        match target {
            Some(sid) if is_recording || replay_active => RecAudio::Game(sid),
            None if is_recording && full_inset >= 0 => RecAudio::WholeWindow,
            None if is_recording => RecAudio::PcGame,
            _ => RecAudio::Off,
        }
    }

    pub(crate) fn covers(self, sid: usize) -> bool {
        self == RecAudio::Game(sid)
    }

    /// 録画ファイルの音を無音にするか。自動の消音（裏に回ったときなど）では無音にしない
    pub(crate) fn file_muted(self, user_mute: bool, tile_muted: impl Fn(usize) -> bool) -> bool {
        match self {
            RecAudio::PcGame => false,
            RecAudio::Game(sid) => user_mute || tile_muted(sid),
            _ => user_mute,
        }
    }
}

/// ページへ送る FPS 上限：放置省電力中は落とす（録画中・音が鳴っているゲームはそのまま）
pub(crate) fn page_fps(settings: &config::Settings, s: Option<&Session>, base: u32, rec_target: Option<usize>, rec_on: bool) -> u32 {
    let Some(s) = s else { return base };
    // 改善案：バッテリー駆動の間は 30 まで（録画中のゲームは除く）
    let base = if settings.v08.idle.battery_saver && features::idle::on_battery() && !(rec_on && rec_target == Some(s.sid)) {
        features::idle::battery_fps(base)
    } else {
        base
    };
    if !features::idle::is_active() {
        return base;
    }
    let protected = (rec_on && rec_target == Some(s.sid)) || memory_opt::is_protected(s.sid);
    let playing = s.core.as_ref().and_then(features::alerts::is_playing_audio).unwrap_or(false);
    features::idle::idle_fps_for(base, &settings.v08.idle, true, protected, playing)
}

/// v1.6.0（①）音を鳴らしているゲーム（sid + 1。0 = なし）
pub(crate) static ACTIVE_AUDIO: AtomicUsize = AtomicUsize::new(0);

/// v1.6.0（①）選んでいないゲームを下げる倍率（ダッキングが OFF・選んでいるゲームは 1.0）
pub(crate) fn duck_gain(settings: &config::Settings, sid: usize) -> f64 {
    if !settings.mute_inactive_games || settings.duck_inactive_pct == 0 {
        return 1.0;
    }
    let a = ACTIVE_AUDIO.load(Ordering::Relaxed);
    if a == 0 || a == sid + 1 {
        1.0
    } else {
        settings.duck_inactive_pct as f64 / 100.0
    }
}

/// ページへ送るゲーム別音量：ユーザーの音量 × オートノーマライザーの補正（下げるだけ）
pub(crate) fn page_vol(settings: &config::Settings, s: &Session) -> f64 {
    // 専用環境のゲームは Windows のセッション音量（iso_vol）で下げるので、ページは 1.0（二重に下げない）
    if s.audio_root.is_some() {
        return 1.0;
    }
    // アプリ内部モード：全体音量 × ゲーム別音量 × 自動補正（OS の音量ミキサーには触れない）
    let master = if settings.master_volume_internal { settings.volume as f64 / 100.0 } else { 1.0 };
    master * (s.volume as f64) / 100.0 * features::normalizer::shared_gain(s.sid, settings.v08.audio_normalizer_enabled) as f64 * duck_gain(settings, s.sid)
}

/// 表に出ていないゲームも含めて、変わった音量だけをページへ送る。
/// 画面の設定（sync_display）は表のゲームにしか送らないので、これが無いと全体音量やミキサーの変更が裏のゲームに届かない
pub(crate) fn sync_page_volumes(sessions: &[Session], settings: &config::Settings) {
    for s in sessions {
        let v = page_vol(settings, s);
        if s.last_page_vol.get() != v {
            crate::session::push_perf(&s.webview, &json!({ "session_vol": v }).to_string());
            s.last_page_vol.set(v);
        }
    }
}

/// 専用環境のゲームの Windows セッション音量：全体音量 × ゲーム別音量 × 自動補正
///（全体音量を OS 側で当てるモードでも、専用環境はまとめて当てる処理から外しているのでここで掛ける）
pub(crate) fn iso_vol(settings: &config::Settings, s: &Session) -> f32 {
    let master = settings.volume as f64 / 100.0;
    (master * (s.volume as f64) / 100.0 * features::normalizer::shared_gain(s.sid, settings.v08.audio_normalizer_enabled) as f64 * duck_gain(settings, s.sid)) as f32
}

/// 自分と WebView2 のプロセスのうち、専用環境でないもの（全体音量をまとめて当てる相手）。
/// 専用環境のゲームはゲーム別の音量を Windows 側で持つので、全体音量でまとめて上書きしない
pub(crate) fn non_iso_tree_pids() -> Vec<u32> {
    let iso = audio_identity::isolated_pids();
    mem::process_tree_pids().into_iter().filter(|p| !iso.contains(p)).collect()
}

pub(crate) fn sync_iso_volumes(sessions: &[Session], settings: &config::Settings) {
    for s in sessions {
        if let Some(root) = s.audio_root {
            // F4（全体の消音）も Windows 側の消音に出す（sndvol で消音の表示になる）
            audio_identity::set_root_volume(root, iso_vol(settings, s), s.muted || settings.muted);
        }
    }
}

/// 音量ミキサーの中身（全体・ゲーム別・自動補正）
pub(crate) fn mixer_json(sessions: &[Session], settings: &config::Settings) -> Value {
    let norm = settings.v08.audio_normalizer_enabled;
    json!({
        "volume": settings.volume,
        "muted": settings.muted,
        "mute_inactive_games": settings.mute_inactive_games,
        "tile_watch": settings.tile_watch,
        "normalizer": norm,
        "games": sessions.iter().map(|s| json!({
            "sid": s.sid,
            "name": s.label(),
            "volume": s.volume,
            "muted": s.muted,
            "gain": features::normalizer::shared_gain(s.sid, norm),
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_follows_only_the_players_own_mute() {
        let game = RecAudio::of(true, false, Some(3), -1);
        assert_eq!(game, RecAudio::Game(3));
        assert!(game.covers(3) && !game.covers(4));
        assert!(!game.file_muted(false, |_| false));
        assert!(game.file_muted(true, |_| false), "F4 の消音は録画も無音");
        assert!(game.file_muted(false, |s| s == 3), "録っているゲームのタイルの消音");
        assert!(!game.file_muted(false, |s| s == 4), "ほかのゲームの消音は関係ない");
        // リプレイ待機だけでも同じ扱い
        assert_eq!(RecAudio::of(false, true, Some(3), -1), RecAudio::Game(3));
        assert_eq!(RecAudio::of(false, false, Some(3), -1), RecAudio::Off);
    }

    #[test]
    fn pc_game_recording_is_never_silenced() {
        assert_eq!(RecAudio::of(true, false, None, 0), RecAudio::WholeWindow);
        let pc = RecAudio::of(true, false, None, -1);
        assert_eq!(pc, RecAudio::PcGame);
        assert!(!pc.file_muted(true, |_| true));
        assert!(RecAudio::WholeWindow.file_muted(true, |_| false));
    }
}
