//! 起動オプション・ブラウザの引数・ログの見張り（main.rs から移したもの。中身は変えていない）

#[allow(unused_imports)]
use super::*;

pub(crate) fn options() -> Options {
    let args: Vec<String> = std::env::args().collect();
    let runtime_override = if args.iter().any(|a| a == "--runtime") {
        Some(true)
    } else if args.iter().any(|a| a == "--no-runtime") {
        Some(false)
    } else {
        None
    };
    Options {
        normal: args.iter().any(|a| a == "--normal"),
        block_ads: !args.iter().any(|a| a == "--no-block"),
        auto_reload: args
            .iter()
            .find_map(|a| a.strip_prefix("--auto-reload="))
            .and_then(|s| s.parse::<u64>().ok())
            .map(|s| s.max(watch::STALL.as_secs())),
        runtime_override,
        no_watch_override: args.iter().any(|a| a == "--no-watch"),
        boost: !args.iter().any(|a| a == "--no-boost"),
        child: args.iter().any(|a| a == "--child"),
        direct_game: args.iter().find_map(|a| a.strip_prefix("--game=").map(|s| s.to_string())),
        pc_game: args
            .iter()
            .find_map(|a| a.strip_prefix("--pc-game="))
            .map(|s| s.trim().trim_matches('"').to_string())
            .filter(|s| !s.is_empty()),
        profile: args
            .iter()
            .find_map(|a| a.strip_prefix("--profile="))
            .and_then(config::sanitize_profile_name),
        workspace: args
            .iter()
            .find_map(|a| a.strip_prefix("--workspace="))
            .map(|s| s.trim().trim_matches('"').chars().take(60).collect::<String>())
            .filter(|s| !s.is_empty()),
        mute: args.iter().any(|a| a == "--mute"),
        minimized: args.iter().any(|a| a == "--minimized"),
    }
}

pub(crate) fn app_dir() -> PathBuf {
    // v1.5.0（D-03）ポータブル：exe と同じ場所に portable.flag があれば、その横の data フォルダにすべて置く
    if let Some(d) = winutil::portable_dir() {
        return d;
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("BrowserGameLauncher");
    // 名前を変えた版（旧 PlayCockpit）のフォルダを一度だけ写す。旧フォルダは消さない（ログイン情報・設定をそのまま使えるように）
    migrate_old_dir(&base.join("PlayCockpit"), &dir);
    dir
}

/// 旧フォルダの中身を新しいフォルダへ写す。新しいフォルダが既にあるときは何もしない
fn migrate_old_dir(old: &std::path::Path, new: &std::path::Path) {
    if new.exists() || !old.exists() {
        return;
    }
    let _ = copy_dir(old, new);
}

fn copy_dir(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            let _ = copy_dir(&entry.path(), &to);
        } else {
            // 使われているファイル（開いたままのログなど）は飛ばして、残りを写す
            let _ = std::fs::copy(entry.path(), &to);
        }
    }
    Ok(())
}

pub(crate) fn browser_args(normal: bool, s: &config::Settings, vram_budget_mb: u64, any_game_keeps_bg: bool) -> String {
    // --normal（比較用）は v0.6.0 までと同じ引数のままにする
    // v1.1.0：別の窓の裏に隠れても止めない（Windows の隠蔽判定でのスロットリングを常に切る・既定 ON）
    let keep_occluded = normal
        || s.bs_disable_occlusion
        || memory_opt::webview_flags::keep_occluded_unthrottled(s.keep_bg_active, any_game_keeps_bg);
    let mut disable: Vec<&str> = DISABLE_BG_FEATURES
        .iter()
        .copied()
        // 裏で放置周回させるゲームが無いときは、Chromium 標準の「隠れた窓を休ませる」を活かす（施策4）
        .filter(|f| keep_occluded || *f != "CalculateNativeWinOcclusion")
        .collect();
    let extra = if normal { Vec::new() } else { memory_opt::webview_flags::extra_disabled_features(&s.memory_opt) };
    for f in extra {
        if !disable.contains(&f) {
            disable.push(f);
        }
    }
    let mut enable_feats: Vec<&str> = Vec::new();
    let mut args = if normal {
        format!("--disable-features={} {BG_UNTHROTTLE_ARGS}", disable.join(","))
    } else {
        if !s.split_services {
            disable.push("AudioServiceOutOfProcess");
            enable_feats.push("NetworkServiceInProcess2");
        }
        let mut out = format!("--disable-features={}", disable.join(","));
        if !enable_feats.is_empty() {
            out.push_str(&format!(" --enable-features={}", enable_feats.join(",")));
        }
        if s.split_renderer {
            out.push_str(" --process-per-tab");
        }
        out.push(' ');
        out.push_str(BG_UNTHROTTLE_ARGS);
        out
    };
    if keep_occluded {
        args.push_str(" --disable-backgrounding-occluded-windows");
    }
    if !normal {
        if let Some(js) = memory_opt::webview_flags::js_flags_arg(&s.memory_opt) {
            args.push(' ');
            args.push_str(&js);
        }
    }
    if !normal && s.gpu_vram_offload {
        // AMD Windows 環境でのマルチ動画再生時に DXGI swapchain ストールを招く zero-copy は使わず、
        // 安全な GPU ラスタライズ + D3D11 ANGLE + 動画デコード + VRAM 予算拡張のみ適用する
        args.push_str(&format!(
            " --enable-gpu-rasterization --enable-accelerated-2d-canvas \
             --enable-accelerated-video-decode --ignore-gpu-blocklist --use-angle=d3d11 \
             --force_high_performance_gpu --force-gpu-mem-available-mb={vram_budget_mb}"
        ));
    }
    if !normal {
        // v1.1.0：音声・動画のキャッシュ（OP 動画・ボイスの読み直しを減らす）／HTTP/3／zero-copy（AMD の複数動画で止まる報告があるので既定 OFF）
        if s.bs_media_cache_mb > 0 {
            args.push_str(&format!(" --media-cache-size={}", s.bs_media_cache_mb as u64 * 1024 * 1024));
        }
        if s.bs_quic {
            args.push_str(" --enable-quic");
        }
        if s.bs_zero_copy {
            args.push_str(" --enable-zero-copy");
        }
    }
    // 調べ用：PLAY_COCKPIT_EXTRA_ARGS の起動引数を足す（--log-net-log など。普段は使わない）
    if let Ok(x) = std::env::var("PLAY_COCKPIT_EXTRA_ARGS") {
        args.push(' ');
        args.push_str(&x);
    }
    if let Ok(port) = std::env::var("PLAY_COCKPIT_DEBUG_PORT") {
        if port.parse::<u16>().is_ok() {
            args.push_str(&format!(
                " --remote-debugging-port={port} --remote-debugging-address=127.0.0.1"
            ));
        }
    }
    args
}

pub(crate) fn should_replace_title(cur: &str, id: &str, host: &str) -> bool {
    let t = cur.trim();
    t.is_empty() || t == id || t == host || config::is_placeholder_title(t) || config::looks_verbose_title(t)
}

pub(crate) fn spawn_watch_worker(log_dir: PathBuf, proxy: EventLoopProxy<UserEvent>) -> Sender<WatchCmd> {
    let (tx, rx): (Sender<WatchCmd>, Receiver<WatchCmd>) = mpsc::channel();
    std::thread::spawn(move || {
        let mut watch = watch::MultiWatch::new(log_dir);
        let mut last_tick = Instant::now();
        let mut last_load_push = Instant::now();
        let mut last_stalls: HashMap<usize, watch::Stall> = HashMap::new();
        let mut last_loads: HashMap<usize, watch::LoadProgress> = HashMap::new();
        loop {
            let fast = watch.has_active_load() || !last_loads.is_empty();
            let step = if fast { Duration::from_millis(120) } else { Duration::from_secs(1) };
            let wait = step.min(Duration::from_secs(1).saturating_sub(last_tick.elapsed()));
            match rx.recv_timeout(wait) {
                Ok(cmd) => match cmd {
                    WatchCmd::Cdp(sid, method, json_str) => {
                        if let Ok(v) = serde_json::from_str::<Value>(&json_str) {
                            watch.on_cdp(sid, method, &v);
                        }
                    }
                    WatchCmd::Navigated(sid, url) => {
                        watch.on_navigated(sid, &url);
                        if last_stalls.remove(&sid).is_some() {
                            let _ = proxy.send_event(UserEvent::Stalls(last_stalls.clone()));
                        }
                        if last_loads.remove(&sid).is_some() {
                            let _ = proxy.send_event(UserEvent::LoadProgress(last_loads.clone()));
                        }
                    }
                    WatchCmd::RemoveSession(sid) => {
                        watch.remove_session(sid);
                        if last_stalls.remove(&sid).is_some() {
                            let _ = proxy.send_event(UserEvent::Stalls(last_stalls.clone()));
                        }
                        if last_loads.remove(&sid).is_some() {
                            let _ = proxy.send_event(UserEvent::LoadProgress(last_loads.clone()));
                        }
                    }
                    WatchCmd::NoteCpu(top) => watch.note_cpu(top),
                    WatchCmd::Write(ev, v) => watch.write(ev, v),
                    WatchCmd::Reload { sid, by, usage } => {
                        watch.reload(sid, &by, usage);
                        if last_stalls.remove(&sid).is_some() {
                            let _ = proxy.send_event(UserEvent::Stalls(last_stalls.clone()));
                        }
                        if last_loads.remove(&sid).is_some() {
                            let _ = proxy.send_event(UserEvent::LoadProgress(last_loads.clone()));
                        }
                    }
                    WatchCmd::LagMark { sid, usage } => watch.lag_mark(sid, usage),
                    WatchCmd::UsageLog(v) => watch.usage_log(v),
                    WatchCmd::Exit(usage) => {
                        watch.write("exit", usage);
                        break;
                    }
                },
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if watch.has_active_load() || !last_loads.is_empty() {
                if last_load_push.elapsed() >= Duration::from_millis(100) {
                    last_load_push = Instant::now();
                    let lp = watch.load_progress();
                    if lp != last_loads {
                        last_loads = lp.clone();
                        let _ = proxy.send_event(UserEvent::LoadProgress(lp));
                    }
                }
            } else {
                last_load_push = Instant::now();
            }
            if last_tick.elapsed() >= Duration::from_secs(1) {
                last_tick = Instant::now();
                let st = watch.tick();
                if st != last_stalls {
                    last_stalls = st.clone();
                    let _ = proxy.send_event(UserEvent::Stalls(st));
                }
            }
        }
    });
    tx
}
