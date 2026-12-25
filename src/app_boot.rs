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
    migrate_old_dir(&base.join("PlayCockpit"), &dir)
}

/// 旧フォルダの中身を新しいフォルダへ写し、使うフォルダを返す。
/// 仮フォルダへ全部写せたときだけ新しい名前に切り替える。1 つでも写せなければ仮フォルダを消して
/// 旧フォルダをそのまま使い、次の起動でやり直す（旧版を起動したままでも設定やログインが欠けないように）
fn migrate_old_dir(old: &std::path::Path, new: &std::path::Path) -> PathBuf {
    if new.exists() || !old.is_dir() {
        return new.to_path_buf();
    }
    let tmp = new.with_extension(format!("migrating-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    if copy_dir(old, &tmp).is_ok() && std::fs::rename(&tmp, new).is_ok() {
        return new.to_path_buf();
    }
    let _ = std::fs::remove_dir_all(&tmp);
    // 同時に起動した別のウィンドウが先に切り替えた場合は、そちらを使う
    if new.exists() {
        new.to_path_buf()
    } else {
        old.to_path_buf()
    }
}

fn copy_dir(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

pub(crate) fn browser_args(normal: bool, s: &config::Settings, vram_budget_mb: u64, any_game_keeps_bg: bool, any_fast_cors: bool) -> String {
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
        // ボタンの反応を速くする（fast_cors）が ON のときは、ゲームの iframe を外枠と同じプロセスで動かす。
        // WebView2 からは別プロセスの iframe の通信を横取りできないため（docs/POLICY.md に開示）
        if any_fast_cors {
            disable.push("IsolateOrigins");
            disable.push("site-per-process");
            // 外枠のページで先につないだ接続を、ゲームの枠でも使う（枠ごとにつなぎ直すと 1 回 約 0.12 秒かかる。docs/POLICY.md に開示）
            disable.push("PartitionConnectionsByNetworkIsolationKey");
            disable.push("SplitHostCacheByNetworkIsolationKey");
        }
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
        if any_fast_cors {
            out.push_str(" --disable-site-isolation-trials");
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
        // #02：--media-cache-size は Chromium 78 で無くなったので渡さない（キャッシュの上限は --disk-cache-size だけ）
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

#[cfg(test)]
mod migrate_tests {
    use super::{browser_args, config, migrate_old_dir};

    fn tmp_base(tag: &str) -> std::path::PathBuf {
        let b = std::env::temp_dir().join(format!("bgl_migrate_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&b);
        std::fs::create_dir_all(&b).unwrap();
        b
    }

    #[test]
    fn copies_everything_then_switches() {
        let b = tmp_base("ok");
        let old = b.join("PlayCockpit");
        std::fs::create_dir_all(old.join("WebView2").join("Default")).unwrap();
        std::fs::write(old.join("settings.json"), "{}").unwrap();
        std::fs::write(old.join("WebView2").join("Default").join("Cookies"), "c").unwrap();
        let new = b.join("BrowserGameLauncher");
        assert_eq!(migrate_old_dir(&old, &new), new);
        assert_eq!(std::fs::read_to_string(new.join("settings.json")).unwrap(), "{}");
        assert!(new.join("WebView2").join("Default").join("Cookies").exists());
        assert!(old.join("settings.json").exists(), "旧フォルダは残す");
        let leftovers = std::fs::read_dir(&b).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains("migrating")).count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn keeps_existing_new_dir() {
        let b = tmp_base("exists");
        let old = b.join("PlayCockpit");
        let new = b.join("BrowserGameLauncher");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("settings.json"), "old").unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("settings.json"), "new").unwrap();
        assert_eq!(migrate_old_dir(&old, &new), new);
        assert_eq!(std::fs::read_to_string(new.join("settings.json")).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn no_old_dir_uses_new() {
        let b = tmp_base("none");
        let new = b.join("BrowserGameLauncher");
        assert_eq!(migrate_old_dir(&b.join("PlayCockpit"), &new), new);
        assert!(!new.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// Site Isolation と接続の仕切りを切るのは「ボタンの反応を速くする」が ON のときだけ（docs/POLICY.md）
    #[test]
    fn site_isolation_off_only_with_fast_cors() {
        let mut s = config::Settings::default();
        for split in [true, false] {
            s.split_renderer = split;
            let off = browser_args(false, &s, 1024, false, false);
            assert!(!off.contains("--disable-site-isolation-trials") && !off.contains("IsolateOrigins"), "{off}");
            assert!(!off.contains("PartitionConnectionsByNetworkIsolationKey") && !off.contains("SplitHostCacheByNetworkIsolationKey"), "{off}");
            let on = browser_args(false, &s, 1024, false, true);
            assert!(on.contains("--disable-site-isolation-trials") && on.contains("IsolateOrigins"), "{on}");
            assert!(on.contains("PartitionConnectionsByNetworkIsolationKey") && on.contains("SplitHostCacheByNetworkIsolationKey"), "{on}");
        }
    }
}
