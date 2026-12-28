#![windows_subsystem = "windows"]
#![recursion_limit = "512"]
// 窓まわりの関数は引数が多く、COM の型は長いので、この 4 つはまとめて許す（直すと読みにくくなる）
#![allow(clippy::too_many_arguments, clippy::type_complexity, clippy::field_reassign_with_default, clippy::large_enum_variant)]

#[allow(unused_imports)]
use crate::ssort::SSort;
#[macro_use]
mod jsonm;
mod adblock;
mod adblock_rules;
mod ssort;
mod i18n;
mod audio_identity;
mod aspect;
mod auth;
mod bg_worker;
mod codec;
mod crash_dumps;
mod config;
mod discord;
mod features;
mod freeze_guard;
mod icon_fetch;
mod mem;
mod memory_opt;
mod native_host;
mod native_ui;
mod recorder;
mod runtime_opt;
mod session;
mod shots;
mod shader_chain;
mod shared_save;
mod sidekit;
mod timer;
mod upscale;
mod watch;
mod window_detach;
mod bench_log;
mod config_store;
mod winutil;
#[cfg(test)]
mod test_util;
mod app_layout;
mod app_audio;
mod app_notify;
mod app_boot;
#[allow(unused_imports)]
use {app_layout::*, app_audio::*, app_notify::*, app_boot::*};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::WindowExtWindows;
use tao::window::{Fullscreen, Window, WindowBuilder};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2Environment, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
};
use wry::{WebContext, WebView};

use session::{
    calc_multiview_tiles, cdp_call, cdp_clip_frame, cdp_shot,
    clear_dmm_shell_cache, full_bounds, nav_back, nav_forward,
    purge_webview_memory, rect_size, set_webview_focus_emulation, set_webview_memory_low,
    set_webview_muted, spawn_session_webview, HotkeyAction, MultiViewLayout, Session, TileRect,
    UserEvent, ViewMode, WatchCmd, WebViewId, VK_F1, VK_F12,
};

static LAST_DPI_MILLI: AtomicU64 = AtomicU64::new(1000);
static APP_BOOT: OnceLock<Instant> = OnceLock::new();
static FKEY_HELD: AtomicU16 = AtomicU16::new(0);
static LAST_FKEY_MS: [AtomicU64; 12] = [
    AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0),
    AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0),
    AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0),
];

static LAST_COMBO_MS: [AtomicU64; 5] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

fn try_accept_combo(idx: usize) -> bool {
    let t = APP_BOOT.get_or_init(Instant::now).elapsed().as_millis() as u64 + 500;
    let last = LAST_COMBO_MS[idx].load(Ordering::SeqCst);
    if t.saturating_sub(last) < 250 {
        return false;
    }
    LAST_COMBO_MS[idx].store(t, Ordering::SeqCst);
    true
}

fn game_only_js() -> &'static str {
    static JS: OnceLock<String> = OnceLock::new();
    static JS_EN: OnceLock<String> = OnceLock::new();
    let ja = JS.get_or_init(|| codec::asset_str(codec::ASSET_GAME_ONLY_JS));
    if i18n::is_en() {
        JS_EN.get_or_init(|| i18n::tr_js(ja))
    } else {
        ja
    }
}

const HELP_BAR_H: f64 = 40.0;
const HELP_BAR_MIN_H: f64 = 18.0;
const AUTO_RELOAD_GAP: Duration = Duration::from_secs(120);

const DISABLE_BG_FEATURES: &[&str] = &[
    "msWebOOUI",
    "msPdfOOUI",
    "msSmartScreenProtection",
    "CalculateNativeWinOcclusion",
    "UseEcoQoSForBackgroundProcess",
    "IntensiveWakeUpThrottling",
    "QuickIntensiveWakeUpThrottlingAfterLoading",
    "ThrottleDisplayNoneAndVisibilityHiddenCrossOriginIframes",
    "LowPriorityIframes",
    "AllowAggressiveThrottlingWithAudioPlayback",
    "MemorySaverModeRenderProcess",
    "OptInMemorySaver",
    "FreezeWhileKeepActive",
];

const BG_UNTHROTTLE_ARGS: &str = concat!(
    "--disk-cache-size=2147483647 ",
    "--disable-background-timer-throttling ",
    "--disable-renderer-backgrounding ",
    "--disable-background-media-suspend ",
    "--disable-ipc-flooding-protection ",
    "--disable-hang-monitor ",
    "--autoplay-policy=no-user-gesture-required",
);

fn bar_height(show_keybar: bool) -> f64 {
    if show_keybar { HELP_BAR_H } else { HELP_BAR_MIN_H }
}

fn now_ms() -> u64 {
    APP_BOOT.get_or_init(Instant::now).elapsed().as_millis() as u64 + 500
}

fn fkey_edge(vk: u32, down: bool) -> bool {
    if !(VK_F1..=VK_F12).contains(&vk) {
        return false;
    }
    let idx = (vk - VK_F1) as usize;
    let bit = 1u16 << idx;
    if !down {
        FKEY_HELD.fetch_and(!bit, Ordering::SeqCst);
        return false;
    }
    let prev_held = FKEY_HELD.fetch_or(bit, Ordering::SeqCst);
    if (prev_held & bit) != 0 {
        return false;
    }
    let t = now_ms();
    let last = LAST_FKEY_MS[idx].load(Ordering::SeqCst);
    if t.saturating_sub(last) < 180 {
        return false;
    }
    LAST_FKEY_MS[idx].store(t, Ordering::SeqCst);
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BootFlags {
    bs: (bool, bool, bool, u32),
    split_services: bool,
    split_renderer: bool,
    any_fast_cors: bool,
    no_cdp_watch: bool,
    runtime_log: bool,
    gpu_vram_offload: bool,
    v8_heap_mb: u32,
    disable_spare_renderer: bool,
}

impl BootFlags {
    fn of(s: &config::Settings, any_fast_cors: bool) -> Self {
        BootFlags {
            bs: (s.bs_disable_occlusion, s.bs_quic, s.bs_zero_copy, s.bs_media_cache_mb),
            split_services: s.split_services,
            split_renderer: s.split_renderer,
            any_fast_cors,
            no_cdp_watch: s.no_cdp_watch,
            runtime_log: s.runtime_log,
            gpu_vram_offload: s.gpu_vram_offload,
            v8_heap_mb: memory_opt::config::clamp_v8_heap_mb(s.memory_opt.v8_max_old_space_mb as u64),
            disable_spare_renderer: s.memory_opt.disable_spare_renderer,
        }
    }
}

static PC_UPSCALE_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
/// 全画面録画で切り落とす下のキーバーの高さ（物理 px）。-1 = 全画面録画をしていない
static REC_FULL_INSET: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

struct Options {
    normal: bool,
    auto_reload: Option<u64>,
    runtime_override: Option<bool>,
    no_watch_override: bool,
    boost: bool,
    child: bool,
    direct_game: Option<String>,
    pc_game: Option<String>,
    profile: Option<String>,
    /// v1.5.0（D-02）--workspace=名前：起動したらそのワークスペースを開く
    workspace: Option<String>,
    /// --mute：消音で始める（F4 で解除。設定には残さない）
    mute: bool,
    /// --minimized：最小化（トレイに隠す設定ならトレイ）で始める
    minimized: bool,
}

fn main() -> wry::Result<()> {
    let opt = options();
    let dir = app_dir();
    // #58 --bench のときだけ起動の速さを残す（付けないときは何もしない）
    bench_log::init("browser-game-launcher", env!("CARGO_PKG_VERSION"), &std::env::args().collect::<Vec<_>>(), &dir);
    let profile_name = opt.profile.clone();
    let (webview_dir, auth_path) = if let Some(ref p) = profile_name {
        let pdir = dir.join("profiles").join(p);
        (pdir.join("WebView2"), pdir.join("cookies.dpapi"))
    } else {
        (dir.join("WebView2"), auth::shared_auth_path())
    };
    let log_dir = dir.join("logs");
    winutil::install_crash_log(&log_dir);
    // 音量ミキサー（EarTrumpet / sndvol）に「Microsoft Edge WebView2」ではなくこのアプリの名前とアイコンで出す
    audio_identity::start();
    // v1.3.0 #6：ファイルの書き込みを UI スレッドから外す
    bg_worker::start();
    let shot_dir = dir.join("shots");
    let clip_dir = dir.join("clips");

    if !opt.child {
        let clean_dir = log_dir.clone();
        std::thread::spawn(move || {
            let _ = watch::cleanup_old_logs(&clean_dir, 90);
        });
    }

    // v1.5.0（F-11）初回起動：settings.json がまだ無い
    let first_run = !dir.join("settings.json").exists();
    let mut settings = config::Settings::load(&dir);
    i18n::apply_setting(&settings.lang);
    // 広告・計測ブロック：--no-block は起動時に決まる。DMM 自社の分は F9 の設定ですぐ切り替わる
    adblock::set_no_block_flag(std::env::args().any(|a| a == "--no-block"));
    adblock::set_dmm_block(settings.strip_outer_iframes);
    let mut first_run_msg: Option<String> = None;
    let mut cli_applied = false;
    features::idle::set_start_muted(opt.mute);
    if first_run && !opt.child {
        let gpu = upscale::detect_primary_gpu();
        let (mode, label) = runtime_opt::initial_gpu_mode(gpu.as_ref().map(|g| g.1));
        settings.gpu_upscale = mode.to_string();
        settings.save(&dir);
        first_run_msg = Some(format!(
            "PC に合わせて初期設定にしました：{label}{}。F9 の「画質・表示・音声」でいつでも変えられます",
            gpu.map(|(n, v)| format!("（{n}・VRAM {} GB）", (v + 512) / 1024)).unwrap_or_default()
        ));
    }
    let mut games = config::load_games(&dir);
    config::track_shared(&dir, &settings, &games);
    // 本体と別ウィンドウのうち、通知を出す 1 つ
    let mut duty = shared_save::Duty::default();
    let mut on_duty = duty.hold(&dir);
    let mut groups = config::load_groups(&dir);
    let mut pc_store = features::pc_games::PcStore::load(&dir);
    let mut pc_running: HashMap<String, features::pc_games::RunningPcGame> = HashMap::new();
    let mut pc_rec_id: Option<String> = None;
    let mut pc_upscale_id: Option<String> = None;
    let mut pc_dirty = false;
    let mut pc_save_tick: u32 = 0;
    let mut timers = timer::TimerStore::load(&dir);
    // v1.3.0 専ブラ機能（デイリー・スタミナ・周回）
    let mut kit = sidekit::KitData::load(&dir);
    features::marks::load(&dir);
    app_layout::apply_settings_everywhere(&settings, &games);
    features::fast_cors::set_dir(dir.clone(), &["millennium-war.net"]);
    // ゲーム画面の表示範囲（ページの点）。コントローラー・キー割り当てのクリック位置に使う
    let mut pad_rects: HashMap<usize, (f64, f64, f64, f64)> = HashMap::new();
    features::storage_rot::maybe_cleanup_async(&dir, &settings.recording.resolve_output_dirs(&dir).0, &settings.storage_rot);
    features::storage_rot::count_later(&dir, &settings.recording.resolve_output_dirs(&dir).0);
    if !opt.child {
        crash_dumps::prune_async(webview_dir.clone(), dir.join("udf_isolated"));
    }
    let mut kit_tick: u32 = 0;
    // 裏へ回ってからメモリを返し終えた専用環境（ブラウザープロセスの番号）
    let mut iso_trimmed: Vec<u32> = Vec::new();
    if settings.clear_cache_next_boot && !opt.child {
        winutil::clear_webview_cache(&webview_dir);
        settings.clear_cache_next_boot = false;
        settings.save(&dir);
    }
    if settings.clear_storage_next_boot && !opt.child && settings.clear_storage_profile == profile_name.as_deref().unwrap_or("") {
        winutil::clear_webview_storage(&webview_dir, &dir.join("udf_isolated"));
        settings.clear_storage_next_boot = false;
        settings.save(&dir);
    }

    let boot_flags = BootFlags::of(&settings, settings.any_fast_cors(&games));
    let effective_cdp = !opt.no_watch_override && !settings.no_cdp_watch;
    let effective_runtime = opt.runtime_override.unwrap_or(settings.runtime_log);
    let mut auto_reload_secs = opt.auto_reload.unwrap_or(settings.auto_reload_secs);
    let disabled_fkeys = Arc::new(AtomicU16::new(settings.disabled_fkeys));

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    // sndvol などで専用環境のゲームの音量・消音が変えられたら、アプリのつまみと消音ボタンへ戻す
    {
        let px = std::sync::Mutex::new(proxy.clone());
        audio_identity::on_external_change(move |root, vol, mute| {
            if let Ok(p) = px.lock() {
                let _ = p.send_event(UserEvent::Ipc {
                    from: WebViewId::Launcher,
                    body: json!({ "t": "iso_volume_ext", "root": root, "vol": vol, "mute": mute }).to_string(),
                });
            }
        });
    }

    let initial_entry: Option<config::GameEntry> = opt.direct_game.as_ref().and_then(|dg| {
        if let Some(parsed) = config::parse_any_game_input(dg, config::HOST_FANZA) {
            if let Some(found) = games.iter().find(|g| g.id == parsed.id && g.host == parsed.host).cloned() {
                return Some(found);
            }
            let (w, ht, ox) = if parsed.custom_url.is_empty() {
                config::known_game_metrics(&parsed.id)
            } else {
                (0, 0, 0)
            };
            let label = if parsed.custom_url.is_empty() { parsed.id.clone() } else { parsed.host.clone() };
            let mut e = config::GameEntry::new_basic(parsed.id, label, parsed.host, w, ht, ox);
            e.custom_url = parsed.custom_url;
            Some(e)
        } else {
            games.iter().find(|g| g.id.eq_ignore_ascii_case(dg)).cloned()
        }
    });

    let bh_init = bar_height(settings.show_keybar);
    let (init_w, init_h) = if opt.child {
        if let Some(g) = initial_entry.as_ref() {
            if let (Some(cw), Some(ch)) = (g.child_w, g.child_h) {
                (cw.clamp(480, 3840), ch.clamp(320, 2160))
            } else {
                let (gw, gh) = g.effective_size();
                let (ow, oh) = if settings.auto_optimal_res {
                    config::optimal_game_resolution(gw, gh, &settings.res_target, None)
                } else {
                    (gw, gh)
                };
                (ow, oh + bh_init.round() as u32)
            }
        } else {
            (config::DEFAULT_GAME_W, config::DEFAULT_GAME_H + bh_init.round() as u32)
        }
    } else {
        (
            settings.win_w.filter(|&w| (640..=3840).contains(&w)).unwrap_or(1280),
            settings.win_h.filter(|&h| (480..=2160).contains(&h)).unwrap_or(756),
        )
    };

    let window = WindowBuilder::new()
        .with_title("ブラゲランチャー")
        .with_inner_size(LogicalSize::new(init_w as f64, init_h as f64))
        .with_always_on_top(settings.always_on_top)
        .with_background_color(native_ui::theme::BG_RGBA8)
        .build(&event_loop)
        .expect("ウィンドウを作れませんでした");
    bench_log::mark("s1_window_created");

    let main_hwnd = window.hwnd();
    winutil::prepare_parent_window(main_hwnd);
    freeze_guard::wake::install(main_hwnd, proxy.clone());
    winutil::apply_window_opacity_and_passthrough(main_hwnd, settings.win_opacity, false);

    let child_stem = initial_entry.as_ref().map(|g| g.safe_icon_stem());
    if !opt.child && profile_name.is_none() {
        winutil::save_launcher_hwnd(&dir, main_hwnd);
    }
    if !opt.child {
        if let (Some(x), Some(y)) = (settings.win_x, settings.win_y) {
            if winutil::is_pos_on_screen(x, y, init_w as i32, init_h as i32) {
                window.set_outer_position(PhysicalPosition::new(x, y));
            }
        }
        if settings.win_maximized {
            window.set_maximized(true);
        }
    } else {
        if let Some(stem) = child_stem.as_deref() {
            winutil::save_child_hwnd(&dir, stem, main_hwnd);
        }
        let restored_pos = initial_entry
            .as_ref()
            .and_then(|g| match (g.child_x, g.child_y) {
                (Some(x), Some(y)) if winutil::is_pos_on_screen(x, y, init_w as i32, init_h as i32) => {
                    window.set_outer_position(PhysicalPosition::new(x, y));
                    Some(())
                }
                _ => None,
            })
            .is_some();
        let has_saved_size = initial_entry
            .as_ref()
            .map(|g| g.child_w.is_some() && g.child_h.is_some())
            .unwrap_or(false);
        if !restored_pos && !has_saved_size && settings.auto_optimal_res {
            let (gw, gh) = initial_entry
                .as_ref()
                .map(|g| g.effective_size())
                .unwrap_or((config::DEFAULT_GAME_W, config::DEFAULT_GAME_H));
            let _ = apply_optimal_window_size(&window, gw, gh, &settings, false);
        }
    }

    let gpu_info = upscale::detect_primary_gpu();
    let (gpu_name, gpu_vram_mb) = gpu_info.clone().unwrap_or_default();
    let vram_budget_mb = upscale::compute_vram_budget_mb(gpu_vram_mb);
    features::near_dns::prepare(&webview_dir);
    let mut web_context = WebContext::new(Some(webview_dir.clone()));
    // v1.0 8章③⑤：GPU プロセスを分けたゲームごとの WebView2 環境（ゲーム ID → 環境）
    let mut isolated_envs: HashMap<String, (WebContext, Option<ICoreWebView2Environment>)> = HashMap::new();
    let any_game_keeps_bg = games.iter().any(|g| g.keep_bg_active == Some(true));
    let args = browser_args(opt.normal, &settings, vram_budget_mb, any_game_keeps_bg, settings.any_fast_cors(&games));
    let watch_tx = spawn_watch_worker(log_dir.clone(), proxy.clone());

    let mut launcher_host: Option<winutil::ChildHost> = None;
    let mut launcher_wv: Option<native_host::LauncherUi> = None;
    let mut shared_env: Option<ICoreWebView2Environment> = None;
    if !opt.child {
        let phys = window.inner_size();
        let lhost = winutil::ChildHost::new(main_hwnd, phys.width, phys.height);
        lhost.show_active(phys.width, phys.height);
        // v1.0：ランチャーは Direct2D のネイティブ面。起動直後の WebView2 は 0 プロセス
        launcher_wv = Some(native_host::init(main_hwnd, lhost.0, proxy.clone()));
        native_host::set_loading_hud_pos(settings.loading_hud_pos);
        launcher_host = Some(lhost);
        // v1.3.0：前回サイドパネルを開いたまま終えていたら開き直す（中身は 2 秒ごとの見回りで入る）
        if settings.kit.panel_open {
            native_host::side_panel(true, settings.kit.panel_bounds, Value::Null);
        }
    }

    let mut sessions: Vec<Session> = Vec::new();
    let mut next_sid: usize = 1;
    let mut view_mode = ViewMode::Launcher;
    let mut focused_sid: Option<usize> = None;
    let mut last_single_sid: Option<usize> = None;
    let mut spotlight_sid: Option<usize> = None;

    if let Some(entry) = initial_entry {
        let url = entry.url();
        let sid = next_sid;
        next_sid += 1;
        let sess = spawn_session_webview(
            &window,
            &mut web_context,
            &mut shared_env,
            &args,
            &settings,
            &auth_path,
            sid,
            &url,
            Some(entry),
            &proxy,
            &watch_tx,
            disabled_fkeys.clone(),
            fkey_edge,
            bh_init,
            game_only_js(),
            effective_cdp,
            effective_runtime,
            settings.muted, &mut isolated_envs, &dir,
        )?;
        sessions.push(sess);
        view_mode = ViewMode::Single(sid);
        focused_sid = Some(sid);
        last_single_sid = Some(sid);
        let phys = window.inner_size();
        if let Some(lh) = launcher_host.as_ref() {
            lh.park_hidden(phys.width, phys.height);
        }
        if let Some(lwv) = launcher_wv.as_ref() {
            let _ = lwv.set_visible(false);
        }
    }

    if !opt.child && settings.auto_restore_last_session && sessions.is_empty() {
        if let Some(ws) = features::workspace::load_last_session(&dir).filter(|w| !w.all_games().is_empty()) {
            let _ = ws;
            let _ = proxy.send_event(UserEvent::Ipc {
                from: WebViewId::Launcher,
                body: json!({ "t": "restore_last_session", "lazy": settings.freeze_guard.lazy_restore }).to_string(),
            });
        }
    }
    if !opt.child && settings.check_updates {
        let upd_proxy = proxy.clone();
        std::thread::spawn(move || {
            if let Some((tag, url)) = icon_fetch::check_latest_github_release(env!("CARGO_PKG_VERSION")) {
                let _ = upd_proxy.send_event(UserEvent::UpdateAvailable { tag, url });
            }
        });
    }

    {
        let pad_proxy = proxy.clone();
        features::padmap::spawn(move |o| pad_proxy.send_event(UserEvent::Pad(o)).is_ok());
    }
    let key_proxy = proxy.clone();
    let df_poll = disabled_fkeys.clone();
    std::thread::spawn(move || {
        let mut prev_ctab = false;
        let mut prev_cstab = false;
        let mut prev_cm = false;
        let mut prev_sf5 = false;
        let mut prev_cf10 = false;
        let mut prev_sf10 = false;
        let mut prev_af10 = false;
        let mut prev_csf10 = false;
        let mut prev_aleft = false;
        let mut prev_aright = false;
        let mut prev_csb = false;
        let mut prev_cst = false;
        let mut prev_alt_digits = 0u16;
        let mut prev_csm = false;
        let mut prev_ck = false;
        let mut prev_csl = false;
        let mut prev_csx = false;
        let mut prev_csj = false;
        let mut prev_recent = false;
        let mut prev_next_still = false;
        let mut prev_summon = false;
        // v1.6.0（⑨）Alt を押し始めた時刻とルーペを出しているか
        let mut alt_since: Option<Instant> = None;
        let mut loupe_shown = false;
        loop {
            let (csb, cst) = winutil::poll_global_hotkeys();
            if csb && !prev_csb {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::BossKey));
            }
            if cst && !prev_cst {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::ToggleClickThrough));
            }
            prev_csb = csb;
            prev_cst = cst;

            let Some(poll) = winutil::poll_foreground_keys(main_hwnd, df_poll.load(Ordering::Relaxed)) else {
                if FKEY_HELD.load(Ordering::Relaxed) != 0 {
                    FKEY_HELD.store(0, Ordering::SeqCst);
                }
                prev_ctab = false;
                prev_cstab = false;
                prev_cm = false;
                prev_sf5 = false;
                prev_cf10 = false;
                prev_sf10 = false;
                prev_af10 = false;
                prev_csf10 = false;
                prev_aleft = false;
                prev_aright = false;
                prev_alt_digits = 0;
                alt_since = None;
                if loupe_shown {
                    loupe_shown = false;
                    let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::Loupe(false)));
                }
                std::thread::sleep(Duration::from_millis(120));
                continue;
            };
            let prev = FKEY_HELD.load(Ordering::SeqCst);
            let released = prev & !poll.fkeys;
            if released != 0 {
                FKEY_HELD.fetch_and(!released, Ordering::SeqCst);
            }
            for i in 0..12u32 {
                if (poll.fkeys & (1 << i)) != 0 {
                    let vk = VK_F1 + i;
                    if fkey_edge(vk, true) && key_proxy.send_event(UserEvent::Key(vk)).is_err() {
                        return;
                    }
                }
            }
            if poll.shift_f5 && !prev_sf5 {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::HardReload));
            }
            if poll.ctrl_f10 && !prev_cf10 {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::ToggleClipRec));
            }
            if poll.shift_f10 && !prev_sf10 {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::ToggleVideoRec));
            }
            if poll.alt_f10 && !prev_af10 {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::SaveReplay));
            }
            if poll.ctrl_shift_f10 && !prev_csf10 {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::ToggleReplayBuffer));
            }
            if poll.alt_left && !prev_aleft {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::NavBack));
            }
            if poll.alt_right && !prev_aright {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::NavForward));
            }
            if poll.ctrl_tab && !prev_ctab {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::CycleNext));
            }
            if poll.ctrl_shift_tab && !prev_cstab {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::CyclePrev));
            }
            if poll.ctrl_m && !prev_cm {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::ToggleMultiView));
            }
            if poll.ctrl_shift_m && !prev_csm {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::RedockAll));
            }
            prev_csm = poll.ctrl_shift_m;
            if poll.ctrl_k && !prev_ck {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::Palette));
            }
            if poll.ctrl_shift_l && !prev_csl {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::LapAdd));
            }
            if poll.ctrl_shift_x && !prev_csx {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::InputLock));
            }
            prev_csx = poll.ctrl_shift_x;
            if poll.ctrl_shift_j && !prev_csj {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::Mark));
            }
            prev_csj = poll.ctrl_shift_j;
            if poll.recent_game && !prev_recent {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::RecentGame));
            }
            prev_recent = poll.recent_game;
            if poll.next_still && !prev_next_still {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::NextStill));
            }
            prev_next_still = poll.next_still;
            if poll.summon && !prev_summon {
                let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::Summon));
            }
            prev_summon = poll.summon;
            // Alt だけを 0.4 秒押し続けたらルーペ、離したら消す（ほかのキーと一緒なら出さない）
            if poll.alt_only {
                let t0 = *alt_since.get_or_insert_with(Instant::now);
                if !loupe_shown && t0.elapsed() >= Duration::from_millis(400) {
                    loupe_shown = true;
                    let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::Loupe(true)));
                }
            } else {
                alt_since = None;
                if loupe_shown {
                    loupe_shown = false;
                    let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::Loupe(false)));
                }
            }
            prev_ck = poll.ctrl_k;
            prev_csl = poll.ctrl_shift_l;
            let new_digits = poll.alt_digits & !prev_alt_digits;
            for d in 0..9usize {
                if (new_digits & (1 << d)) != 0 {
                    let _ = key_proxy.send_event(UserEvent::Hotkey(HotkeyAction::JumpIndex(d)));
                }
            }
            prev_ctab = poll.ctrl_tab;
            prev_cstab = poll.ctrl_shift_tab;
            prev_cm = poll.ctrl_m;
            prev_sf5 = poll.shift_f5;
            prev_cf10 = poll.ctrl_f10;
            prev_sf10 = poll.shift_f10;
            prev_af10 = poll.alt_f10;
            prev_csf10 = poll.ctrl_shift_f10;
            prev_aleft = poll.alt_left;
            prev_aright = poll.alt_right;
            prev_alt_digits = poll.alt_digits;
            std::thread::sleep(Duration::from_millis(50));
        }
    });

    let tray_proxy = proxy.clone();
    let tray = winutil::Tray::spawn(move |act| {
        let _ = tray_proxy.send_event(UserEvent::Tray(act));
    });

    tray.set_always(settings.tray_always);
    let discord_rpc = discord::DiscordRpc::spawn(settings.discord_rpc, settings.discord_app_id.clone());

    let ov_proxy = proxy.clone();
    let upscaler = upscale::Upscaler::spawn(window.hwnd(), move |ev| {
        let _ = ov_proxy.send_event(UserEvent::Overlay(ev));
    });

    let rec_proxy = proxy.clone();
    let mut recorder = recorder::RecordingController::spawn(
        dir.clone(),
        upscaler.frame_tap(),
        settings.muted || features::idle::start_muted(),
        move |ev| {
            let _ = rec_proxy.send_event(UserEvent::Recorder(ev));
        },
    );
    // v1.0 個別録画：メインの録画機が使用中のとき、タイルの「● 録画」でゲームごとに録画機を足す（同時に何本でも）
    let mut solo_recs: HashMap<usize, (Instant, recorder::RecordingController)> = HashMap::new();
    let rec_ui_title = recorder.ui_state_arc();
    let rec_ui_launcher = recorder.ui_state_arc();
    let rec_ui_sync = recorder.ui_state_arc();
    let rec_ui_menu = recorder.ui_state_arc();
    let rec_caps_menu = recorder.caps_arc();
    if settings.recording.ffmpeg_path.is_some() {
        let px = proxy.clone();
        recorder.probe_async(settings.recording.ffmpeg_path.clone(), move |c| {
            let _ = px.send_event(UserEvent::Recorder(recorder::RecorderEvent::CapabilitiesUpdated(c)));
        });
    }

    let usage_proxy = proxy.clone();
    let do_boost = opt.boost;
    std::thread::spawn(move || {
        let mut sampler = mem::Sampler::new(do_boost);
        loop {
            let u = sampler.measure();
            if usage_proxy.send_event(UserEvent::Usage(u)).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });

    let tick_proxy = proxy.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(2));
        if tick_proxy.send_event(UserEvent::Tick).is_err() {
            break;
        }
    });

    spawn_volume_apply(settings.volume, 1200, settings.master_volume_internal);

    let is_child_window = opt.child;
    let mut menu_open = false;
    let mut help_open = false;
    let mut is_focused = true;
    let mut is_fullscreen = false;
    let mut hidden_in_tray = false;
    let mut click_through = false;
    let mut boss_hidden = false;
    let mut play_stats = features::playstats::PlayStats::load(&dir);
    let mut stats_mem_tick: u32 = 0;
    let mut break_timer = features::BreakTimer::default();
    let mut yield_state = features::fs_yield::YieldState::default();
    let mut gpu_runtime_paused = false;
    // #34：一時的に大きくする前の（並べ方, 大きく出していたゲーム, 呼び出したゲーム）
    let mut summon_back: Option<(String, Option<usize>, usize)> = None;
    // 割り当て画面のあいだだけ超解像を止めた（閉じたら戻す）
    let mut pad_gpu_hold = false;
    // 割り当て画面を開いているゲーム（読み直し・停止で閉じた合図が来ないときに後始末する）
    let mut pad_editor_sid: Option<usize> = None;

    let mut notice: Option<(String, Instant)> = None;
    let mut session_stalls: HashMap<usize, watch::Stall> = HashMap::new();
    let mut session_loads: HashMap<usize, watch::LoadProgress> = HashMap::new();
    let mut last_auto_reload: Option<Instant> = None;
    let mut last_auth_save = Instant::now();
    let mut last_mem_gc = Instant::now();
    let mut gc_session_cursor: usize = 0;
    let mut last_mem_limit_gc: Option<Instant> = None;
    let mut last_mem_alert: Option<Instant> = None;
    let mut mem_alert_shown = false;
    let mut last_usage: Option<mem::Usage> = None;
    let mut last_proc_count: usize = 0;
    let mut usage_tick: u32 = 0;
    let mut playtime_dirty = false;
    let mut playtime_tick: u32 = 0;
    let mut crash_count: u32 = 0;
    let mut last_crash_summary = String::new();
    let mut last_cache_mb: Option<u64> = None;
    let mut last_burst_summary: Value = json!({ "count": 0 });
    let mut last_rpc_state: Option<(bool, String, String, String)> = None;
    let mut latest_release: Option<(String, String)> = None;

    // v0.8 分離ウィンドウのドラッグ中の行き先表示（前回送った値）
    let mut last_drag_hint: &'static str = "";
    // v1.0 7章
    let mut hang_watch = freeze_guard::HangWatch::default();
    let mut gpu_recover = freeze_guard::GpuRecover::default();
    let mut gui_watch = freeze_guard::GuiHandleWatch::default();
    let mut mem_swap = freeze_guard::MemSwap::default();
    let mut idle_tabs = freeze_guard::IdleTabs::default();
    let mut last_preventive: Option<Instant> = None;
    // v0.8.5〜v0.9.0 の追加機能の状態
    let app_started = Instant::now();
    let mut idle_state = features::idle::IdleState::default();
    let mut cold_state = features::cold_reload::ColdReloadState::default();
    let mut cold_queue: Vec<usize> = Vec::new();
    let mut alert_color: HashMap<(usize, usize), features::alerts::ColorWatch> = HashMap::new();
    let mut alert_image: HashMap<(usize, usize), features::alerts::ImageWatch> = HashMap::new();
    let mut still_watch: HashMap<usize, features::still::StillWatch> = HashMap::new();
    let mut alert_audio: HashMap<(usize, usize), features::alerts::AudioWatch> = HashMap::new();
    let mut hud_stats: HashMap<usize, features::hud::TileStat> = HashMap::new();
    let mut workspaces = features::workspace::load(&dir);
    let mut feature_tick: u64 = 0;
    // 音量計をページへ「ON」と送ってあるか（OFF のままなら何も送らない）
    let mut meter_was_on = false;
    // v1.6.0（②）GPU の重さの見張り（⑤）時間差で読み直すゲームの列
    let mut adaptive = features::adaptive::Adaptive::default();
    let mut stagger_queue: Vec<usize> = Vec::new();
    let mut bench: Option<features::bench::BenchRun> =
        features::bench::parse_arg(&std::env::args().collect::<Vec<_>>()).map(features::bench::BenchRun::new);
    let bench_orig_new_window = settings.launch_new_window;
    if bench.is_some() {
        // ベンチマーク中はすべて同じ窓（全体管理ビュー）に並べる。終わったら元の設定に戻してから閉じる
        settings.launch_new_window = false;
        let bp = proxy.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            if bp.send_event(UserEvent::Feature(features::FeatureEvent::BenchTick)).is_err() {
                break;
            }
        });
    }
    let clip_active = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut clip_prefix = String::new();
    let mut clip_frames: Vec<(u32, u32, Vec<u8>)> = Vec::new();
    let mut clip_in_flight = false;

    let quality_label = |s: &config::Settings| -> &'static str {
        match s.gpu_upscale.as_str() {
            "anime4k_cnn" => "AI超解像 (CNN x2)",
            "anime4k" => "Anime4K Pro",
            "fsr1" => "FSR 1.0",
            "cas" => "文字・UIくっきり",
            _ => match s.css_filter.as_str() {
                "pixelated" => "ドット絵くっきり",
                _ => "標準",
            },
        }
    };

    let active_sid_of = |vm: ViewMode| -> Option<usize> {
        match vm {
            ViewMode::Single(id) => Some(id),
            _ => None,
        }
    };

    let target_sid_for_focus = focus_target;

    let rec_ui_mute = recorder.ui_state_arc();
    let rec_muted_flag = recorder.muted_arc();
    let apply_effective_mute = move |sessions: &[Session],
                                settings: &config::Settings,
                                is_focused: bool,
                                boss_hidden: bool,
                                vm: ViewMode,
                                fsid: Option<usize>| {
        let user_mute = user_muted(settings, boss_hidden);
        let auto_mute = features::idle::yield_muted() || (settings.auto_mute_bg && !is_focused);
        let active_audio_sid = window_detach::foreground_active_sid().or(match vm {
            ViewMode::Single(id) => Some(id),
            ViewMode::MultiView => fsid.filter(|id| sessions.iter().any(|s| s.sid == *id)).or_else(|| sessions.first().map(|s| s.sid)),
            ViewMode::Launcher => None,
        });
        let rec = rec_ui_mute
            .lock()
            .map(|g| RecAudio::of(g.is_recording, g.replay_active, g.target_sid, REC_FULL_INSET.load(Ordering::Relaxed)))
            .unwrap_or(RecAudio::Off);
        let tile_muted = |sid: usize| sessions.iter().any(|s| s.sid == sid && s.muted);
        rec_muted_flag.store(rec.file_muted(user_mute, tile_muted), Ordering::Release);
        recorder::sync_solo_muted(|sid| user_mute || tile_muted(sid));
        let new_active = active_audio_sid.map(|x| x + 1).unwrap_or(0);
        let duck_changed = ACTIVE_AUDIO.swap(new_active, Ordering::Relaxed) != new_active;
        if duck_changed && settings.duck_inactive_pct > 0 {
            sync_iso_volumes(sessions, settings);
            sync_page_volumes(sessions, settings);
        }
        for s in sessions {
            if let Some(c) = s.core.as_ref() {
                let inactive_mute = settings.mute_inactive_games && settings.duck_inactive_pct == 0 && active_audio_sid != Some(s.sid);
                // v1.0 8章④：ゲーム別音量 0 もエンジン側で消音。自動の消音は録画中のゲームには効かせない（無音録画を防ぐ）
                let recorded = recorder::is_solo_recording(s.sid) || rec.covers(s.sid);
                let auto = (auto_mute && !(recorded || rec == RecAudio::WholeWindow)) || (inactive_mute && !recorded);
                set_webview_muted(c, runtime_opt::engine_mute(&settings.runtime_opt, user_mute || s.muted, auto, s.volume, recorded));
            }
        }
    };

    let last_title = std::cell::RefCell::new(String::new());
    let profile_title = profile_name.clone();
    let clip_flag_title = clip_active.clone();
    let refresh_title = move |window: &Window,
                              sessions: &[Session],
                              vm: ViewMode,
                              fsid: Option<usize>,
                              settings: &config::Settings,
                              last_usage: &Option<mem::Usage>,
                              stalls: &HashMap<usize, watch::Stall>,
                              notice: &Option<(String, Instant)>| {
        let cur_sess = target_sid_for_focus(vm, fsid, sessions).and_then(|id| sessions.iter().find(|s| s.sid == id));
        let mut parts: Vec<String> = Vec::new();
        if let Some((msg, until)) = notice {
            if Instant::now() < *until {
                parts.push(msg.clone());
            }
        }
        if let Some(st) = cur_sess.and_then(|s| stalls.get(&s.sid)).or_else(|| stalls.values().next()) {
            parts.push(format!("【固まり？】通信 {} 件が {} 秒返ってきません → F5 で読直", st.count, st.secs));
        }
        let head = match vm {
            ViewMode::MultiView => format!(
                "全体管理ビュー ({} 件起動中) - ブラゲランチャー [{}]",
                sessions.len(),
                settings.preset_label()
            ),
            ViewMode::Single(_) => match cur_sess {
                Some(s) => format!("{} - ブラゲランチャー [{}]", s.label(), settings.preset_label()),
                None => format!("ブラゲランチャー [{}]", settings.preset_label()),
            },
            ViewMode::Launcher => {
                if sessions.is_empty() {
                    format!("ブラゲランチャー [{}]", settings.preset_label())
                } else {
                    format!("ブラゲランチャー [起動中 {} 件] [{}]", sessions.len(), settings.preset_label())
                }
            }
        };
        parts.push(head);
        if let Some(ref p) = profile_title {
            parts.push(format!("[{p}]"));
        }
        if clip_flag_title.load(Ordering::Relaxed) {
            parts.push("[GIF]".into());
        }
        if let Ok(ru) = rec_ui_title.lock() {
            if ru.is_recording {
                parts.push(format!("[●REC {:02}:{:02}]", ru.elapsed_secs / 60, ru.elapsed_secs % 60));
            } else if ru.replay_active {
                parts.push(format!("[↺{}s]", ru.replay_buffered_secs));
            }
        }
        if settings.muted {
            parts.push("[消音]".into());
        }
        if let Some(u) = last_usage {
            if u.vram_used_mb > 0 {
                parts.push(format!("メモリ {} MB / VRAM {} MB / {} プロセス / CPU {:.0}%", u.private_mb, u.vram_used_mb, u.processes, u.cpu_percent));
            } else {
                parts.push(format!("メモリ {} MB / {} プロセス / CPU {:.0}%", u.private_mb, u.processes, u.cpu_percent));
            }
        }
        parts.push("F1 キー一覧・F7 ランチャー・Ctrl+M 全体管理".into());
        let title = parts.join(" | ");
        let mut prev = last_title.borrow_mut();
        if *prev != title {
            window.set_title(&i18n::tr(&title));
            *prev = title;
        }
    };

    let dir_for_launcher = dir.clone();
    let profile_for_launcher = profile_name.clone();
    let push_launcher = move |window: &Window,
                              launcher_wv: &Option<native_host::LauncherUi>,
                              games: &[config::GameEntry],
                              groups: &[config::GameGroup],
                              sessions: &[Session],
                              settings: &config::Settings,
                              vm: ViewMode,
                              fsid: Option<usize>,
                              spotlight: Option<usize>,
                              is_fullscreen: bool,
                              stalls: &HashMap<usize, watch::Stall>,
                              latest_release: &Option<(String, String)>| {
        let Some(_lwv) = launcher_wv.as_ref() else {
            return;
        };
        let running: Vec<Value> = sessions
            .iter()
            .map(|s| {
                json!({
                    "sid": s.sid,
                    "key": s.key(),
                    "name": s.label(),
                    "id": s.entry.as_ref().map(|g| g.id.as_str()).unwrap_or(""),
                    "host": s.entry.as_ref().map(|g| g.host.as_str()).unwrap_or(""),
                    "muted": s.muted,
                    "volume": s.volume,
                    "stalled": stalls.contains_key(&s.sid),
                    "detached": s.detached_win.is_some(),
                })
            })
            .collect();
        let rec_snap = rec_ui_launcher.lock().map(|g| g.clone()).unwrap_or_default();
        let mv_on = vm == ViewMode::MultiView;
        let tiles_json: Vec<Value> = if mv_on {
            compute_tiles(window, sessions, settings, spotlight, is_fullscreen)
                .into_iter()
                .map(|t| {
                    let s = sessions.iter().find(|x| x.sid == t.sid);
                    let mut v = t.to_json();
                    if let Some(m) = v.as_object_mut() {
                        m.insert("name".into(), json!(s.map(|x| x.label()).unwrap_or_default()));
                        m.insert("muted".into(), json!(s.map(|x| x.muted).unwrap_or(false)));
                        m.insert("volume".into(), json!(s.map(|x| x.volume).unwrap_or(100)));
                        m.insert("fps".into(), json!(s.map(|x| x.last_fps).unwrap_or(0)));
                        m.insert("stalled".into(), json!(stalls.contains_key(&t.sid)));
                        m.insert("flash".into(), json!(sidekit::flashing(t.sid)));
                        m.insert("still".into(), json!(features::still::is_still(t.sid)));
                        m.insert("focused".into(), json!(fsid == Some(t.sid)));
                        if let Some(s) = sessions.iter().find(|s| s.sid == t.sid) {
                            m.insert("locked".into(), json!(winutil::is_input_locked(s.host.0)));
                        }
                        m.insert("recording".into(), json!((rec_snap.is_recording && rec_snap.target_sid == Some(t.sid)) || recorder::is_solo_recording(t.sid)));
                    }
                    v
                })
                .collect()
        } else {
            Vec::new()
        };
        let rel_json = latest_release
            .as_ref()
            .map(|(tag, url)| json!({ "tag": tag, "url": url }))
            .unwrap_or(Value::Null);
        // アイコンの有無は 1 回の一覧でまとめて見る（ゲームごとに何度もファイルを確かめない）
        let icons = config::IconIndex::scan(&dir_for_launcher);
        let payload = json!({
            "games": games.iter().map(|g| g.to_launcher_json(&icons, &settings.res_target)).collect::<Vec<_>>(),
            "groups": groups.iter().map(config::GameGroup::to_json).collect::<Vec<_>>(),
            "catalog": config::catalog_json(&dir_for_launcher),
            "running": running,
            "multi_view": mv_on,
            "mv_fullscreen": mv_on && is_fullscreen,
            "mv_layout": settings.mv_layout,
            "mv_inactive_fps": settings.mv_inactive_fps,
            "tiles": tiles_json,
            "keep_bg_active": settings.keep_bg_active,
            "gpu_fps_limit": settings.gpu_fps_limit,
            "mute_inactive_games": settings.mute_inactive_games,
            "tile_watch": settings.tile_watch,
            "global_muted": settings.muted,
            "rec_full": rec_snap.is_recording && rec_snap.target_sid.is_none(),
            "rec_full_elapsed": rec_snap.elapsed_secs,
            "sort_mode": settings.sort_mode,
            "last_game_key": settings.last_game_key,
            "last_session_count": features::workspace::last_session_count(&dir_for_launcher),
            "launch_new_window": settings.launch_new_window,
            "profile_name": profile_for_launcher.as_deref().unwrap_or(""),
            "preset_label": settings.preset_label(),
            "quality_label": quality_label(settings),
            "res_target": settings.res_target,
            "res_target_label": config::res_target_label(&settings.res_target),
            "app_version": env!("CARGO_PKG_VERSION"),
            "latest_release": rel_json,
            "global_quality": {
                "gpu_upscale": settings.gpu_upscale,
                "gpu_sharpness": settings.gpu_sharpness,
                "css_filter": settings.css_filter,
                "integer_scale": settings.integer_scale,
            },
        });
        native_host::launcher_data(payload);
    };

    let launcher_last_zoom = std::cell::Cell::new(-1.0f64);
    let launcher_last_perf = std::cell::RefCell::new(String::new());
    let clip_flag_sync = clip_active.clone();
    let shaders_dir_sync = dir.join("shaders");
    let sync_display = move |window: &Window,
                             _launcher_wv: &Option<native_host::LauncherUi>,
                             sessions: &[Session],
                             vm: ViewMode,
                             fsid: Option<usize>,
                             spotlight: Option<usize>,
                             upscaler: &upscale::Upscaler,
                             settings: &config::Settings,
                             menu_open: bool,
                             help_open: bool,
                             is_fullscreen: bool,
                             hidden_in_tray: bool,
                             is_focused: bool,
                             gpu_runtime_paused: bool| {
        let bh = bar_height(settings.show_keybar);
        let dpi = window.scale_factor();
        LAST_DPI_MILLI.store((dpi.max(0.5) * 1000.0).round() as u64, Ordering::Relaxed);
        upscale::set_deband(settings.deband);
        upscale::set_hdr_fix(settings.hdr_gain, settings.hdr_gamma);
        winutil::refresh_input_locks();
        // 外部シェーダー（Magpie 形式 .hlsl）：選んだファイルを超解像スレッドへ
        for (slot, name) in [
            (shader_chain::SLOT_PRE, &settings.external_shader_pre),
            (shader_chain::SLOT_MAIN, &settings.external_shader),
            (shader_chain::SLOT_DOWN, &settings.external_shader_down),
        ] {
            shader_chain::set_wanted(
                slot,
                &if name.is_empty() {
                    String::new()
                } else {
                    format!("{}{}", shaders_dir_sync.join(name).to_string_lossy(), if settings.ext_fp16 || (settings.adaptive_fp16 && features::adaptive::active()) { "|fp16" } else { "" })
                },
            );
        }
        // 施策1：ゲーム画面だけ描画倍率 1.0 で描く（ログイン画面など DMM の全体表示中は OS の倍率のまま）
        // v1.0.2：ゲーム別の描画の細かさ（SSAA は全体管理ビューで 2 本以上・VRAM 80% 超えのとき自動で戻す）
        let shown_tiles = if vm == ViewMode::MultiView { sessions.iter().filter(|s| s.detached_win.is_none()).count() } else { 1 };
        for s in sessions {
            let on_game = s.on_game_host && s.game_only && s.entry.as_ref().map(|g| g.is_dmm()).unwrap_or(true);
            let tiles = if s.detached_win.is_some() { 1 } else { shown_tiles };
            let f = if on_game {
                runtime_opt::raster_factor(s.entry.as_ref().map(|g| &g.runtime_opt), settings.effective_force_dpi_1x(s.entry.as_ref()), tiles)
            } else {
                1.0
            };
            s.sync_rasterization(f, if s.detached_win.is_some() { s.detached_win.and_then(window_detach::info).map(|w| w.dpi).unwrap_or(dpi) } else { dpi });
        }
        let mv_fs = vm == ViewMode::MultiView && is_fullscreen;
        let clip_rec_on = clip_flag_sync.load(Ordering::Relaxed);
        let rec_ui_now = rec_ui_sync.lock().map(|g| g.clone()).unwrap_or_default();
        let rec_min_fps = if settings.recording.override_game_fps_limit
            && (rec_ui_now.is_recording || rec_ui_now.replay_active)
        {
            settings.recording.effective_fps()
        } else {
            0
        };

        let bar_sessions: Vec<Value> = sessions
            .iter()
            .map(|s| json!({ "sid": s.sid, "name": s.label() }))
            .collect();
        let active_bar_sid = target_sid_for_focus(vm, fsid, sessions);

        let color_json = json!({
            "b": settings.color_brightness,
            "c": settings.color_contrast,
            "s": settings.color_saturation,
            "w": settings.color_warmth,
        });
        let color_vec = [
            (settings.color_brightness as f32) / 100.0,
            (settings.color_contrast as f32) / 100.0,
            (settings.color_saturation as f32) / 100.0,
            (settings.color_warmth as f32) / 100.0,
        ];

        let cur_sess = active_sid_of(vm).and_then(|id| sessions.iter().find(|s| s.sid == id));
        let on_launcher = vm == ViewMode::Launcher || vm == ViewMode::MultiView;
        let on_game_host = cur_sess.map(|s| s.on_game_host).unwrap_or(false);
        let game_only = cur_sess.map(|s| s.game_only).unwrap_or(true);
        let active_entry = cur_sess.and_then(|s| s.entry.as_ref());
        let is_dmm = active_entry.map(|g| g.is_dmm()).unwrap_or(true);
        let cur_w = cur_sess.map(|s| s.cur_w).unwrap_or(config::DEFAULT_GAME_W);
        let cur_h = cur_sess.map(|s| s.cur_h).unwrap_or(config::DEFAULT_GAME_H);
        let cur_ox = cur_sess.map(|s| s.cur_ox).unwrap_or(0);
        let cur_oy = cur_sess.map(|s| s.cur_oy).unwrap_or(0);
        let unreg = cur_sess.map(|s| s.unregistered_game).unwrap_or(false);

        let eff_gpu_str = settings.effective_gpu_upscale(active_entry);
        let eff_sharp = settings.effective_gpu_sharpness(active_entry);
        let eff_css = settings.effective_css_filter(active_entry);
        let eff_int = settings.effective_integer_scale(active_entry);

        let gpu_mode = upscale::GpuMode::parse(eff_gpu_str);
        let _ = (menu_open, help_open);
        let minimized = hidden_in_tray || window.is_minimized();
        // v1.1.1 止める理由を 1 つに決めて超解像へ渡す（F9 の状態欄とキーバーの札に出す）
        let block_reason = if gpu_mode == upscale::GpuMode::Off {
            upscale::R_OFF
        } else if vm == ViewMode::Launcher {
            upscale::R_LAUNCHER
        } else if vm == ViewMode::MultiView {
            upscale::R_MV_GRID
        } else if gpu_runtime_paused {
            upscale::R_PAUSED
        } else if features::idle::yielding() {
            upscale::R_YIELD
        } else if minimized {
            upscale::R_HIDDEN
        } else if !on_game_host || !is_dmm {
            upscale::R_DMM_PAGE
        } else if !game_only {
            upscale::R_F2_FULL
        } else {
            0
        };
        let single_gpu_allowed = block_reason == 0;

        let mv_tiles = if vm == ViewMode::MultiView {
            compute_tiles(window, sessions, settings, spotlight, is_fullscreen)
        } else {
            Vec::new()
        };
        let spot_tile = if vm == ViewMode::MultiView
            && settings.mv_layout == "spotlight"
            && settings.gpu_mv_spotlight
            && !gpu_runtime_paused
            && !minimized
        {
            mv_tiles.iter().find(|t| t.spotlight).copied()
        } else {
            None
        };
        let spot_sess = spot_tile.and_then(|t| sessions.iter().find(|s| s.sid == t.sid));

        if let (Some(t), Some(ss)) = (spot_tile, spot_sess) {
            let s_entry = ss.entry.as_ref();
            let s_is_dmm = s_entry.map(|g| g.is_dmm()).unwrap_or(true);
            let smode = upscale::GpuMode::parse(settings.effective_gpu_upscale(s_entry));
            let s_ok = smode != upscale::GpuMode::Off && ss.on_game_host && ss.game_only && s_is_dmm;
            upscale::set_block_reason(if !ss.on_game_host { upscale::R_DMM_PAGE } else if !ss.game_only { upscale::R_F2_FULL } else { 0 });
            let sgw = ss.cur_w.max(320) as f64;
            let sgh = ss.cur_h.max(240) as f64;
            let sint = settings.effective_integer_scale(s_entry);
            let gz = fit_zoom_area(t.w as f64, t.game_h() as f64, sint, sgw, sgh).clamp(0.25, 1.0);
            let rx = (t.x as f64 * dpi).round() as i32;
            let ry = (t.game_y() as f64 * dpi).round() as i32;
            let rw = ((t.w as f64) * dpi).round().max(64.0) as i32;
            let rh = ((t.game_h() as f64) * dpi).round().max(64.0) as i32;
            upscaler.configure(
                smode,
                settings.effective_gpu_sharpness(s_entry),
                settings.gpu_compare,
                s_ok,
                ss.cur_w,
                ss.cur_h,
                (sgw * gz * dpi).round() as f32,
                (sgh * gz * dpi).round() as f32,
                gz,
                sint,
                false,
                0,
                Some((rx, ry, rw, rh)),
                settings.effective_session_fps_with_recording(
                    s_entry,
                    true,
                    active_bar_sid == Some(ss.sid),
                    if rec_ui_now.target_sid == Some(ss.sid) { rec_min_fps } else { 0 },
                ),
                settings.gpu_bg_throttle,
                is_focused || menu_open || help_open || native_host::is_native_foreground(),
                color_vec,
                settings.disabled_fkeys,
            );
        }

        let gw = cur_w.max(320) as f64;
        let gh = cur_h.max(240) as f64;
        let eff_stretch = is_dmm && on_game_host && game_only && settings.stretch_fill && !eff_int;

        let (scale, scale_x, scale_y) = if !is_dmm || !on_game_host || !game_only {
            (1.0, 1.0, 1.0)
        } else if single_gpu_allowed {
            let gz = gpu_capture_zoom(window, bh, gw, gh);
            (gz, gz, gz)
        } else if eff_stretch {
            let size = window.inner_size().to_logical::<f64>(dpi);
            let avail_h = (size.height - bh).max(160.0);
            let sx = (size.width / gw.max(1.0)).clamp(0.4, 4.0);
            let sy = (avail_h / gh.max(1.0)).clamp(0.4, 4.0);
            (sx.min(sy), sx, sy)
        } else {
            let z = fit_zoom(window, game_only, eff_int, bh, gw, gh);
            (z, z, z)
        };

        // v1.4.0（F-04）前面の分離ウィンドウに付いていく（設定が ON のとき）
        let followed = if settings.gpu_follow_detached && !gpu_runtime_paused && !features::idle::yielding() && !hidden_in_tray {
            window_detach::foreground_win()
                .and_then(window_detach::info)
                .filter(|w| w.visible && !w.minimized)
                .and_then(|w| sessions.iter().find(|s| s.sid == w.active).map(|s| (w, s)))
                .filter(|(_, s)| s.on_game_host && s.game_only && s.entry.as_ref().map(|g| g.is_dmm()).unwrap_or(true))
                .filter(|(_, s)| upscale::GpuMode::parse(settings.effective_gpu_upscale(s.entry.as_ref())) != upscale::GpuMode::Off)
        } else {
            None
        };
        if let Some((w, ds)) = followed.as_ref() {
            let e = ds.entry.as_ref();
            let ddpi = w.dpi.max(0.5);
            let lw = w.inner.width as f64 / ddpi;
            let lh = w.inner.height as f64 / ddpi;
            let dgw = ds.cur_w.max(320) as f64;
            let dgh = ds.cur_h.max(240) as f64;
            let dint = settings.effective_integer_scale(e);
            let z = fit_zoom_area(lw, (lh - bh).max(160.0), dint, dgw, dgh);
            upscale::set_target_hwnd(w.hwnd);
            upscale::set_block_reason(0);
            upscaler.configure(
                upscale::GpuMode::parse(settings.effective_gpu_upscale(e)),
                settings.effective_gpu_sharpness(e),
                settings.gpu_compare,
                true,
                ds.cur_w,
                ds.cur_h,
                (dgw * z * ddpi).round() as f32,
                (dgh * z * ddpi).round() as f32,
                z,
                dint,
                false,
                (bh * ddpi).round().max(0.0) as u32,
                None,
                settings.effective_session_fps_with_recording(e, false, true, 0),
                settings.gpu_bg_throttle,
                true,
                color_vec,
                settings.disabled_fkeys,
            );
        } else {
            let pc_hwnd = PC_UPSCALE_HWND.load(Ordering::Relaxed);
            if vm == ViewMode::Launcher
                && pc_hwnd != 0
                && !gpu_runtime_paused
                && !features::idle::yielding()
                && !hidden_in_tray
            {
                let mut pc_rc = windows::Win32::Foundation::RECT::default();
                let ok_win = unsafe {
                    use windows::Win32::Foundation::HWND;
                    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsIconic, IsWindowVisible};
                    let hw = HWND(pc_hwnd as _);
                    IsWindowVisible(hw).as_bool()
                        && !IsIconic(hw).as_bool()
                        && GetClientRect(hw, &mut pc_rc).is_ok()
                        && pc_rc.right >= 160
                        && pc_rc.bottom >= 120
                };
                if ok_win {
                    let cw = pc_rc.right as u32;
                    let ch = pc_rc.bottom as u32;
                    let mode = if gpu_mode == upscale::GpuMode::Off {
                        upscale::GpuMode::Anime4kCnn
                    } else {
                        gpu_mode
                    };
                    upscale::set_target_hwnd(pc_hwnd);
                    upscale::set_block_reason(0);
                    upscaler.configure(
                        mode,
                        eff_sharp,
                        settings.gpu_compare,
                        true,
                        cw,
                        ch,
                        cw as f32,
                        ch as f32,
                        1.0,
                        false,
                        true,
                        0,
                        None,
                        settings.gpu_fps_limit,
                        settings.gpu_bg_throttle,
                        true,
                        color_vec,
                        settings.disabled_fkeys,
                    );
                } else {
                    PC_UPSCALE_HWND.store(0, Ordering::Relaxed);
                    upscale::set_target_hwnd(0);
                }
            } else {
                upscale::set_target_hwnd(0);
            }
        }
        let pc_upscaling = vm == ViewMode::Launcher && PC_UPSCALE_HWND.load(Ordering::Relaxed) != 0;
        // v1.5.0（B-04）切り抜き：超解像が動いているときだけ、選んだ範囲を元の解像度として扱う
        let crop = cur_sess.and_then(|s| upscale::crop_of(s.sid)).filter(|_| single_gpu_allowed && spot_tile.is_none() && followed.is_none() && !pc_upscaling);
        upscale::set_active_crop(crop, cur_w, cur_h);
        let (cur_w, cur_h) = match crop {
            Some(c) => (((cur_w as f32) * c[2]).round().max(16.0) as u32, ((cur_h as f32) * c[3]).round().max(16.0) as u32),
            None => (cur_w, cur_h),
        };
        if spot_tile.is_none() && followed.is_none() && !pc_upscaling {
            upscale::set_block_reason(block_reason);
            let cap_src_w = (gw * scale * dpi).round() as f32;
            let cap_src_h = (gh * scale * dpi).round() as f32;
            let bottom_inset_px = (bh * dpi).round().max(0.0) as u32;
            upscaler.configure(
                gpu_mode,
                eff_sharp,
                settings.gpu_compare,
                single_gpu_allowed,
                cur_w,
                cur_h,
                cap_src_w,
                cap_src_h,
                scale,
                eff_int,
                eff_stretch,
                bottom_inset_px,
                None,
                settings.effective_session_fps_with_recording(
                    active_entry,
                    false,
                    true,
                    if cur_sess.map(|s| Some(s.sid) == rec_ui_now.target_sid).unwrap_or(false) {
                        rec_min_fps
                    } else {
                        0
                    },
                ),
                settings.gpu_bg_throttle,
                is_focused || menu_open || help_open || native_host::is_native_foreground(),
                color_vec,
                settings.disabled_fkeys,
            );
        }

        // #52 全画面録画：並びや大きさが変わるたびに、目隠しを窓の中の今の位置へ合わせ直す
        let full_inset = REC_FULL_INSET.load(Ordering::Relaxed);
        if full_inset >= 0 {
            let spot_gpu = spot_sess
                .filter(|s| {
                    let e = s.entry.as_ref();
                    upscale::GpuMode::parse(settings.effective_gpu_upscale(e)) != upscale::GpuMode::Off
                        && s.on_game_host
                        && s.game_only
                        && e.map(|g| g.is_dmm()).unwrap_or(true)
                })
                .map(|s| s.sid);
            features::privacy::set_recording_masks(
                None,
                full_window_masks(window, sessions, settings, vm, &mv_tiles, single_gpu_allowed, spot_gpu, full_inset),
            );
        }

        let (active_wv, zoom_cache, perf_cache) = match cur_sess {
            Some(s) => (Some(&s.webview), &s.last_applied_zoom, &s.last_applied_perf),
            None => (None::<&WebView>, &launcher_last_zoom, &launcher_last_perf),
        };
        if let Some(wv) = active_wv {
            if (zoom_cache.get() - 1.0).abs() > 0.0001 {
                let _ = wv.zoom(1.0);
                zoom_cache.set(1.0);
            }
        }

        let (cfg_gw, cfg_gh) = match active_entry {
            Some(g) if g.width >= 320 && g.height >= 240 => (g.width, g.height),
            _ => (0, 0),
        };
        let cur_ratio = cur_sess.map(|s| s.css_ratio.get()).unwrap_or(1.0).max(0.5);
        let active_vol_f = cur_sess.map(|s| (s.volume as f64) / 100.0).unwrap_or(1.0);
        let payload = json!({
            "hide_outer_dom": settings.hide_outer_dom,
            "no_clip_path": settings.no_clip_path,
            "strip_outer_iframes": settings.strip_outer_iframes,
            "keep_bg_active": settings.effective_keep_bg_active(active_entry),
            "gpu_vram_offload": settings.gpu_vram_offload,
            "fps_limit": page_fps(settings, cur_sess, settings.effective_session_fps_with_recording(
                active_entry,
                false,
                true,
                if cur_sess.map(|s| Some(s.sid) == rec_ui_now.target_sid).unwrap_or(false) {
                    rec_min_fps
                } else {
                    0
                },
            ), rec_ui_now.target_sid, rec_ui_now.is_recording || rec_ui_now.replay_active),
            "session_vol": cur_sess.map(|s| page_vol(settings, s)).unwrap_or(active_vol_f),
            "css_filter": eff_css,
            "bar_color": settings.bar_color,
            "gpu_capture": single_gpu_allowed,
            "fps_report": settings.freeze_guard.draw_hang_detect_enabled,
            "multi_view": false,
            "mv_fullscreen": mv_fs,
            // DPI 1.0 描画中はページの CSS px が物理 px になるので、拡大率と UI 倍率を同じ比で補正する
            "zoom": 1.0 / cur_ratio,
            "scale": scale * cur_ratio,
            "scale_x": scale_x * cur_ratio,
            "scale_y": scale_y * cur_ratio,
            "bar_h": bh,
            "game_w": cfg_gw,
            "game_h": cfg_gh,
            "offset_x": cur_ox,
            "offset_y": cur_oy,
            "external_game": !is_dmm,
            "ext_id": active_entry.map(|g| g.id.as_str()).unwrap_or(""),
            "ext_host": active_entry.map(|g| g.host.as_str()).unwrap_or(""),
            "unregistered_game": unreg,
            "disabled_fkeys": settings.disabled_fkeys,
            "color": color_json,
            "bar_state": { "mv_fullscreen": mv_fs },
        });
        // キーバーの中身（録画の秒数など毎秒変わるもの）はページへ送らない。送ると、そのたびにゲームの配置を全部やり直させてしまう
        let bar_state = json!({
            "show_keybar": settings.show_keybar,
            "help": help_open,
            "full_dmm": on_game_host && !game_only,
            "pin": settings.always_on_top,
            "muted": settings.muted || features::idle::start_muted(),
            "quality": settings.effective_quality_modified(active_entry),
            "launcher": on_launcher,
            "multi_view": vm == ViewMode::MultiView,
            "mv_fullscreen": mv_fs,
            "clip_rec": clip_rec_on,
            "rec_active": rec_ui_now.is_recording,
            "rec_elapsed": rec_ui_now.elapsed_secs,
            "rec_limit": rec_ui_now.limit_secs,
            "rec_codec": rec_ui_now.codec_badge,
            "rec_fps": rec_ui_now.fps,
            "rec_full": rec_ui_now.is_recording && rec_ui_now.target_sid.is_none(),
            "upscale_status": upscale::status_text(),
            "perf_graph": settings.perf_graph,
            "perf_diag": ({
                let d = features::perf_diag::snapshot();
                json!({ "net": d.net_lvl, "gpu": d.gpu_lvl, "mem": d.mem_lvl, "tip": features::perf_diag::tooltip(&d) })
            }),
            "solo_rec": recorder::solo_count(),
            "replay_active": rec_ui_now.replay_active,
            "replay_paused": rec_ui_now.replay_paused,
            "replay_secs": rec_ui_now.replay_buffered_secs,
            "replay_mb": rec_ui_now.replay_memory_mb,
            "replay_target_secs": settings.recording.replay_buffer.effective_secs(),
            "running_count": sessions.len(),
            "sessions": bar_sessions,
            "active_sid": active_bar_sid,
            "menu": menu_open,
            "fullscreen": is_fullscreen,
        });
        if let Some(wv) = active_wv {
            let payload_str = payload.to_string();
            let mut last = perf_cache.borrow_mut();
            if *last != payload_str {
                session::push_perf(wv, &payload_str);
                *last = payload_str;
            }
        }
        // v1.0：キーバーはネイティブ（ページには描かない）
        native_host::main_bar(&bar_state, settings.disabled_fkeys, native_host::bar_px(if mv_fs { 0.0 } else { bh }, window.scale_factor()));
        native_host::mixer_update(mixer_json(sessions, settings));
        sync_iso_volumes(sessions, settings);
        sync_page_volumes(sessions, settings);
        apply_aspect(window, sessions, settings, vm, is_fullscreen);

        if vm == ViewMode::MultiView {
            for s in sessions {
                if (s.last_applied_zoom.get() - 1.0).abs() > 0.0001 {
                    let _ = s.webview.zoom(1.0);
                    s.last_applied_zoom.set(1.0);
                }
                let Some(t) = mv_tiles.iter().find(|x| x.sid == s.sid) else { continue };
                let s_entry = s.entry.as_ref();
                let s_is_dmm = s_entry.map(|g| g.is_dmm()).unwrap_or(true);
                let sgw = s.cur_w.max(320) as f64;
                let sgh = s.cur_h.max(240) as f64;
                let sint = settings.effective_integer_scale(s_entry);
                let is_spot_gpu = spot_tile.map(|st| st.sid == s.sid).unwrap_or(false)
                    && upscale::GpuMode::parse(settings.effective_gpu_upscale(s_entry)) != upscale::GpuMode::Off
                    && s.on_game_host
                    && s.game_only
                    && s_is_dmm;
                let z = if s_is_dmm && s.on_game_host && s.game_only {
                    fit_zoom_area(t.w as f64, t.game_h() as f64, sint, sgw, sgh)
                } else {
                    1.0
                };
                let (sc_gw, sc_gh) = match s_entry {
                    Some(g) if g.width >= 320 && g.height >= 240 => (g.width, g.height),
                    _ => (0, 0),
                };
                let spayload = json!({
                    "hide_outer_dom": settings.hide_outer_dom,
                    "no_clip_path": settings.no_clip_path,
                    "strip_outer_iframes": settings.strip_outer_iframes,
                    "keep_bg_active": settings.effective_keep_bg_active(s_entry),
                    "gpu_vram_offload": settings.gpu_vram_offload,
                    "fps_limit": page_fps(settings, Some(s), settings.effective_session_fps_with_recording(
                        s_entry,
                        true,
                        active_bar_sid == Some(s.sid),
                        if rec_ui_now.target_sid == Some(s.sid) { rec_min_fps } else { 0 },
                    ), rec_ui_now.target_sid, rec_ui_now.is_recording || rec_ui_now.replay_active),
                    "session_vol": page_vol(settings, s),
                    "css_filter": settings.effective_css_filter(s_entry),
                    "bar_color": settings.bar_color,
                    "gpu_capture": is_spot_gpu,
                    "multi_view": true,
                    "mv_fullscreen": mv_fs,
                    "zoom": 1.0 / s.css_ratio.get().max(0.5),
                    "scale": z * s.css_ratio.get().max(0.5),
                    "scale_x": z * s.css_ratio.get().max(0.5),
                    "scale_y": z * s.css_ratio.get().max(0.5),
                    "bar_h": 0.0,
                    "game_w": sc_gw,
                    "game_h": sc_gh,
                    "offset_x": s.cur_ox,
                    "offset_y": s.cur_oy,
                    "external_game": !s_is_dmm,
                    "ext_id": s_entry.map(|g| g.id.as_str()).unwrap_or(""),
                    "ext_host": s_entry.map(|g| g.host.as_str()).unwrap_or(""),
                    "unregistered_game": false,
                    "disabled_fkeys": settings.disabled_fkeys,
                    "color": color_json,
                })
                .to_string();
                let mut last = s.last_applied_perf.borrow_mut();
                if *last != spayload {
                    session::push_perf(&s.webview, &spayload);
                    *last = spayload;
                }
            }
        }
        // 分離ウィンドウ（独立タブ窓）の前面タブにも表示設定を送る
        if window_detach::count() > 0 {
            sync_detached_views(sessions, settings, &rec_ui_now, rec_min_fps, &color_json, clip_rec_on, menu_open, help_open);
        }
    };

    let build_capture_target = move |sess: &Session,
                                window: &Window,
                                sessions: &[Session],
                                settings: &config::Settings,
                                vm: ViewMode,
                                spotlight: Option<usize>,
                                is_fullscreen: bool,
                                menu_open: bool,
                                help_open: bool,
                                hidden_in_tray: bool,
                                gpu_runtime_paused: bool| -> recorder::CaptureTarget {
        let dpi = window.scale_factor();
        let bh = bar_height(settings.show_keybar);
        let entry = sess.entry.as_ref();
        // 分離ウィンドウのゲームはその窓をそのまま撮る（GPU 超解像はメインウィンドウだけ）
        if let Some(info) = sess.detached_win.and_then(window_detach::info) {
            return recorder::CaptureTarget {
                sid: Some(sess.sid),
                game_id: entry.map(|g| g.id.clone()).unwrap_or_else(|| "game".into()),
                hwnd: info.hwnd,
                target_pid: sess.web_process_pid(),
                client_sub_rect: None,
                bottom_inset_px: (bh * info.dpi).round().max(0.0) as u32,
                use_upscaler_tap: false,
            };
        }
        let gpu_on = !gpu_runtime_paused
            && !menu_open
            && !help_open
            && !hidden_in_tray
            && !window.is_minimized()
            && sess.on_game_host
            && sess.game_only
            && upscale::GpuMode::parse(settings.effective_gpu_upscale(entry)) != upscale::GpuMode::Off;
        if vm == ViewMode::MultiView {
            let tiles = compute_tiles(window, sessions, settings, spotlight, is_fullscreen);
            let sub = tiles.iter().find(|t| t.sid == sess.sid).map(|t| {
                (
                    (t.x as f64 * dpi).round() as i32,
                    (t.game_y() as f64 * dpi).round() as i32,
                    ((t.w as f64) * dpi).round().max(64.0) as u32,
                    ((t.game_h() as f64) * dpi).round().max(64.0) as u32,
                )
            });
            let is_spot_gpu = gpu_on
                && settings.mv_layout == "spotlight"
                && settings.gpu_mv_spotlight
                && tiles.iter().find(|t| t.spotlight).map(|t| t.sid == sess.sid).unwrap_or(false);
            recorder::CaptureTarget {
                sid: Some(sess.sid),
                game_id: entry.map(|g| g.id.clone()).unwrap_or_else(|| "game".into()),
                hwnd: main_hwnd,
                target_pid: sess.web_process_pid(),
                client_sub_rect: sub,
                bottom_inset_px: 0,
                use_upscaler_tap: is_spot_gpu,
            }
        } else {
            recorder::CaptureTarget {
                sid: Some(sess.sid),
                game_id: entry.map(|g| g.id.clone()).unwrap_or_else(|| "game".into()),
                hwnd: main_hwnd,
                target_pid: sess.web_process_pid(),
                client_sub_rect: None,
                bottom_inset_px: (bh * dpi).round().max(0.0) as u32,
                use_upscaler_tap: gpu_on && vm == ViewMode::Single(sess.sid),
            }
        }
    };

    let gpu_name_for_menu = gpu_name.clone();
    let dir_for_menu = dir.clone();
    let auth_for_menu = auth_path.clone();
    let profile_for_menu = profile_name.clone();
    let clip_flag_menu = clip_active.clone();
    let push_menu = move |launcher_wv: &Option<native_host::LauncherUi>,
                          sessions: &[Session],
                          games: &[config::GameEntry],
                          vm: ViewMode,
                          fsid: Option<usize>,
                          settings: &config::Settings,
                          timers: &timer::TimerStore,
                          boot_flags: BootFlags,
                          menu_open: bool,
                          force_tab: Option<&str>,
                          is_fullscreen: bool,
                          click_through: bool,
                          clip_frames_len: usize,
                          crash_count: u32,
                          last_crash_summary: &str,
                          discord_rpc: &discord::DiscordRpc,
                          last_cache_mb: Option<u64>,
                          last_burst_summary: &Value,
                          last_usage: &Option<mem::Usage>,
                          latest_release: &Option<(String, String)>| {
        let cur_sess = target_sid_for_focus(vm, fsid, sessions).and_then(|id| sessions.iter().find(|s| s.sid == id));
        let _ = launcher_wv;
        let on_game_host = cur_sess.map(|s| s.on_game_host).unwrap_or(false);
        let active_entry = cur_sess.and_then(|s| s.entry.as_ref());
        let cur_w = cur_sess.map(|s| s.cur_w).unwrap_or(config::DEFAULT_GAME_W);
        let cur_h = cur_sess.map(|s| s.cur_h).unwrap_or(config::DEFAULT_GAME_H);
        let bh = bar_height(settings.show_keybar);
        let dpi = (LAST_DPI_MILLI.load(Ordering::Relaxed) as f64 / 1000.0).max(0.5);
        let work = winutil::monitor_work_area_logical(main_hwnd, dpi).map(|(ww, wh)| {
            (ww.saturating_sub(24).max(640), wh.saturating_sub(bh.round() as u32 + 44).max(360))
        });
        let (opt_w, opt_h) = config::optimal_game_resolution(cur_w, cur_h, &settings.res_target, work);
        let now_u = timer::now_unix_i64();
        let rel_json = latest_release
            .as_ref()
            .map(|(tag, url)| json!({ "tag": tag, "url": url }))
            .unwrap_or(Value::Null);
        let all_games_json: Vec<Value> = games
            .iter()
            .map(|g| json!({ "key": g.key(), "name": g.name }))
            .collect();
        let payload = json!({
            "open": menu_open,
            "force_tab": force_tab,
            "in_game": on_game_host,
            "game_name": active_entry.map(|g| g.name.as_str()).unwrap_or(""),
            "game_has_custom_quality": active_entry.map(|g| g.has_custom_quality()).unwrap_or(false),
            // F9「固まり対策」のチェックの今の値（渡していなかったので、押しても常に OFF に見えていた）
            "game_runtime_opt": active_entry.map(|g| g.runtime_opt.to_value()).unwrap_or(Value::Null),
            // 「固まり対策」と「裏のゲームの CPU を抑える」の今の値（これも渡していなかったので、全部既定値の表示のままだった）
            "freeze_guard": settings.freeze_guard.to_value(),
            "kit": settings.kit.to_value(),
            "runtime_opt": settings.runtime_opt.to_value(),
            "game_fps_limit": active_entry.and_then(|g| g.fps_limit),
            "cur_w": cur_w,
            "cur_h": cur_h,
            "cur_ox": cur_sess.map(|s| s.cur_ox).unwrap_or(0),
            "cur_oy": cur_sess.map(|s| s.cur_oy).unwrap_or(0),
            "opt_w": opt_w,
            "opt_h": opt_h,
            "aspect_label": config::aspect_label(cur_w, cur_h),
            "res_target": settings.res_target,
            "res_target_label": config::res_target_label(&settings.res_target),
            "auto_optimal_res": settings.auto_optimal_res,
            "split_services": settings.split_services,
            "split_renderer": settings.split_renderer,
            "no_cdp_watch": settings.no_cdp_watch,
            "runtime_log": settings.runtime_log,
            "hide_outer_dom": settings.hide_outer_dom,
            "no_clip_path": settings.no_clip_path,
            "strip_outer_iframes": settings.strip_outer_iframes,
            "auto_reload_secs": settings.auto_reload_secs,
            "mem_gc_mins": settings.mem_gc_mins,
            "mem_limit_mb": settings.mem_limit_mb,
            "mem_auto_reload": settings.mem_auto_reload,
            "bg_low_memory": settings.bg_low_memory,
            "keep_bg_active": settings.keep_bg_active,
            "gpu_vram_offload": settings.gpu_vram_offload,
            "gpu_name": gpu_name_for_menu.as_str(),
            "gpu_vram_mb": gpu_vram_mb,
            "vram_budget_mb": vram_budget_mb,
            "cur_mem_mb": last_usage.as_ref().map(|u| u.private_mb),
            "cur_vram_mb": last_usage.as_ref().map(|u| u.vram_used_mb).unwrap_or(0),
            "cur_vram_budget_mb": last_usage.as_ref().map(|u| u.vram_budget_mb).unwrap_or(0),
            "preset": settings.preset_name(),
            "needs_restart": BootFlags::of(settings, settings.any_fast_cors(games)) != boot_flags,
            "memory_opt": settings.memory_opt.to_value(),
            "memory_opt_status": memory_opt::status_json(),
            "game_memory_opt": active_entry.map(|g| g.memory_opt.to_value()),
            "dpi_scale": dpi,
            "v08": settings.v08.to_value(),
            "detach": {
                "enabled": settings.window_detach.enabled,
                "drag_out_threshold_px": settings.window_detach.drag_out_threshold_px,
                "on_close_detached": settings.window_detach.on_close_detached,
                "show_tab_bar_single": settings.window_detach.show_tab_bar_single,
                "remember_detached_bounds": settings.window_detach.remember_detached_bounds,
                "separate_audio": settings.window_detach.separate_audio,
            },
            "detached_count": window_detach::count(),
            "idle_active": features::idle::is_active(),
            "yield_active": features::idle::yielding(),
            "game_key": active_entry.map(|g| g.key()),
            "ocr_langs": features::ocr::languages_cached(),
            "privacy_list": settings.v08.privacy_masks.iter().enumerate().map(|(i, m)| json!({
                "idx": i,
                "label": m.label,
                "game": games.iter().find(|g| g.key() == m.game_key).map(|g| g.name.clone()).unwrap_or_else(|| m.game_key.clone()),
                "here": active_entry.map(|g| g.key() == m.game_key).unwrap_or(false),
                "rect": [m.x, m.y, m.w, m.h],
            })).collect::<Vec<_>>(),
            "alert_list": settings.v08.alerts.iter().enumerate().map(|(i, a)| json!({
                "idx": i,
                "kind": a.kind,
                "label": a.label,
                "enabled": a.enabled,
                "game": if a.game_key == "*" { "すべてのゲーム".to_string() } else {
                    games.iter().find(|g| g.key() == a.game_key).map(|g| g.name.clone()).unwrap_or_else(|| a.game_key.clone())
                },
            })).collect::<Vec<_>>(),
            "upscale_status": upscale::status_text(),
            "deband": settings.deband,
            "external_shader": settings.external_shader,
            "adaptive_fp16": settings.adaptive_fp16,
            "snap_detached": settings.snap_detached,
            "loupe": settings.loupe,
            "fast_cors": settings.fast_cors,
            "adaptive_on": features::adaptive::active(),
            "night_on": settings.night_on,
            "night_start": settings.night_start,
            "night_end": settings.night_end,
            "night_active": settings.night_saved.is_some(),
            "external_shader_pre": settings.external_shader_pre,
            "quality_presets": features::qpreset::to_json(&settings.quality_presets),
            "gpu_follow_detached": settings.gpu_follow_detached,
            "ext_fp16": settings.ext_fp16,
            "perf_graph": settings.perf_graph,
            "show_loading_gauge": settings.show_loading_gauge,
            "hdr_gain": settings.hdr_gain,
            "hdr_gamma": settings.hdr_gamma,
            "hdr_on": upscale::hdr_active(),
            "external_shader_down": settings.external_shader_down,
            "shader_files": shader_chain::list_files(&dir_for_menu.join("shaders")),
            "shader_catalog": features::shader_dl::CATALOG.iter().map(|e| json!({ "file": e.file, "desc": e.desc, "slot": e.slot })).collect::<Vec<_>>(),
            "gpu_upscale": settings.effective_gpu_upscale(active_entry),
            "gpu_sharpness": settings.effective_gpu_sharpness(active_entry),
            "gpu_compare": settings.gpu_compare,
            "gpu_fps_limit": settings.gpu_fps_limit,
            "mv_inactive_fps": settings.mv_inactive_fps,
            "gpu_mv_spotlight": settings.gpu_mv_spotlight,
            "gpu_bg_throttle": settings.gpu_bg_throttle,
            "color_brightness": settings.color_brightness,
            "color_contrast": settings.color_contrast,
            "color_saturation": settings.color_saturation,
            "color_warmth": settings.color_warmth,
            "css_filter": settings.effective_css_filter(active_entry),
            "bar_color": settings.bar_color,
            "integer_scale": settings.effective_integer_scale(active_entry),
            "stretch_fill": settings.stretch_fill,
            "win_opacity": settings.win_opacity,
            "click_through": click_through,
            "fullscreen": is_fullscreen,
            "muted": settings.muted,
            "volume": settings.volume,
            "master_volume_internal": settings.master_volume_internal,
            "auto_mute_bg": settings.auto_mute_bg,
            "mute_inactive_games": settings.mute_inactive_games,
            "tile_watch": settings.tile_watch,
            "duck_inactive_pct": settings.duck_inactive_pct,
            "bar_color": settings.bar_color,
            "always_on_top": settings.always_on_top,
            "show_keybar": settings.show_keybar,
            "launch_new_window": settings.launch_new_window,
            "auto_restore_last_session": settings.auto_restore_last_session,
            "minimize_to_tray": settings.minimize_to_tray,
            "lang": settings.lang,
            "tray_always": settings.tray_always,
            "shot_to_clipboard": settings.shot_to_clipboard,
            "shot_by_game": settings.shot_by_game,
            "shot_upscaled": settings.shot_upscaled,
            "disabled_fkeys": settings.disabled_fkeys,
            "check_updates": settings.check_updates,
            "latest_release": rel_json,
            "timers": timers.to_json(now_u),
            "all_games": all_games_json,
            "profile_name": profile_for_menu.as_deref().unwrap_or(""),
            "profiles": config::list_profiles(&dir_for_menu),
            "clip_rec": clip_flag_menu.load(Ordering::Relaxed),
            "clip_frames": clip_frames_len,
            "recording_cfg": settings.recording.to_value(),
            "recording_state": rec_ui_menu.lock().map(|g| g.to_json()).unwrap_or(Value::Null),
            "recording_caps": rec_caps_menu.lock().map(|g| g.to_json()).unwrap_or(Value::Null),
            "recording_dir": settings.recording.resolve_output_dirs(&dir_for_menu).0.to_string_lossy().into_owned(),
            "replay_dir": settings.recording.resolve_output_dirs(&dir_for_menu).1.to_string_lossy().into_owned(),
            "crash_count": crash_count,
            "last_crash_summary": last_crash_summary,
            "discord_rpc": settings.discord_rpc,
            "discord_app_id": settings.discord_app_id,
            "discord_status": discord_rpc.status_text(),
            "cache_mb": last_cache_mb,
            "cache_clear_pending": settings.clear_cache_next_boot,
            "storage_clear_pending": settings.clear_storage_next_boot,
            "browser_speed": {
                "disable_win_occlusion": settings.bs_disable_occlusion,
                "enable_quic": settings.bs_quic,
                "enable_zero_copy": settings.bs_zero_copy,
                "media_cache_mb": settings.bs_media_cache_mb,
            },
            "saved_auth": auth::has_saved_auth_at(&auth_for_menu),
            "burst_summary": last_burst_summary,
            "fast_cors_stats": ({ let (h, ms) = features::fast_cors::stats(); json!({ "hits": h, "saved_ms": ms }) }),
            "fast_cors_hosts": features::fast_cors::list_hosts(),
            "hotkeys": settings.hotkeys.to_value(),
            "pad_use": settings.padmap.pad,
            "storage_rot": settings.storage_rot.to_value(),
            "media_total_mb": features::storage_rot::media_mb_now(&dir_for_menu, &settings.recording.resolve_output_dirs(&dir_for_menu).0),
            "notify": settings.notify.to_value(),
            "defender_cmd": "Add-MpPreference -ExclusionPath '%LOCALAPPDATA%\\BrowserGameLauncher\\WebView2'",
        });
        native_host::menu(&payload);
    };

    let spawn_diag_scan = |webview_dir: PathBuf, log_dir: PathBuf, proxy: EventLoopProxy<UserEvent>| {
        std::thread::spawn(move || {
            let cache_mb = winutil::dir_size_bytes(&webview_dir.join("EBWebView").join("Default").join("Cache"))
                / (1024 * 1024);
            let mut burst = winutil::recent_burst_summary(&log_dir);
            // ゲームデータ（IndexedDB / WebStorage）の大きさ
            let iso = webview_dir.parent().map(|p| p.join("udf_isolated")).unwrap_or_default();
            burst["storage_mb"] = json!(winutil::webview_storage_bytes(&webview_dir, &iso) / (1024 * 1024));
            let _ = proxy.send_event(UserEvent::Diag { cache_mb, burst });
        });
    };

    let spawn_icon_fetch_batch = |dir: PathBuf, targets: Vec<config::GameEntry>, proxy: EventLoopProxy<UserEvent>| {
        if targets.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            for g in targets {
                let meta = icon_fetch::fetch_game_meta(&dir, &g);
                if (meta.icon_url.is_some() || meta.title.is_some())
                    && proxy
                        .send_event(UserEvent::IconFetched {
                            host: g.host,
                            id: g.id,
                            icon_url: meta.icon_url,
                            title: meta.title,
                        })
                        .is_err()
                {
                    break;
                }
            }
        });
    };

    // PC 版ゲームの公式の題名を公開ページから取る（自動で付けた名前のままのゲームだけ）
    let spawn_pc_title_fetch = |targets: Vec<(String, String)>, proxy: EventLoopProxy<UserEvent>| {
        if targets.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            let titles = icon_fetch::fetch_pc_game_titles(&targets);
            if !titles.is_empty() {
                let _ = proxy.send_event(UserEvent::PcTitlesFetched { titles });
            }
        });
    };

    let purge_all_memory = |sessions: &[Session], critical: bool| {
        features::perf_diag::note_mem_event();
        for s in sessions {
            if let Some(c) = s.core.as_ref() {
                purge_webview_memory(c, critical);
            }
        }
        if critical {
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(400));
                let _ = mem::trim_process_tree_memory();
            });
        }
    };

    event_loop.run(move |event, elwt, control_flow| {
        *control_flow = ControlFlow::Wait;
        // 分離ウィンドウのページからの操作対象は、その IPC を処理している間だけ有効
        window_detach::set_ctx_sid(None);
        match event {
            Event::UserEvent(ue) => match ue {
                UserEvent::Notice(msg) => {
                    // v1.1.0：タイトルだけでなく通知にも出す（DNS クリアの結果など）
                    if msg.starts_with("スクショを保存") {
                        features::storage_rot::maybe_cleanup_async(&dir, &settings.recording.resolve_output_dirs(&dir).0, &settings.storage_rot);
                    }
                    native_host::toast(&msg, None, 5000, msg.starts_with('⚠'));
                    notice = Some((msg, Instant::now() + Duration::from_secs(6)));
                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                }
                UserEvent::NavHost { from, on_game, uri } => {
                    if let WebViewId::Session(sid) = from {
                        if let Some(sess) = sessions.iter_mut().find(|s| s.sid == sid) {
                            let is_external = sess.entry.as_ref().map(|g| !g.is_dmm()).unwrap_or(false);
                            sess.on_game_host = is_external || on_game;
                            // 手で読み直したときも「読み直したばかり」にする（予防の読み直しがすぐ重ならないように）
                            sess.fresh_at = Instant::now();
                            // 入力欄にカーソルがあるまま読み直すと、割り当てが止まったままになる
                            features::padmap::set_typing(false);
                            sess.last_applied_zoom.set(-1.0);
                            sess.last_applied_perf.borrow_mut().clear();
                            if is_external {
                                sess.unregistered_game = false;
                            } else if on_game {
                                if let Some((host, id)) = config::parse_game_input(&uri, config::HOST_DMM) {
                                    let need_switch = sess
                                        .entry
                                        .as_ref()
                                        .map(|g| !(g.id == id && g.host == host))
                                        .unwrap_or(true);
                                    if need_switch {
                                        if let Some(found) = games.iter().find(|g| g.id == id && g.host == host).cloned() {
                                            let (ew, eh) = found.effective_size();
                                            sess.cur_w = ew;
                                            sess.cur_h = eh;
                                            sess.cur_ox = found.offset_x;
                                            sess.cur_oy = found.offset_y;
                                            sess.muted = found.muted;
                                            sess.volume = found.volume;
                                            settings.last_game_key = found.key();
                                            settings.save(&dir);
                                            sess.entry = Some(found);
                                            sess.unregistered_game = false;
                                        } else {
                                            let (kw, kh, kox) = config::known_game_metrics(&id);
                                            let tmp = config::GameEntry::new_basic(
                                                id.clone(),
                                                id,
                                                host.to_string(),
                                                kw,
                                                kh,
                                                kox,
                                            );
                                            let (ew, eh) = tmp.effective_size();
                                            sess.cur_w = ew;
                                            sess.cur_h = eh;
                                            sess.cur_ox = tmp.offset_x;
                                            sess.cur_oy = 0;
                                            sess.entry = Some(tmp);
                                            sess.unregistered_game = true;
                                        }
                                    }
                                }
                            } else {
                                sess.unregistered_game = false;
                                session_stalls.remove(&sid);
                            }
                            // ゲームごとの「裏でも動かす」の設定が全体の設定より優先（移動した先のゲームの設定で当て直す）
                            if let Some(c) = sess.core.as_ref() {
                                set_webview_focus_emulation(c, settings.effective_keep_bg_active(sess.entry.as_ref()));
                            }
                        }
                        apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                        if active_sid_of(view_mode) == Some(sid) || view_mode == ViewMode::MultiView {
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            if view_mode == ViewMode::MultiView {
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                            }
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                    }
                }
                UserEvent::Usage(u) => {
                    runtime_opt::set_vram_usage(u.vram_used_mb, u.vram_budget_mb);
                    let _ = watch_tx.send(WatchCmd::NoteCpu(u.top_core_percent));
                    watch::set_pc_cpu(u.cpu_percent);
                    if u.processes > last_proc_count && settings.volume < 100 {
                        spawn_volume_apply(settings.volume, 200, settings.master_volume_internal);
                    }
                    last_proc_count = u.processes;
                    usage_tick += 1;
                    if usage_tick % 12 == 1 {
                        let _ = watch_tx.send(WatchCmd::UsageLog(json!({
                            "mb": u.private_mb,
                            "procs": u.processes,
                            "cpu": (u.cpu_percent * 10.0).round() / 10.0,
                            "top_core": (u.top_core_percent * 10.0).round() / 10.0,
                            "boosted": u.boosted,
                            "boost_failed": u.boost_failed,
                        })));
                    }
                    let cur_mb = u.private_mb;
                    let cur_procs = u.processes;
                    last_usage = Some(u);
                    // リプレイバッファの RAM（64〜1024 MB）をゲームのメモリリークと誤検知しないよう差し引いて判定する
                    let game_mb = memory_opt::game_ram_mb(cur_mb, recorder.ui_state().replay_memory_mb as u64);
                    features::perf_diag::update_net(watch::worst_avg_ms());

                    if settings.mem_gc_mins > 0
                        && !sessions.is_empty()
                        && last_mem_gc.elapsed() >= Duration::from_secs(settings.mem_gc_mins * 60)
                    {
                        // マルチゲーム同時に GC/メモリ圧迫通知を走らせてカクつくのを防ぐため、1セッションずつ交代で掃除する。
                        // 遊んでいる画面のゲームには送らない（送れないときは次の見回りでまた試す）
                        let idle = features::idle::idle_secs();
                        let n = sessions.len();
                        let pick = (0..n)
                            .map(|k| (gc_session_cursor + k) % n)
                            .find(|&i| memory_opt::periodic_gc_ok(memory_opt::is_backgrounded(sessions[i].sid), idle));
                        if let Some(idx) = pick {
                            last_mem_gc = Instant::now();
                            gc_session_cursor = idx.wrapping_add(1);
                            if let Some(c) = sessions[idx].core.as_ref() {
                                features::perf_diag::note_mem_event();
                                purge_webview_memory(c, false);
                            }
                        }
                    }

                    let eff_mem_limit = if settings.mem_limit_mb == 0 {
                        0
                    } else {
                        settings
                            .mem_limit_mb
                            .saturating_mul((sessions.len() as u64).max(1))
                            .min(32_000)
                    };
                    features::perf_diag::update_mem(game_mb, eff_mem_limit);
                    if eff_mem_limit > 0 && !sessions.is_empty() {
                        if game_mb >= eff_mem_limit {
                            let can_limit_gc = last_mem_limit_gc
                                .map(|t| t.elapsed() >= Duration::from_secs(120))
                                .unwrap_or(true);
                            if can_limit_gc {
                                last_mem_limit_gc = Some(Instant::now());
                                last_mem_gc = Instant::now();
                                purge_all_memory(&sessions, false);
                                notice = Some((
                                    format!("メモリが {cur_mb} MB に達したため自動メモリ解放を実行しました"),
                                    Instant::now() + Duration::from_secs(5),
                                ));
                            } else if last_mem_limit_gc
                                .map(|t| t.elapsed() >= Duration::from_secs(15))
                                .unwrap_or(false)
                            {
                                // 録画・リプレイ待機中のゲームは読み直さない（ほかの自動の読み直しと同じ）。そのときは下の知らせだけ出す
                                let busy = target_sid_for_focus(view_mode, focused_sid, &sessions).map(|id| recorder.is_busy_for_sid(id)).unwrap_or(false);
                                if settings.mem_auto_reload && !busy {
                                    let can_reload = last_auto_reload
                                        .map(|t| t.elapsed() >= AUTO_RELOAD_GAP)
                                        .unwrap_or(true);
                                    if can_reload {
                                        last_auto_reload = Some(Instant::now());
                                        last_mem_limit_gc = Some(Instant::now());
                                        if let Some(sess) = target_sid_for_focus(view_mode, focused_sid, &sessions)
                                            .and_then(|id| sessions.iter().find(|x| x.sid == id))
                                        {
                                            let _ = watch_tx.send(WatchCmd::Reload {
                                                sid: sess.sid,
                                                by: "auto_mem_limit".into(),
                                                usage: json!({ "mb": cur_mb, "procs": cur_procs }),
                                            });
                                            if let Some(c) = sess.core.as_ref() {
                                                unsafe { let _ = c.Reload(); }
                                            }
                                        }
                                        notice = Some((
                                            format!("メモリが {cur_mb} MB を超えたため安全に自動リフレッシュしました"),
                                            Instant::now() + Duration::from_secs(6),
                                        ));
                                    }
                                } else {
                                    let can_alert = last_mem_alert
                                        .map(|t| t.elapsed() >= Duration::from_secs(180))
                                        .unwrap_or(true);
                                    if can_alert {
                                        last_mem_alert = Some(Instant::now());
                                        mem_alert_shown = true;
                                        if let Some(_sess) = active_sid_of(view_mode)
                                            .and_then(|id| sessions.iter().find(|x| x.sid == id))
                                        {
                                            native_host::mem_alert(cur_mb, eff_mem_limit);
                                            alert_flash(&sessions, None);
                                        }
                                    }
                                }
                            }
                        } else if mem_alert_shown && cur_mb + 150 < eff_mem_limit {
                            mem_alert_shown = false;
                            if let Some(_sess) = active_sid_of(view_mode)
                                .and_then(|id| sessions.iter().find(|x| x.sid == id))
                            {
                                {}
                            }
                        }
                    } else if mem_alert_shown {
                        mem_alert_shown = false;
                        if let Some(_sess) = active_sid_of(view_mode)
                            .and_then(|id| sessions.iter().find(|x| x.sid == id))
                        {
                            {}
                        }
                    }

                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                }
                UserEvent::Stalls(st_map) => {
                    for sid in st_map.keys() {
                        if !session_stalls.contains_key(sid) && sessions.iter().any(|s| s.sid == *sid && s.on_game_host) {
                            alert_flash(&sessions, Some(*sid));
                        }
                    }
                    session_stalls = st_map
                        .into_iter()
                        .filter(|(sid, _)| sessions.iter().any(|s| s.sid == *sid && s.on_game_host))
                        .collect();
                    if auto_reload_secs > 0 {
                        if let Some((&st_sid, &st)) = session_stalls
                            .iter()
                            .filter(|(_, s)| s.secs >= auto_reload_secs)
                            .max_by_key(|(_, s)| s.secs)
                        {
                            let can_reload = last_auto_reload
                                .map(|t| t.elapsed() >= AUTO_RELOAD_GAP)
                                .unwrap_or(true);
                            if can_reload {
                                last_auto_reload = Some(Instant::now());
                                let u_json = last_usage
                                    .as_ref()
                                    .map(|u| json!({ "mb": u.private_mb, "procs": u.processes }))
                                    .unwrap_or(Value::Null);
                                let _ = watch_tx.send(WatchCmd::Reload {
                                    sid: st_sid,
                                    by: "auto_stall".into(),
                                    usage: u_json,
                                });
                                if let Some(sess) = sessions.iter().find(|x| x.sid == st_sid) {
                                    if let Some(c) = sess.core.as_ref() {
                                        unsafe { let _ = c.Reload(); }
                                    }
                                    notice = Some((
                                        format!("「{}」の通信が {} 秒返らなかったため自動で読み直しました", sess.label(), st.secs),
                                        Instant::now() + Duration::from_secs(6),
                                    ));
                                }
                            }
                        }
                    }
                    if view_mode == ViewMode::MultiView {
                        push_launcher(
                            &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                            focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                        );
                    }
                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                }
                UserEvent::LoadProgress(lp) => {
                    session_loads = lp;
                    refresh_loading_hud(main_hwnd, view_mode, &sessions, &session_loads, &settings, boss_hidden || hidden_in_tray);
                }
                UserEvent::BrowsePicked { kind, path } => {
                    let pstr = path.to_string_lossy().into_owned();
                    match kind {
                        "pc_exe" => {
                            native_host::launcher_pc_fill_exe(pstr);
                        }
                        "pc_ext_exe" => {
                            native_host::launcher_pc_fill_ext(pstr);
                        }
                        "rec_dir" => {
                            settings.recording.output_dir = pstr;
                            settings.save(&dir);
                        }
                        "mirror" => {
                            settings.kit.mirror_dir = pstr;
                            settings.save(&dir);
                            run_mirror(&dir, &settings.kit.mirror_dir, &proxy);
                        }
                        "ffmpeg" => {
                            settings.recording.ffmpeg_path = Some(pstr);
                            settings.save(&dir);
                            let px = proxy.clone();
                            recorder.probe_async(settings.recording.ffmpeg_path.clone(), move |c| {
                                let _ = px.send_event(UserEvent::Recorder(recorder::RecorderEvent::CapabilitiesUpdated(c)));
                            });
                        }
                        _ => {}
                    }
                    if menu_open {
                        push_menu(
                            &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                            boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                            crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                            &last_burst_summary, &last_usage, &latest_release,
                        );
                    }
                }
                UserEvent::Recorder(rev) => {
                    if matches!(rev, recorder::RecorderEvent::Saved { .. } | recorder::RecorderEvent::Error(_)) && !solo_recs.is_empty() {
                        let before = solo_recs.len();
                        solo_recs.retain(|_, (at, r)| r.ui_state().is_recording || at.elapsed() < Duration::from_secs(5));
                        if solo_recs.len() != before {
                            recorder::set_solo_recs(solo_recs.iter().map(|(sid, (_, r))| (*sid, r.muted_arc())).collect());
                        }
                    }
                    match rev {
                    recorder::RecorderEvent::StatusChanged(_st) => {
                        {
                            let st = recorder.ui_state();
                            sidekit::set_recording(st.is_recording || st.replay_active || !solo_recs.is_empty());
                            if !st.is_recording && pc_rec_id.is_some() {
                                pc_rec_id = None;
                                let (td, _, _) = watch::now_local_hm();
                                native_host::launcher_pc_data(pc_store.to_ui_json(
                                    &pc_running,
                                    pc_rec_id.as_deref(),
                                    pc_upscale_id.as_deref(),
                                    &td,
                                ));
                            }
                        }
                        // 録画・リプレイ待機が始まった／終わったら、消音のかけ方を合わせ直す
                        apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        if menu_open {
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        if view_mode == ViewMode::MultiView {
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                        }
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    recorder::RecorderEvent::CapabilitiesUpdated(_) => {
                        if menu_open {
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                    }
                    recorder::RecorderEvent::Notice(msg) => {
                        notice = Some((msg.clone(), Instant::now() + Duration::from_secs(6)));
                        {
                            native_host::toast(&(msg), None, 5000, false);
                        }
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    recorder::RecorderEvent::Error(msg) => {
                        notice = Some((format!("⚠️ {msg}"), Instant::now() + Duration::from_secs(7)));
                        {
                            native_host::toast(&(format!("⚠️ {msg}")), None, 6500, true);
                        }
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    recorder::RecorderEvent::Saved { is_replay, filename, duration_secs, size_bytes, .. } => {
                        let mb = (size_bytes as f64) / (1024.0 * 1024.0);
                        let sec_r = duration_secs.round().max(1.0) as u32;
                        let msg = if is_replay {
                            format!("↺ リプレイを保存しました（直前 {sec_r} 秒 / {filename} / {mb:.1} MB）")
                        } else {
                            format!("🎬 録画を保存しました（{filename} / {sec_r} 秒 / {mb:.1} MB）")
                        };
                        let which = if is_replay { "replays" } else { "recordings" };
                        notice = Some((msg.clone(), Instant::now() + Duration::from_secs(6)));
                        features::storage_rot::maybe_cleanup_async(&dir, &settings.recording.resolve_output_dirs(&dir).0, &settings.storage_rot);
                        {
                            native_host::toast(&(msg), Some(("📂 フォルダを開く".to_string(), json!({ "t": "open_dir", "which": which }))), 5000, false);
                        }
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        if view_mode == ViewMode::MultiView {
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                        }
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                }
                }
                UserEvent::ProcFailed { from, kind, reason, code } => {
                    let _ = watch_tx.send(WatchCmd::Write(
                        "process_failed",
                        json!({ "kind": kind, "reason": reason, "code": code }),
                    ));
                    if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED.0
                        || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE.0
                        || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED.0
                        || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED.0
                    {
                        if let WebViewId::Session(sid) = from {
                            app_layout::stop_recorders_of(&recorder, &solo_recs, sid, sessions.iter().any(|s| s.sid != sid), false);
                        } else if recorder.ui_state().is_recording {
                            recorder.stop_recording();
                        }
                        let kind_label = if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED.0 {
                            "描画プロセス終了"
                        } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE.0 {
                            "描画プロセス応答なし"
                        } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED.0 {
                            "GPUプロセス終了"
                        } else {
                            "ブラウザ本体終了"
                        };
                        let is_gpu = kind == COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED.0;
                        let is_unresp = kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE.0;
                        // v1.0 7章 1 層目：GPU 終了は設定で自動復旧、応答なしは自動読み直しの設定のときだけ読み直す
                        let do_reload = if is_gpu {
                            settings.freeze_guard.auto_recover_gpu_exit
                        } else if is_unresp {
                            settings.freeze_guard.draw_hang_auto_reload
                        } else {
                            true
                        };
                        // v1.0 8章⑤：ANGLE を変えたゲームが起動直後に落ちたら標準へ戻す
                        let mut angle_reset: Option<String> = None;
                        if let WebViewId::Session(sid) = from {
                            if is_gpu || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED.0 {
                                if let Some(sess) = sessions.iter().find(|s| s.sid == sid) {
                                    if let Some(e) = sess.entry.as_ref() {
                                        if runtime_opt::should_fallback_angle(&e.runtime_opt.angle_backend, sess.spawned_at.elapsed().as_secs()) {
                                            let (eid, ehost, old) = (e.id.clone(), e.host.clone(), e.runtime_opt.angle_backend.clone());
                                            if let Some(g) = games.iter_mut().find(|g| g.id == eid && g.host == ehost) {
                                                g.runtime_opt.angle_backend = "default".into();
                                                config::save_games(&dir, &games);
                                            }
                                            let _ = watch_tx.send(WatchCmd::Write("angle_fallback", json!({ "game": eid, "from": old })));
                                            angle_reset = Some(old);
                                        }
                                    }
                                }
                            }
                        }
                        let mut gpu_soft = false;
                        let target_name = if let WebViewId::Session(sid) = from {
                            if let Some(sess) = sessions.iter_mut().find(|s| s.sid == sid) {
                                let shown = match sess.detached_win {
                                    Some(_) => window_detach::is_shown(sess.sid),
                                    None if hidden_in_tray || window.is_minimized() => false,
                                    None => match view_mode {
                                        ViewMode::Single(id) => id == sess.sid,
                                        ViewMode::MultiView => true,
                                        ViewMode::Launcher => false,
                                    },
                                };
                                // #55 GPU だけが落ちたときは読み直さず、見え方を付け直して描画が戻るのを待つ
                                gpu_soft = do_reload && is_gpu && !gpu_recover.is_pending(sid) && freeze_guard::GpuRecover::can_wait(shown, sess.fps_updated_at, Instant::now());
                                if gpu_soft {
                                    let _ = sess.webview.set_visible(false);
                                    let _ = sess.webview.set_visible(true);
                                    unsafe {
                                        let _ = wry::WebViewExtWindows::controller(&sess.webview).NotifyParentWindowPositionChanged();
                                    }
                                    gpu_recover.start(sid, Instant::now());
                                    let _ = watch_tx.send(WatchCmd::Write("gpu_soft_recover", json!({ "sid": sid })));
                                } else if do_reload {
                                    gpu_recover.forget(sid);
                                    if let Some(c) = sess.core.as_ref() {
                                        unsafe { let _ = c.Reload(); }
                                    }
                                    sess.fresh_at = Instant::now();
                                }
                                sess.label()
                            } else {
                                "ゲーム".to_string()
                            }
                        } else {
                            "ランチャー".to_string()
                        };
                        crash_count = crash_count.saturating_add(1);
                        last_crash_summary = format!("{target_name}: {kind_label} (code={code})");
                        let msg = if let Some(old) = &angle_reset {
                            format!("ANGLE「{old}」で起動できなかったため標準（d3d11）に戻しました。いったん停止してから起動し直してください")
                        } else if gpu_soft {
                            format!("⚠️「{target_name}」で{kind_label}が発生したため、読み直さずに描画をつなぎ直しました（累計 {crash_count} 回）")
                        } else if do_reload {
                            format!("⚠️「{target_name}」で{kind_label}が発生したため自動復旧しました（累計 {crash_count} 回）")
                        } else {
                            format!("⚠️「{target_name}」で{kind_label}が発生しました。止まったままなら F5 で読み直してください（累計 {crash_count} 回）")
                        };
                        notice = Some((msg.clone(), Instant::now() + Duration::from_secs(8)));
                        {
                            native_host::toast(&(msg), Some(("📂 ログを開く".to_string(), json!({ "t": "open_dir", "which": "logs" }))), 8500, false);
                        }
                        if menu_open {
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                }
                UserEvent::Feature(fe) => match fe {
                    features::FeatureEvent::HudStats(stats) => {
                        hud_stats.clear();
                        for st in stats {
                            hud_stats.insert(st.sid, st);
                        }
                        let rec_now = recorder.ui_state();
                        let tiles: Vec<Value> = sessions
                            .iter()
                            .map(|s| {
                                let (stage, soft) = memory_opt::stage_of(s.sid);
                                let st = hud_stats.get(&s.sid);
                                json!({
                                    "sid": s.sid,
                                    "ram_mb": st.map(|x| x.ws_mb).unwrap_or(0),
                                    "private_mb": st.map(|x| x.private_mb).unwrap_or(0),
                                    "procs": st.map(|x| x.procs).unwrap_or(0),
                                    "badge": features::hud::badge_for(stage, soft, false),
                                    "detached": s.detached_win.is_some(),
                                })
                            })
                            .collect();
                        let payload = json!({
                            "enabled": settings.v08.perf_hud_enabled,
                            "tiles": tiles,
                            "total_mb": last_usage.as_ref().map(|u| u.private_mb).unwrap_or(0),
                            "vram_mb": last_usage.as_ref().map(|u| u.vram_used_mb).unwrap_or(0),
                            "vram_budget_mb": last_usage.as_ref().map(|u| u.vram_budget_mb).unwrap_or(0),
                            "dropped": if rec_now.is_recording || rec_now.replay_active { rec_now.dropped_frames } else { 0 },
                            "idle_saver": features::idle::is_active(),
                            "detached_windows": window_detach::count(),
                        });
                        if let Some(_lwv) = launcher_wv.as_ref() {
                            native_host::hud(payload);
                        }
                        // 分離ウィンドウはタイトルに RAM と状態を出す
                        for w in window_detach::snapshot() {
                            if let Some(s) = sessions.iter().find(|s| s.sid == w.active) {
                                let (stage, soft) = memory_opt::stage_of(s.sid);
                                let ram = hud_stats.get(&s.sid).map(|x| x.private_mb).unwrap_or(0);
                                let extra = if w.tabs.len() >= 2 { format!("（タブ {} 件）", w.tabs.len()) } else { String::new() };
                                window_detach::set_title(
                                    w.id,
                                    &format!("{}{extra} ・ RAM {ram} MB ・ {} - ブラゲランチャー 分離ウィンドウ", s.label(), features::hud::badge_for(stage, soft, false)),
                                );
                            }
                        }
                    }
                    features::FeatureEvent::AlertColor { sid, rule, rgb } if rule == features::still::PROBE_RULE => {
                        let ch = features::still::feed(still_watch.entry(sid).or_default(), sid, rgb);
                        if ch != features::still::Change::None {
                            if ch == features::still::Change::Moved {
                                sidekit::flash(sid);
                            }
                            if view_mode == ViewMode::MultiView {
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                            }
                        }
                    }
                    features::FeatureEvent::AlertColor { sid, rule, rgb } => {
                        let Some(r) = settings.v08.alerts.get(rule).cloned() else { return };
                        let now = app_started.elapsed().as_secs();
                        let fired = alert_color.entry((sid, rule)).or_default().feed(rgb, r.threshold, now, r.cooldown_sec);
                        if fired {
                            let _ = watch_tx.send(WatchCmd::Write("alert_rgb", json!({ "sid": sid, "rule": rule, "rgb": rgb })));
                            let _ = proxy.send_event(UserEvent::Feature(features::FeatureEvent::AlertFire { sid, rule, kind: "color" }));
                        }
                    }
                    features::FeatureEvent::AlertImage { sid, rule, grid } => {
                        // 撮っている間にルールが消されて番号がずれたときは捨てる
                        let Some(r) = settings.v08.alerts.get(rule).filter(|r| r.kind == "image").cloned() else { return };
                        if r.reference.is_empty() {
                            // 最初の 1 枚を見本にする
                            if let Some(m) = settings.v08.alerts.get_mut(rule) {
                                m.reference = grid;
                            }
                            settings.save(&dir);
                            native_host::toast("🖼 今の見た目を覚えました。いったん変わって、またこの見た目になったら知らせます", None, 6000, false);
                            return;
                        }
                        let now = app_started.elapsed().as_secs();
                        let diff = features::alerts::grid_diff(&r.reference, &grid);
                        if alert_image.entry((sid, rule)).or_default().feed(diff, r.threshold, now, r.cooldown_sec) {
                            let _ = proxy.send_event(UserEvent::Feature(features::FeatureEvent::AlertFire { sid, rule, kind: "image" }));
                        }
                    }
                    features::FeatureEvent::AlertFire { sid, rule, kind } => {
                        let Some(r) = settings.v08.alerts.get(rule).cloned() else { return };
                        {
                            let game = sessions.iter().find(|s| s.sid == sid).map(|s| s.label()).unwrap_or_default();
                            let label = if !r.label.is_empty() {
                                r.label.clone()
                            } else if kind == "image" {
                                "見本と同じ見た目になりました".to_string()
                            } else {
                                "画面が変わりました".to_string()
                            };
                            let text = format!("【{game}】{label}");
                            tray.notify("ブラゲランチャー", &text);
                            notify_event(&settings, "alert", &text, None, 8000);
                            notice = Some((format!("🔔 {text}"), Instant::now() + Duration::from_secs(8)));
                            alert_flash(&sessions, Some(sid));
                            alert_replay(&mut recorder, &settings, sessions.iter().find(|s| s.sid == sid));
                            if view_mode == ViewMode::MultiView {
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                            }
                            let _ = watch_tx.send(WatchCmd::Write("alert", json!({ "sid": sid, "rule": rule, "kind": kind })));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                    }
                    features::FeatureEvent::JobDone { kind, ok, message, path } => {
                        let label = match kind.as_str() {
                            "trim" => "切り出し",
                            "compress" => "Discord 向け圧縮",
                            "stitch" => "スクショの結合",
                            _ => "処理",
                        };
                        // #40：Discord 向けに縮めたファイルはクリップボードへ入れる（そのまま Ctrl+V で貼れる）
                        let copied = ok && kind == "compress" && path.as_deref().map(winutil::copy_file_to_clipboard).unwrap_or(false);
                        let msg = if copied {
                            format!("{label}が終わりました：{message}（ファイルをコピーしたので Discord に Ctrl+V で貼れます）")
                        } else if ok {
                            format!("{label}が終わりました：{message}")
                        } else {
                            format!("{label}に失敗しました：{message}")
                        };
                        notice = Some((msg.clone(), Instant::now() + Duration::from_secs(6)));
                        let _ = watch_tx.send(WatchCmd::Write("gallery_job", json!({ "kind": kind, "ok": ok, "path": path })));
                        if let Some(_lwv) = launcher_wv.as_ref() {
                            let list = features::gallery::list_with_favs(&media_dirs_for(&settings, &dir, &clip_dir, &shot_dir), 300, Some(&dir));
                            {
                                native_host::gallery_job(&msg);
                                native_host::gallery(json!({ "items": list, "ffmpeg": recorder.capabilities().ffmpeg_exe.is_some() }));
                                let _ = ok;
                            };
                        }
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    features::FeatureEvent::OcrText(res) => {
                        let (msg, text) = match res {
                            Ok(t) if !t.trim().is_empty() => {
                                let copied = features::ocr::copy_text_to_clipboard(&t);
                                (
                                    if copied {
                                        format!("📝 {} 文字を読み取り、クリップボードへ入れました", t.chars().count())
                                    } else {
                                        format!("📝 {} 文字を読み取りました（クリップボードへは入れられませんでした）", t.chars().count())
                                    },
                                    t,
                                )
                            }
                            Ok(_) => ("📝 文字が見つかりませんでした".to_string(), String::new()),
                            Err(e) => (format!("📝 {e}"), String::new()),
                        };
                        notice = Some((msg.clone(), Instant::now() + Duration::from_secs(6)));
                        if let Some(s) = target_sid_for_focus(view_mode, focused_sid, &sessions).and_then(|id| sessions.iter().find(|s| s.sid == id)) {
                            let preview: String = text.chars().take(200).collect();
                            let body = if preview.is_empty() { msg.clone() } else { format!("{msg}\n{preview}") };
                            // v1.4.0（C-03）読み取った文字で Google・Wiki・翻訳
                            let (gname, wiki) = s.entry.as_ref().map(|g| (g.name.clone(), g.wiki_search.clone())).unwrap_or_default();
                            let acts: Vec<(String, Value)> = features::ocr::lookup_links(&text, &gname, &wiki)
                                .into_iter()
                                .map(|(label, url)| (label, json!({ "t": "open_url", "url": url })))
                                .collect();
                            native_host::toast_multi(&body, acts, 15000, false);
                        }
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    features::FeatureEvent::DisplayWake => {
                        // v1.0 7章 3 層目：表示中の WebView2 の見え方だけ付け直す（読み直しはしない）
                        if settings.freeze_guard.resync_on_display_wake {
                            let mut n = 0;
                            for s in &sessions {
                                let shown = match s.detached_win {
                                    Some(_) => window_detach::is_shown(s.sid),
                                    None => match view_mode {
                                        ViewMode::Single(id) => id == s.sid,
                                        ViewMode::MultiView => true,
                                        ViewMode::Launcher => false,
                                    },
                                };
                                if shown {
                                    let _ = s.webview.set_visible(false);
                                    let _ = s.webview.set_visible(true);
                                    unsafe {
                                        let _ = wry::WebViewExtWindows::controller(&s.webview).NotifyParentWindowPositionChanged();
                                    }
                                    n += 1;
                                }
                            }
                            let _ = watch_tx.send(WatchCmd::Write("display_wake_resync", json!({ "views": n })));
                        }
                    }
                    features::FeatureEvent::BenchTick => {
                        let Some(b) = bench.as_mut() else { return };
                        if b.finished {
                            return;
                        }
                        if b.in_measure() {
                            let t = b.elapsed() - features::bench::WARMUP_SECS;
                            let total = last_usage.as_ref().map(|u| u.private_mb).unwrap_or(0);
                            for s in &sessions {
                                b.samples.push(features::bench::Sample {
                                    t,
                                    sid: s.sid,
                                    game: s.label(),
                                    fps: s.last_fps as u32,
                                    total_ram_mb: total,
                                    game_ram_mb: hud_stats.get(&s.sid).map(|x| x.private_mb).unwrap_or(0),
                                });
                            }
                        } else if b.done() {
                            b.finished = true;
                            let (date, h, m) = watch::now_local_hm();
                            let stamp = format!("{}_{h:02}{m:02}", date.replace('-', ""));
                            let msg = match features::bench::write_csv(&log_dir, &b.samples, &stamp) {
                                Ok(p) => format!("ベンチマーク完了：{}", p.display()),
                                Err(e) => format!("ベンチマークの保存に失敗しました：{e}"),
                            };
                            let _ = watch_tx.send(WatchCmd::Write("benchmark", json!({ "message": msg, "samples": b.samples.len() })));
                            notice = Some((msg, Instant::now() + Duration::from_secs(10)));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            settings.launch_new_window = bench_orig_new_window;
                            unsafe {
                                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                                    Some(windows::Win32::Foundation::HWND(main_hwnd as *mut _)),
                                    windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                                    windows::Win32::Foundation::WPARAM(0),
                                    windows::Win32::Foundation::LPARAM(0),
                                );
                            }
                        }
                    }
                },
                UserEvent::DragPoll => {
                    if let Some(sid) = window_detach::drag_tracker::dragging_sid() {
                        if let (Some(cur), Some((main_rect, thr))) = (
                            window_detach::drag_tracker::cursor_pos(),
                            window_detach::drop_main_rect(main_hwnd, settings.window_detach.drag_out_threshold_px),
                        ) {
                            let from_win = sessions.iter().find(|s| s.sid == sid).and_then(|s| s.detached_win);
                            let hint: &'static str = match window_detach::drag_tracker::classify(
                                cur,
                                main_rect,
                                &window_detach::window_rects(),
                                thr,
                            ) {
                                window_detach::DropTarget::MainWindow => if from_win.is_some() { "redock" } else { "reorder" },
                                window_detach::DropTarget::Detached(id) => if from_win == Some(id) { "stay" } else { "merge" },
                                window_detach::DropTarget::NewWindow => if settings.window_detach.enabled { "detach" } else { "stay" },
                            };
                            if hint != last_drag_hint {
                                last_drag_hint = hint;
                                native_host::drag_hint(hint);
                            }
                        }
                    }
                }
                UserEvent::Tick => {
                    {
                        pad_rects.retain(|id, _| sessions.iter().any(|s| s.sid == *id));
                        if pad_editor_sid.is_some_and(|id| !sessions.iter().any(|s| s.sid == id)) {
                            pad_editor_sid = None;
                            features::padmap::set_capture(false);
                            if pad_gpu_hold {
                                pad_gpu_hold = false;
                                gpu_runtime_paused = false;
                                sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            }
                        }
                        features::padmap::set_game(&focus_target(view_mode, focused_sid, &sessions).and_then(|id| sessions.iter().find(|s| s.sid == id)).map(|s| s.key()).unwrap_or_default());
                        // v1.0 7章・8章の見回り
                        runtime_opt::set_cap_config(&settings.runtime_opt);
                        let live_now: Vec<usize> = sessions.iter().map(|s| s.sid).collect();
                        isolated_envs.retain(|id, _| sessions.iter().any(|s| s.entry.as_ref().map(|g| &g.id) == Some(id)));
                        if sessions.is_empty() {
                            // 全ゲーム停止：共有の WebView2 環境を手放して、次の起動で GPU プロセスを新しくする
                            if shared_env.is_some() {
                                shared_env = None;
                            }
                            hang_watch.disarm();
                        }
                        let idle_now = features::idle::idle_secs();
                        let rec_now = recorder.ui_state();
                        let any_rec = rec_now.is_recording || rec_now.replay_active || recorder::solo_count() > 0;
                        if settings.freeze_guard.draw_hang_detect_enabled {
                            let active = target_sid_for_focus(view_mode, focused_sid, &sessions).filter(|id| {
                                sessions.iter().any(|s| {
                                    s.sid == *id
                                        && s.on_game_host
                                        && (s.detached_win.map(|_| window_detach::is_shown(*id)).unwrap_or(!window.is_minimized() && !hidden_in_tray))
                                })
                            });
                            match active {
                                Some(sid) if is_focused && idle_now < 3 && !recorder.is_busy_for_sid(sid) => {
                                    hang_watch.on_input(sid, Instant::now());
                                }
                                None => hang_watch.disarm(),
                                _ => {}
                            }
                            if let Some(sid) = active {
                                let draw = sessions.iter().find(|s| s.sid == sid).and_then(|s| s.last_draw_at);
                                if let Some(hung) = hang_watch.check(
                                    Instant::now(),
                                    draw,
                                    freeze_guard::last_network(sid),
                                    effective_cdp,
                                    Duration::from_secs(settings.freeze_guard.draw_hang_timeout_sec),
                                ) {
                                    let name = sessions.iter().find(|s| s.sid == hung).map(|s| s.label()).unwrap_or_default();
                                    let auto = settings.freeze_guard.draw_hang_auto_reload && !recorder.is_busy_for_sid(hung);
                                    if auto {
                                        if let Some(s) = sessions.iter_mut().find(|s| s.sid == hung) {
                                            if let Some(c) = s.core.as_ref() {
                                                unsafe {
                                                    let _ = c.Reload();
                                                }
                                            }
                                            s.fresh_at = Instant::now();
                                        }
                                    }
                                    let msg = if auto {
                                        format!("「{name}」が {} 秒以上反応しなかったため読み直しました", settings.freeze_guard.draw_hang_timeout_sec)
                                    } else {
                                        format!("「{name}」が {} 秒以上反応していません。止まったままなら F5 で読み直してください", settings.freeze_guard.draw_hang_timeout_sec)
                                    };
                                    notice = Some((msg, Instant::now() + Duration::from_secs(10)));
                                    let _ = watch_tx.send(WatchCmd::Write("draw_hang", json!({ "sid": hung, "auto_reload": auto })));
                                }
                            }
                        }
                        // #55 GPU だけ落ちたゲーム：待っても描画が戻らなければ、ここで初めて読み直す
                        for sid in gpu_recover.due(Instant::now(), |sid| sessions.iter().find(|s| s.sid == sid).and_then(|s| s.last_draw_at)) {
                            if let Some(s) = sessions.iter_mut().find(|s| s.sid == sid) {
                                if let Some(c) = s.core.as_ref() {
                                    unsafe {
                                        let _ = c.Reload();
                                    }
                                }
                                s.fresh_at = Instant::now();
                                notice = Some((format!("「{}」の描画が戻らなかったため読み直しました", s.label()), Instant::now() + Duration::from_secs(8)));
                                let _ = watch_tx.send(WatchCmd::Write("gpu_soft_recover_reload", json!({ "sid": sid })));
                            }
                        }
                        // #54 GDI・USER ハンドルが上限に近づいていないか（5 分に 1 回）
                        if gui_watch.due(Instant::now()) {
                            let (gdi, user) = freeze_guard::gui_handles();
                            match gui_watch.judge(gdi, user) {
                                freeze_guard::GuiHandleNote::Warn(gdi, user) => {
                                    notice = Some((
                                        format!("⚠️ 画面の部品が上限（{}）に近づいています（GDI {gdi}・USER {user}）。ゲームをいくつか閉じるか、アプリを起動し直してください", freeze_guard::GUI_HANDLE_LIMIT),
                                        Instant::now() + Duration::from_secs(12),
                                    ));
                                    let _ = watch_tx.send(WatchCmd::Write("gui_handles_warn", json!({ "gdi": gdi, "user": user, "sessions": sessions.len() })));
                                }
                                freeze_guard::GuiHandleNote::Log(gdi, user) => {
                                    let _ = watch_tx.send(WatchCmd::Write("gui_handles", json!({ "gdi": gdi, "user": user, "sessions": sessions.len() })));
                                }
                            }
                        }
                        // #22 メモリが増えすぎたゲームを読み直す（既定 OFF・録画中と遊んでいる最中は読み直さない）
                        if settings.freeze_guard.mem_swap_mb > 0 && !any_rec {
                            let idle_ok = idle_now >= settings.freeze_guard.preventive_reload_idle_min * 60;
                            let samples: Vec<(usize, u64, bool)> = sessions
                                .iter()
                                .filter(|s| s.on_game_host)
                                .map(|s| {
                                    let shown = !hidden_in_tray
                                        && !window.is_minimized()
                                        && match s.detached_win {
                                            Some(_) => window_detach::is_shown(s.sid),
                                            None => match view_mode {
                                                ViewMode::Single(id) => id == s.sid,
                                                ViewMode::MultiView => true,
                                                ViewMode::Launcher => false,
                                            },
                                        };
                                    (s.sid, hud_stats.get(&s.sid).map(|x| x.private_mb).unwrap_or(0), !shown || idle_ok)
                                })
                                .collect();
                            if let Some(sid) = mem_swap.pick(settings.freeze_guard.mem_swap_mb, &samples, Instant::now()) {
                                if let Some(idx) = sessions.iter().position(|s| s.sid == sid) {
                                    let mb = hud_stats.get(&sid).map(|x| x.private_mb).unwrap_or(0);
                                    let (entry, url, nm, detached_win) = {
                                        let s = &sessions[idx];
                                        let entry = s.entry.as_ref().map(|e| {
                                            games.iter().find(|g| g.id == e.id && g.host == e.host).cloned().unwrap_or_else(|| e.clone())
                                        });
                                        let url = entry
                                            .as_ref()
                                            .map(|g| g.url())
                                            .or_else(|| s.webview.url().ok().filter(|u| u.starts_with("http")))
                                            .unwrap_or_else(|| "https://games.dmm.co.jp/list/pc/".to_string());
                                        (entry, url, s.label(), s.detached_win)
                                    };
                                    let _ = watch_tx.send(WatchCmd::RemoveSession(sid));
                                    let eff_muted = user_muted(&settings, boss_hidden) || (settings.auto_mute_bg && !is_focused);
                                    match spawn_session_webview(
                                        &window, &mut web_context, &mut shared_env, &args, &settings, &auth_path, sid, &url,
                                        entry, &proxy, &watch_tx, disabled_fkeys.clone(),
                                        fkey_edge, bar_height(settings.show_keybar), game_only_js(),
                                        effective_cdp, effective_runtime, eff_muted, &mut isolated_envs, &dir,
                                    ) {
                                        Ok(mut sess) => {
                                            // タイルの消音・音量は、作り直しても引き継ぐ（消していたゲームが急に鳴らないように）
                                            sess.muted = sessions[idx].muted;
                                            sess.volume = sessions[idx].volume;
                                            let old = std::mem::replace(&mut sessions[idx], sess);
                                            drop(old);
                                            session_stalls.remove(&sid);
                                            runtime_opt::forget(sid);
                                            freeze_guard::forget_network(sid);
                                            if let Some(wid) = detached_win {
                                                if let Some(info) = window_detach::info(wid) {
                                                    if window_detach::reparent::move_session(&sessions[idx], info.hwnd, info.inner.width, info.inner.height) {
                                                        sessions[idx].detached_win = Some(wid);
                                                    } else {
                                                        window_detach::remove_tab(sid);
                                                        window_detach::prune_empty();
                                                    }
                                                } else {
                                                    window_detach::remove_tab(sid);
                                                    window_detach::prune_empty();
                                                }
                                            }
                                            if sessions[idx].detached_win.is_some() {
                                                layout_detached_windows(&sessions, &settings);
                                            } else {
                                                layout_views(
                                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                                    view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                                                );
                                            }
                                            apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                            sync_display(
                                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                            );
                                            spawn_volume_apply(settings.volume, 700, settings.master_volume_internal);
                                            // ここで全プロセスのメモリを Windows へ返すと、開いたばかりのゲームまで読み戻しで重くなるので、何もしない
                                            notice = Some((format!("「{nm}」のメモリが {mb} MB になったため WebView2 を作り直しました"), Instant::now() + Duration::from_secs(8)));
                                        }
                                        Err(_) => {
                                            if let Some(c) = sessions[idx].core.as_ref() {
                                                unsafe { let _ = c.Reload(); }
                                            }
                                            sessions[idx].fresh_at = Instant::now();
                                            notice = Some((format!("「{nm}」のメモリが {mb} MB になったため読み直しました"), Instant::now() + Duration::from_secs(8)));
                                        }
                                    }
                                    let _ = watch_tx.send(WatchCmd::Reload { sid, by: "mem_swap".into(), usage: json!({ "mb": mb, "limit_mb": settings.freeze_guard.mem_swap_mb }) });
                                }
                            }
                        }
                        // #53 しばらく見ていないゲームのタブを閉じる（既定 OFF・録画中・タイマーがあるゲーム・保護中は閉じない）
                        {
                            let tabs: Vec<(usize, bool, bool)> = sessions
                                .iter()
                                .map(|s| {
                                    let shown = !hidden_in_tray
                                        && !window.is_minimized()
                                        && match s.detached_win {
                                            Some(_) => window_detach::is_shown(s.sid),
                                            None => match view_mode {
                                                ViewMode::Single(id) => id == s.sid,
                                                ViewMode::MultiView => true,
                                                ViewMode::Launcher => false,
                                            },
                                        };
                                    let key = s.key();
                                    let keep = any_rec
                                        || !s.on_game_host
                                        || recorder.is_busy_for_sid(s.sid)
                                        || memory_opt::is_protected(s.sid)
                                        || timers.items.iter().any(|t| t.enabled && t.game_key == key);
                                    (s.sid, shown, keep)
                                })
                                .collect();
                            if let Some(sid) = idle_tabs.pick(settings.freeze_guard.idle_tab_close_min, &tabs, Instant::now()) {
                                let name = sessions.iter().find(|s| s.sid == sid).map(|s| s.label()).unwrap_or_default();
                                let _ = watch_tx.send(WatchCmd::Write("idle_tab_close", json!({ "sid": sid, "min": settings.freeze_guard.idle_tab_close_min })));
                                let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "launcher_close_session", "sid": sid }).to_string() });
                                notice = Some((
                                    format!("「{name}」は {} 分見ていなかったので閉じました。ゲーム一覧からまた開けます", settings.freeze_guard.idle_tab_close_min),
                                    Instant::now() + Duration::from_secs(8),
                                ));
                            }
                        }
                        // 4 層目：予防リフレッシュ（1 分に 1 本まで）
                        if last_preventive.map(|t| t.elapsed() >= Duration::from_secs(60)).unwrap_or(true) {
                            let fresh: Vec<(usize, Instant)> = sessions.iter().map(|s| (s.sid, s.fresh_at)).collect();
                            if let Some(sid) = freeze_guard::pick_preventive(&settings.freeze_guard, idle_now, any_rec, &fresh, Instant::now()) {
                                if let Some(s) = sessions.iter_mut().find(|s| s.sid == sid) {
                                    if let Some(c) = s.core.as_ref() {
                                        unsafe {
                                            let _ = c.Reload();
                                        }
                                    }
                                    s.fresh_at = Instant::now();
                                    last_preventive = Some(Instant::now());
                                    let _ = watch_tx.send(WatchCmd::Reload { sid, by: "preventive".into(), usage: json!({ "idle_secs": idle_now }) });
                                }
                            }
                        }
                        let _ = live_now;
                        // v0.8 分離ウィンドウ：止めたゲームのタブを外し、空になった窓を閉じる
                        for (_, sid) in window_detach::all_tabs() {
                            if !sessions.iter().any(|s| s.sid == sid) {
                                window_detach::remove_tab(sid);
                            }
                        }
                        window_detach::prune_empty();
                        for sid in 1..next_sid {
                            if !sessions.iter().any(|s| s.sid == sid) {
                                runtime_opt::forget(sid);
                                freeze_guard::forget_network(sid);
                            }
                        }
                    }
                    {
                        // v0.8.5〜v0.9.0 の見回り（放置省電力・コールドリロード・HUD・アラート・音量補正）
                        feature_tick = feature_tick.wrapping_add(1);
                        let now_secs = app_started.elapsed().as_secs();
                        let idle_s = features::idle::idle_secs();
                        // v1.6.0（⑤）全部の読み直しは 2 秒に 1 本ずつ（CPU の山を作らない）。録画中のゲームは飛ばす
                        if !stagger_queue.is_empty() {
                            let sid = stagger_queue.remove(0);
                            if !recorder.is_busy_for_sid(sid) {
                                if let Some(c) = sessions.iter().find(|s| s.sid == sid).and_then(|s| s.core.as_ref()) {
                                    unsafe {
                                        let _ = c.Reload();
                                    }
                                    let _ = watch_tx.send(WatchCmd::Reload { sid, by: "mv_all".into(), usage: Value::Null });
                                }
                            }
                            if stagger_queue.is_empty() {
                                notice = Some(("全部の読み直しが終わりました".into(), Instant::now() + Duration::from_secs(4)));
                            }
                        }
                        // v1.6.0（③）全体管理ビューのタイルを 6 秒ごとに測る（OFF・ほかの表示のときは静止の表を空に）
                        if settings.tile_watch && view_mode == ViewMode::MultiView {
                            if feature_tick.is_multiple_of(3) {
                                for s in sessions.iter().filter(|s| s.detached_win.is_none() && s.on_game_host && s.game_only) {
                                    if let Some(c) = s.core.as_ref() {
                                        features::alerts::probe_color(c, s.sid, features::still::PROBE_RULE, [0.0, 0.0, 1.0, 1.0], proxy.clone());
                                    }
                                }
                            }
                        } else if !still_watch.is_empty() {
                            for sid in still_watch.keys() {
                                features::still::clear(*sid);
                            }
                            still_watch.clear();
                        }
                        // v1.6.0（②）外部シェーダーが重い（GPU 16 ms 超えが 6 秒続く）なら FP16 へ
                        {
                            let ext_on = !settings.external_shader.is_empty() && !settings.ext_fp16;
                            if adaptive.tick(settings.adaptive_fp16 && ext_on, upscale::perf().map(|p| p.0)) {
                                native_host::toast("GPU が重いので外部シェーダーを半精度（FP16）に切り替えました", None, 5000, true);
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                            }
                        }
                        // v1.6.0（⑥）夜のプロファイル
                        {
                            let (_, h, _) = watch::now_local_hm();
                            let inside = features::night::in_window(h, settings.night_start, settings.night_end);
                            let step = features::night::step(settings.night_on, inside, settings.night_saved.is_some());
                            if step != features::night::Step::None {
                                if step == features::night::Step::Enter {
                                    settings.night_saved = Some((settings.color_warmth, settings.volume, settings.mv_inactive_fps));
                                    let (w, v, f) = features::night::night_values(settings.color_warmth, settings.volume, settings.mv_inactive_fps);
                                    settings.color_warmth = w;
                                    settings.volume = v;
                                    settings.mv_inactive_fps = f;
                                    native_host::toast("夜のプロファイル：ナイトモード・音量 30%・裏の FPS 15 にしました", None, 5000, true);
                                } else if let Some((w, v, f)) = settings.night_saved.take() {
                                    settings.color_warmth = w;
                                    settings.volume = v;
                                    settings.mv_inactive_fps = f;
                                    native_host::toast("夜のプロファイルを終えて、元の設定に戻しました", None, 5000, true);
                                }
                                settings.save(&dir);
                                if !settings.master_volume_internal {
                                    winutil::set_tree_volume(&non_iso_tree_pids(), settings.volume as f32 / 100.0);
                                }
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                            }
                        }
                        // v1.4.0（A-01）ほかのアプリが全画面で前面：省電力＋消音＋超解像を止める。録画中は譲らない
                        {
                            let rec_now = recorder.ui_state();
                            let recording = rec_now.is_recording || rec_now.replay_active || recorder::solo_count() > 0;
                            // 画面ロック中も同じように譲る（ロックはすぐ・消音もする）
                            let locked = settings.v08.idle.lock_saver && freeze_guard::wake::locked();
                            // 改善案：PC 版ゲームの窓が前面の間も譲る（消音もする）
                            let pc_front = settings.v08.idle.pc_front_saver && !pc_running.is_empty() && {
                                let fg_pid = winutil::foreground_pid();
                                fg_pid != 0 && pc_running.values().any(|r| r.pid == fg_pid)
                            };
                            let want = !recording
                                && !sessions.is_empty()
                                && !boss_hidden
                                && (locked || pc_front || (settings.v08.idle.yield_fullscreen && features::fs_yield::other_app_fullscreen(main_hwnd)));
                            if let Some(on) = yield_state.update(want) {
                                features::idle::set_yield(on, settings.v08.idle.yield_mute || locked || pc_front);
                                let _ = watch_tx.send(WatchCmd::Write("fs_yield", json!({ "on": on, "locked": locked, "pc_front": pc_front })));
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                            }
                        }
                        // 改善案：電源が変わったら FPS を送り直す
                        if let Some(bat) = features::idle::poll_battery() {
                            if settings.v08.idle.battery_saver && !sessions.is_empty() {
                                native_host::toast(
                                    if bat { "バッテリー駆動になったので、ゲームの FPS を 30 までにしました（F9 で変えられます）" } else { "電源につながったので、FPS を元に戻しました" },
                                    None,
                                    5000,
                                    false,
                                );
                            }
                            let _ = watch_tx.send(WatchCmd::Write("battery", json!({ "on": bat })));
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                        }
                        if let Some(on) = idle_state.update(idle_s, &settings.v08.idle) {
                            features::idle::set_active(on);
                            let _ = watch_tx.send(WatchCmd::Write("idle_saver", json!({ "on": on, "idle_secs": idle_s })));
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                        }
                        // #9 コールドリロード：1 回の見回りで 1 本ずつ。途中で操作が戻ったら残りはやめる
                        if !cold_queue.is_empty() {
                            if idle_s < settings.v08.cold_reload.require_idle_sec {
                                cold_queue.clear();
                            } else {
                                let sid = cold_queue.remove(0);
                                if !recorder.is_busy_for_sid(sid) {
                                    if let Some(c) = sessions.iter().find(|s| s.sid == sid).and_then(|s| s.core.as_ref()) {
                                        unsafe {
                                            let _ = c.Reload();
                                        }
                                        let _ = watch_tx.send(WatchCmd::Reload { sid, by: "cold_reload".into(), usage: json!({ "idle_secs": idle_s }) });
                                    }
                                }
                            }
                        } else if settings.v08.cold_reload.enabled && !sessions.is_empty() {
                            let (date, h, m) = watch::now_local_hm();
                            let lim = if settings.mem_limit_mb == 0 {
                                0
                            } else {
                                settings.mem_limit_mb.saturating_mul(sessions.len() as u64).min(32_000)
                            };
                            let game_mb = last_usage
                                .as_ref()
                                .map(|u| memory_opt::game_ram_mb(u.private_mb, recorder.ui_state().replay_memory_mb as u64))
                                .unwrap_or(0);
                            if let Some(trig) = features::cold_reload::decide(
                                &settings.v08.cold_reload,
                                &cold_state,
                                &date,
                                (h as u32, m as u32),
                                idle_s,
                                lim > 0 && game_mb >= lim,
                                now_secs,
                            ) {
                                match trig {
                                    features::cold_reload::Trigger::Scheduled => cold_state.last_scheduled_date = date.clone(),
                                    features::cold_reload::Trigger::MemoryLimit => cold_state.last_mem_reload_at = Some(now_secs),
                                }
                                cold_queue = sessions.iter().filter(|s| !recorder.is_busy_for_sid(s.sid)).map(|s| s.sid).collect();
                                notice = Some((
                                    format!("放置中のため、ゲームを順に読み直してメモリを戻します（{} 本）", cold_queue.len()),
                                    Instant::now() + Duration::from_secs(8),
                                ));
                                let _ = watch_tx.send(WatchCmd::Write("cold_reload", json!({ "trigger": if matches!(trig, features::cold_reload::Trigger::MemoryLimit) { "memory_limit" } else { "schedule" }, "count": cold_queue.len() })));
                            }
                        }
                        // #1 HUD：全体管理ビューか分離ウィンドウがあるときだけ数える
                        if settings.v08.perf_hud_enabled && (view_mode == ViewMode::MultiView || window_detach::count() > 0) {
                            let targets: Vec<(usize, ICoreWebView2)> =
                                sessions.iter().filter_map(|s| s.core.clone().map(|c| (s.sid, c))).collect();
                            features::hud::collect_and_measure(targets, proxy.clone());
                        }
                        // #6 アラート
                        if !settings.v08.alerts.is_empty() {
                            for s in &sessions {
                                let key = s.key();
                                for (i, r) in settings.v08.alerts.iter().enumerate() {
                                    if !r.applies_to(&key) {
                                        continue;
                                    }
                                    let Some(c) = s.core.as_ref() else { continue };
                                    if r.kind == "color" || r.kind == "image" {
                                        if feature_tick.is_multiple_of(2) && s.on_game_host && s.game_only {
                                            if r.kind == "image" {
                                                features::alerts::probe_image(c, s.sid, i, r.rect, proxy.clone());
                                            } else {
                                                features::alerts::probe_color(c, s.sid, i, r.rect, proxy.clone());
                                            }
                                        }
                                    } else if let Some(playing) = features::alerts::is_playing_audio(c) {
                                        if alert_audio.entry((s.sid, i)).or_default().feed(playing, now_secs, r.cooldown_sec) {
                                            let label = if r.label.is_empty() { "音が鳴りました".to_string() } else { r.label.clone() };
                                            let text = format!("【{}】{label}", s.label());
                                            tray.notify("ブラゲランチャー", &text);
                                            notify_event(&settings, "alert", &text, None, 8000);
                                            notice = Some((format!("🔔 {text}"), Instant::now() + Duration::from_secs(8)));
                                            let _ = watch_tx.send(WatchCmd::Write("alert", json!({ "sid": s.sid, "rule": i, "kind": "audio" })));
                                            alert_replay(&mut recorder, &settings, Some(s));
                                        }
                                    }
                                }
                            }
                        }
                        let live: Vec<usize> = sessions.iter().map(|s| s.sid).collect();
                        alert_color.retain(|(sid, _), _| live.contains(sid));
                        alert_audio.retain(|(sid, _), _| live.contains(sid));
                        alert_image.retain(|(sid, _), _| live.contains(sid));
                        hud_stats.retain(|sid, _| live.contains(sid));
                        // #8 音量計の ON/OFF を各ページへ（10 秒ごと）
                        // 使っていない間は何も送らない（切った直後の 1 回だけ、止める合図を送る）
                        if feature_tick % 5 == 1 {
                            let on = settings.v08.audio_normalizer_enabled;
                            if on || meter_was_on {
                                for s in &sessions {
                                    let _ = s.webview.evaluate_script(&format!("window.__apAudioMeter && window.__apAudioMeter({on})"));
                                }
                            }
                            meter_was_on = on;
                            features::normalizer::shared_forget(&live);
                        }
                    }
                    {
                        // 省メモリ＆低負荷チューニング（Stage 0/1/2・ランチャー休止）の見回り
                        // v1.1.1 録っているゲームはすべて守る（個別録画・全画面録画も）
                        let prot: Vec<usize> = sessions.iter().map(|s| s.sid).filter(|sid| recorder.is_busy_for_sid(*sid)).collect();
                        memory_opt::set_protected(prot);
                        let window_hidden = window.is_minimized() || hidden_in_tray || boss_hidden;
                        let views = memopt_views(&sessions, view_mode, focused_sid, window_hidden, &settings);
                        if memory_opt::tick(
                            &sessions,
                            &views,
                            &settings.memory_opt,
                            window.inner_size(),
                        ) {
                            layout_views(
                                &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                            );
                        }
                        for ev in memory_opt::drain_log() {
                            let _ = watch_tx.send(WatchCmd::Write("memopt", ev));
                        }
                    }
                    if let Some((_, until)) = &notice {
                        if Instant::now() >= *until {
                            notice = None;
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                    }
                    let (local_date, local_h, local_m) = watch::now_local_hm();
                    // 別ウィンドウ（別プロセス）と同じ保存ファイルを使うので、書き換えられた分を取り込む
                    if config::pull_games(&dir, &mut games) && view_mode == ViewMode::Launcher {
                        push_launcher(
                            &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                            focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                        );
                    }
                    kit.sync(&dir);
                    if !on_duty && duty.hold(&dir) {
                        on_duty = true;
                        settings.v08.daily_check_last = config::Settings::load(&dir).v08.daily_check_last;
                    }
                    stats_mem_tick = stats_mem_tick.wrapping_add(1);
                    if stats_mem_tick.is_multiple_of(30) {
                        play_stats.save_if_dirty(&dir);
                        // 改善案：月曜の週のまとめ・毎日のゲームの開き忘れ（1 分ごとに見る）
                        if on_duty && settings.v08.weekly_summary && play_stats.weekly_pending(&local_date) {
                            play_stats.refresh(&dir);
                            let now_names: std::collections::BTreeMap<String, String> = games
                                .iter()
                                .map(|g| (g.key(), g.name.clone()))
                                .chain(pc_store.games.iter().map(|g| (format!("pc:{}", g.id), format!("{}（PC版）", g.name))))
                                .collect();
                            if let Some(t) = play_stats.weekly_due(&local_date, &now_names) {
                                notify_event(&settings, "timer", &t, None, 12000);
                            }
                        }
                        if on_duty && settings.v08.daily_check {
                            let daily: Vec<(String, bool)> = games
                                .iter()
                                .filter(|g| features::is_daily_tag(&g.tags))
                                .map(|g| (g.name.clone(), g.play_today_date == local_date && g.play_secs_today > 0))
                                .chain(
                                    pc_store.games.iter().filter(|g| features::is_daily_tag(&g.tags)).map(|g| (g.name.clone(), g.play_today_date == local_date && g.play_secs_today > 0)),
                                )
                                .collect();
                            let before = settings.v08.daily_check_last.clone();
                            let due = features::daily_check_due(&mut settings.v08, &local_date, local_h, local_m, &daily);
                            if settings.v08.daily_check_last != before {
                                settings.save(&dir);
                            }
                            if let Some(names) = due {
                                notify_event(&settings, "timer", &format!("【今日まだ開いていないゲーム】{}", names.join("、")), None, 12000);
                            }
                        }
                    }
                    // トレイのメニューに並べるゲーム（お気に入り → 最近遊んだ順）
                    if stats_mem_tick.is_multiple_of(5) {
                        // 改善案：PC 版ゲームも並べる（ホストを "pc" にして見分ける）
                        let mut list: Vec<(bool, i64, (String, String, String))> = games
                            .iter()
                            .filter(|g| g.favorite || g.last_played > 0)
                            .map(|g| (g.favorite, g.last_played, (g.name.clone(), g.id.clone(), g.host.clone())))
                            .chain(
                                pc_store
                                    .games
                                    .iter()
                                    .filter(|g| g.favorite || g.last_played_unix > 0)
                                    .map(|g| (g.favorite, g.last_played_unix, (format!("{}（PC版）", g.name), g.id.clone(), "pc".to_string()))),
                            )
                            .collect();
                        list.ssort_by_key(|x| (!x.0, std::cmp::Reverse(x.1)));
                        winutil::set_tray_games(list.into_iter().map(|x| x.2).collect());
                    }
                    // 改善案：続けて遊んだら休憩を知らせる（ブラウザ版か PC 版のどれかを開いている間を数える）
                    let playing_any = sessions.iter().any(|s| s.on_game_host) || !pc_running.is_empty();
                    if break_timer.tick(playing_any, 2, settings.v08.break_remind_min) {
                        let m = settings.v08.break_remind_min;
                        let t = if m >= 60 && m.is_multiple_of(60) { format!("{} 時間", m / 60) } else { format!("{m} 分") };
                        notify_event(&settings, "timer", &format!("【休憩のおすすめ】{t}続けて遊んでいます。目と手を少し休めませんか"), None, 10000);
                    }
                    // プレイ時間トラッキング（2秒ごとに起動中の各ゲームに加算し、60秒ごと・終了時に保存）
                    for s in &sessions {
                        if s.on_game_host {
                            if let Some(se) = s.entry.as_ref() {
                                if let Some(g) = games.iter_mut().find(|x| x.id == se.id && x.host == se.host) {
                                    g.add_play_secs(2, &local_date);
                                    playtime_dirty = true;
                                    // v1.5.0（C-04）日別・時間帯の統計とメモリ
                                    play_stats.add_secs(&g.key(), &g.name, &local_date, local_h, 2);
                                    if let Some(st) = hud_stats.get(&s.sid) {
                                        if stats_mem_tick.is_multiple_of(15) {
                                            play_stats.add_mem(&g.key(), st.private_mb);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    playtime_tick = playtime_tick.wrapping_add(1);
                    if playtime_dirty && playtime_tick.is_multiple_of(30) {
                        playtime_dirty = false;
                        config::save_games(&dir, &games);
                    }
                    if view_mode == ViewMode::MultiView {
                        if let Some(_lwv) = launcher_wv.as_ref() {
                            let mut fps_map = serde_json::Map::new();
                            for s in &sessions {
                                let fresh = s.fps_updated_at.map(|t| t.elapsed() < Duration::from_secs(5)).unwrap_or(false);
                                if fresh {
                                    fps_map.insert(s.sid.to_string(), json!(s.last_fps));
                                }
                            }
                            if !fps_map.is_empty() {
                                native_host::tile_fps(&fps_map);
                            }
                        }
                    }
                    // v1.3.0：録画の状態（個別録画の出入りも）・1 分前通知・パネル・同期フォルダ（1 分ごと）・点滅の後片づけ
                    {
                        let st = recorder.ui_state();
                        sidekit::set_recording(st.is_recording || st.replay_active || !solo_recs.is_empty());
                    }
                    if on_duty && settings.kit.pre_notify {
                        for label in kit.due_soon(&timers.items, timer::now_unix_i64()) {
                            let msg = format!("⏰ あと 1 分：{label}");
                            notify_event(&settings, "timer", &msg, None, 6000);
                            notice = Some((msg, Instant::now() + Duration::from_secs(6)));
                        }
                    }
                    kit.refresh_dirty_stats(&dir);
                    // v1.4.0（F-08）専用環境のゲームが裏へ回ったら、その環境のプロセスのメモリを 1 回だけ返す。
                    // 1 分ごとに繰り返すと、裏で動き続けるゲームが使用中のメモリを何度も読み戻すことになる
                    if kit_tick.is_multiple_of(30) {
                        let roots: Vec<u32> = sessions
                            .iter()
                            .filter(|s| memory_opt::stage_of(s.sid).0 != memory_opt::Stage::Active && !recorder.is_busy_for_sid(s.sid))
                            .filter_map(|s| s.audio_root)
                            .collect();
                        let fresh: Vec<u32> = roots.iter().copied().filter(|r| !iso_trimmed.contains(r)).collect();
                        iso_trimmed = roots;
                        if !fresh.is_empty() && settings.memory_opt.background_trim_working_set {
                            bg_worker::run(move || {
                                let pids: Vec<u32> = fresh.into_iter().flat_map(mem::webview_tree_of).collect();
                                mem::trim_pids(&pids);
                            });
                        }
                    }
                    // v1.4.0（A-04）イベント・メンテの予定の知らせ
                    for msg in if on_duty { kit.due_events(&dir, timer::now_unix_i64()) } else { Vec::new() } {
                        notify_event(&settings, "timer", &msg, None, 10000);
                        tray.notify("ブラゲランチャー", &msg);
                        notice = Some((msg, Instant::now() + Duration::from_secs(10)));
                    }
                    push_panel(&sessions, view_mode, focused_sid, &timers, &kit, &settings);
                    sync_memo_overlay(main_hwnd, &sessions, view_mode, focused_sid, &kit, hidden_in_tray || boss_hidden || window.is_minimized());
                    kit_tick = kit_tick.wrapping_add(1);
                    if kit_tick.is_multiple_of(30) && !settings.kit.mirror_dir.is_empty() {
                        let (a, b) = (dir.clone(), std::path::PathBuf::from(&settings.kit.mirror_dir));
                        bg_worker::run(move || {
                            sidekit::mirror(&a, &b);
                        });
                    }
                    if sidekit::flash_ended() && view_mode == ViewMode::MultiView {
                        push_launcher(
                            &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                            focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                        );
                    }
                    let mut fired = timers.tick(&dir, on_duty, timer::now_unix_i64(), &local_date, local_h, local_m);
                    if !on_duty {
                        // 通知は係の窓が出す。この窓では、開いているゲームへの操作だけをする
                        fired.retain(|t| t.action == "reload_all" || sessions.iter().any(|s| s.key() == t.game_key));
                    }
                    if !fired.is_empty() {
                        let mut first_game_key = String::new();
                        let mut need_focus_win = false;
                        let mut target_switch_sid: Option<usize> = None;
                        for t in &fired {
                            if first_game_key.is_empty() && !t.game_key.is_empty() {
                                first_game_key = t.game_key.clone();
                            }
                            if t.auto_focus && (on_duty || sessions.iter().any(|s| s.key() == t.game_key)) {
                                need_focus_win = true;
                                if !t.game_key.is_empty() {
                                    target_switch_sid = sessions.iter().find(|s| s.key() == t.game_key).map(|s| s.sid);
                                }
                            }
                            if t.action == "reload_all" {
                                for s in &sessions {
                                    if let Some(c) = s.core.as_ref() {
                                        cdp_call(c, "Page.reload", r#"{"ignoreCache":true}"#);
                                    }
                                }
                            } else if t.action == "reload_game" && !t.game_key.is_empty() {
                                if let Some(s) = sessions.iter().find(|s| s.key() == t.game_key) {
                                    if let Some(c) = s.core.as_ref() {
                                        cdp_call(c, "Page.reload", r#"{"ignoreCache":true}"#);
                                    }
                                }
                            }
                        }
                        if need_focus_win {
                            app_layout::end_boss_hide(boss_hidden, &recorder, view_mode);
                            boss_hidden = false;
                            hidden_in_tray = false;
                            if tray_can_hide(&settings, click_through) {
                                tray.hide();
                            }
                            window.set_visible(true);
                            native_host::restore_popups();
                            window.set_minimized(false);
                            window.set_focus();
                            // 分離ウィンドウのゲームなら、本体の表示は変えずにその窓を前へ出す
                            if target_switch_sid.map(|t| app_layout::show_detached(&sessions, &settings, t)).unwrap_or(false) {
                                target_switch_sid = None;
                            }
                            if let Some(tsid) = target_switch_sid {
                                let next_vm = if view_mode == ViewMode::MultiView {
                                    focused_sid = Some(tsid);
                                    ViewMode::MultiView
                                } else {
                                    ViewMode::Single(tsid)
                                };
                                switch_view(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                    &mut menu_open, &mut help_open, is_fullscreen, next_vm,
                                );
                            }
                            apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            refresh_loading_hud(main_hwnd, view_mode, &sessions, &session_loads, &settings, boss_hidden || hidden_in_tray);
                        }
                        if on_duty {
                            let labels: Vec<String> = fired.iter().map(|t| t.label.clone()).collect();
                            let msg = format!("⏰ タイマー通知：{}", labels.join(" / "));
                            tray.notify("ブラゲランチャー リマインダー", &msg);
                            notice = Some((msg.clone(), Instant::now() + Duration::from_secs(10)));
                            let act = (!first_game_key.is_empty())
                                .then(|| ("🎮 ゲームへ移動".to_string(), json!({ "t": "jump_game_key", "key": first_game_key })));
                            notify_event(&settings, "timer", &msg, act, 8500);
                            // v1.3.0 #9：窓とタイルを点滅
                            let fsid = sessions.iter().find(|s| !first_game_key.is_empty() && s.key() == first_game_key).map(|s| s.sid);
                            alert_flash(&sessions, fsid);
                        }
                        if menu_open {
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    let cur_sess = target_sid_for_focus(view_mode, focused_sid, &sessions)
                        .and_then(|id| sessions.iter().find(|s| s.sid == id))
                        .or_else(|| sessions.last());
                    // PC 版ゲームの見守りは本体だけ（別ウィンドウも数えると、プレイ時間が二重になる）
                    let pc_poll_now = !is_child_window
                        && (view_mode == ViewMode::Launcher || !pc_running.is_empty() || pc_save_tick.is_multiple_of(3));
                    let pc_state_changed = if pc_poll_now {
                        let next_pc = features::pc_games::scan_running_pc_games(&pc_store.games, &pc_running);
                        let ch = next_pc.len() != pc_running.len()
                            || next_pc.keys().any(|k| {
                                let n = &next_pc[k];
                                pc_running.get(k).map(|o| o.pid != n.pid || o.hwnd != n.hwnd).unwrap_or(true)
                            });
                        pc_running = next_pc;
                        ch
                    } else {
                        false
                    };
                    let now_u_pc = timer::now_unix_i64();
                    let mut pc_up_dropped = false;
                    for (gid, r) in &mut pc_running {
                        if let Some(g) = pc_store.games.iter_mut().find(|x| x.id == *gid) {
                            if g.priority_boost && !r.boosted && features::pc_games::boost_process_priority(r.pid) {
                                r.boosted = true;
                            }
                            if g.remember_window_pos && r.hwnd != 0 {
                                if !r.pos_restored {
                                    r.pos_restored = true;
                                    if let (Some(x), Some(y), Some(w), Some(h)) = (g.win_x, g.win_y, g.win_w, g.win_h) {
                                        let _ = features::pc_games::apply_window_rect(r.hwnd, x, y, w, h);
                                    }
                                } else if pc_save_tick.is_multiple_of(5) {
                                    if let Some((x, y, w, h)) = features::pc_games::capture_window_rect(r.hwnd) {
                                        if g.win_x != Some(x) || g.win_y != Some(y) || g.win_w != Some(w) || g.win_h != Some(h) {
                                            g.win_x = Some(x);
                                            g.win_y = Some(y);
                                            g.win_w = Some(w);
                                            g.win_h = Some(h);
                                            pc_dirty = true;
                                        }
                                    }
                                }
                            }
                            g.add_play_secs(2, &local_date, now_u_pc);
                            // 改善案：PC 版ゲームも統計（日別・時間帯・週の上位）に数える
                            play_stats.add_secs(&format!("pc:{}", g.id), &g.name, &local_date, local_h, 2);
                            pc_dirty = true;
                        }
                    }
                    if let Some(ref up_id) = pc_upscale_id {
                        match pc_running.get(up_id).filter(|r| r.hwnd != 0) {
                            Some(r) => {
                                if PC_UPSCALE_HWND.load(Ordering::Relaxed) != r.hwnd {
                                    PC_UPSCALE_HWND.store(r.hwnd, Ordering::Relaxed);
                                    pc_up_dropped = true;
                                }
                            }
                            None => {
                                pc_upscale_id = None;
                                PC_UPSCALE_HWND.store(0, Ordering::Relaxed);
                                pc_up_dropped = true;
                            }
                        }
                    }
                    if pc_up_dropped {
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                    }
                    if pc_rec_id.is_some() && !recorder.ui_state().is_recording {
                        pc_rec_id = None;
                    }
                    pc_save_tick = pc_save_tick.wrapping_add(1);
                    if pc_dirty && pc_save_tick.is_multiple_of(15) {
                        pc_store.save(&dir);
                        pc_dirty = false;
                    }
                    if pc_state_changed || pc_up_dropped || (view_mode == ViewMode::Launcher && !pc_running.is_empty()) {
                        native_host::launcher_pc_data(pc_store.to_ui_json(
                            &pc_running,
                            pc_rec_id.as_deref(),
                            pc_upscale_id.as_deref(),
                            &local_date,
                        ));
                    }
                    let (det, st_txt) = match cur_sess.and_then(|s| s.entry.as_ref()) {
                        Some(g) => (
                            g.name.clone(),
                            if view_mode == ViewMode::MultiView {
                                format!("全体管理ビュー ({}タイトル)", sessions.len())
                            } else {
                                "プレイ中".to_string()
                            },
                        ),
                        None => {
                            if let Some(pg) = pc_store.games.iter().find(|g| pc_running.contains_key(&g.id)) {
                                (pg.name.clone(), "PC版プレイ中".to_string())
                            } else {
                                ("ブラゲランチャー".to_string(), "ランチャー待機中".to_string())
                            }
                        }
                    };
                    // v1.3.1（A-02）ボスキーで隠している間は Discord のプレイ中表示も消す
                    let rpc_on = settings.discord_rpc && !boss_hidden;
                    let rpc_key = (rpc_on, settings.discord_app_id.clone(), det.clone(), st_txt.clone());
                    if last_rpc_state.as_ref() != Some(&rpc_key) {
                        discord_rpc.configure(rpc_on, &settings.discord_app_id, &det, &st_txt);
                        last_rpc_state = Some(rpc_key);
                    }
                    if last_auth_save.elapsed() >= Duration::from_secs(60) {
                        if let Some(c) = sessions
                            .iter()
                            .find(|s| s.on_game_host && s.logged_in_seen && s.entry.as_ref().map(|g| g.is_dmm()).unwrap_or(true))
                            .and_then(|s| s.core.as_ref())
                        {
                            last_auth_save = Instant::now();
                            auth::save_dmm_cookies_async_at(c, auth_path.clone());
                        }
                    }
                }
                UserEvent::Diag { cache_mb, burst } => {
                    last_cache_mb = Some(cache_mb);
                    last_burst_summary = burst.clone();
                    if menu_open {
                        {
                            native_host::diag(json!(cache_mb), burst.clone());
                        }
                    }
                }
                UserEvent::IconFetched { host, id, icon_url, title } => {
                    let mut updated_name: Option<String> = None;
                    if let Some(saved) = games.iter_mut().find(|g| g.id == id && g.host == host) {
                        let mut changed = false;
                        if let Some(url) = icon_url {
                            if saved.icon_url != url {
                                saved.icon_url = url;
                                changed = true;
                            }
                        }
                        if let Some(ft) = title {
                            if !config::is_placeholder_title(&ft) && should_replace_title(&saved.name, &saved.id, &saved.host) {
                                saved.name = ft.clone();
                                updated_name = Some(ft);
                                changed = true;
                            }
                        }
                        if changed {
                            config::save_games(&dir, &games);
                        }
                    }
                    if let Some(new_nm) = updated_name {
                        for s in &mut sessions {
                            if let Some(cur) = s.entry.as_mut() {
                                if cur.id == id && cur.host == host {
                                    cur.name = new_nm.clone();
                                }
                            }
                        }
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    push_launcher(
                        &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                        focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                    );
                }
                UserEvent::PcTitlesFetched { titles } => {
                    if pc_store.apply_official_titles(&titles) > 0 {
                        pc_store.save(&dir);
                        let (td, _, _) = watch::now_local_hm();
                        native_host::launcher_pc_data(pc_store.to_ui_json(
                            &pc_running,
                            pc_rec_id.as_deref(),
                            pc_upscale_id.as_deref(),
                            &td,
                        ));
                    }
                }
                UserEvent::MemPurged { before_mb, after_mb } => {
                    if let Some(u) = last_usage.as_mut() {
                        u.private_mb = after_mb;
                    }
                    let diff = before_mb.saturating_sub(after_mb);
                    notice = Some((
                        if diff > 0 {
                            format!("メモリ解放完了：{before_mb} MB → {after_mb} MB（-{diff} MB）")
                        } else {
                            format!("メモリ解放を実行しました（現在 {after_mb} MB）")
                        },
                        Instant::now() + Duration::from_secs(5),
                    ));
                    {
                        native_host::purge_result(before_mb as i64, after_mb as i64);
                        if mem_alert_shown && (settings.mem_limit_mb == 0 || after_mb < settings.mem_limit_mb) {
                            mem_alert_shown = false;
                            {}
                        }
                    }
                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                }
                UserEvent::UpdateAvailable { tag, url } => {
                    latest_release = Some((tag, url));
                    push_launcher(
                        &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                        focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                    );
                }
                UserEvent::UpdateChecked(res) => {
                    match res {
                        Some((tag, url)) => {
                            latest_release = Some((tag.clone(), url));
                            notice = Some((format!("新しいバージョン {tag} が公開されています"), Instant::now() + Duration::from_secs(6)));
                        }
                        None => {
                            notice = Some((format!("現在の v{} が最新です", env!("CARGO_PKG_VERSION")), Instant::now() + Duration::from_secs(4)));
                        }
                    }
                    push_launcher(
                        &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                        focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                    );
                    if menu_open {
                        push_menu(
                            &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                            boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                            crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                            &last_burst_summary, &last_usage, &latest_release,
                        );
                    }
                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                }
                UserEvent::Tray(act) => match act {
                    winutil::TrayAction::Play(i) => {
                        // 窓を出してから、ランチャーの「遊ぶ」と同じ道で起動する
                        if let Some((id, _)) = winutil::tray_game(i).filter(|(_, h)| h == "pc") {
                            // PC 版は窓を出さずにそのまま起動する
                            let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "pc_launch", "id": id }).to_string() });
                        } else if let Some((id, host)) = winutil::tray_game(i) {
                            let _ = proxy.send_event(UserEvent::Tray(winutil::TrayAction::Show));
                            let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "launcher_play", "id": id, "host": host }).to_string() });
                        }
                    }
                    winutil::TrayAction::Mixer => {
                        native_host::mixer_at_cursor(mixer_json(&sessions, &settings));
                    }
                    winutil::TrayAction::Show => {
                        app_layout::end_boss_hide(boss_hidden, &recorder, view_mode);
                        boss_hidden = false;
                        hidden_in_tray = false;
                        if tray_can_hide(&settings, click_through) {
                            tray.hide();
                        }
                        window.set_visible(true);
                        native_host::restore_popups();
                        window.set_minimized(false);
                        window.set_focus();
                        apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        refresh_loading_hud(main_hwnd, view_mode, &sessions, &session_loads, &settings, boss_hidden || hidden_in_tray);
                    }
                    winutil::TrayAction::Launcher => {
                        app_layout::end_boss_hide(boss_hidden, &recorder, view_mode);
                        boss_hidden = false;
                        hidden_in_tray = false;
                        if tray_can_hide(&settings, click_through) {
                            tray.hide();
                        }
                        window.set_visible(true);
                        native_host::restore_popups();
                        window.set_minimized(false);
                        window.set_focus();
                        if is_child_window {
                            if !winutil::focus_existing_launcher(&dir) {
                                winutil::spawn_launcher_window();
                            }
                        } else {
                            switch_view(
                                &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                &mut menu_open, &mut help_open, is_fullscreen, ViewMode::Launcher,
                            );
                            apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            refresh_loading_hud(main_hwnd, view_mode, &sessions, &session_loads, &settings, boss_hidden || hidden_in_tray);
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                    }
                    winutil::TrayAction::ToggleMute => {
                        if features::idle::start_muted() {
                            // --mute で始めた消音を解く（F4 と同じ。設定は変えない）
                            features::idle::set_start_muted(false);
                        } else {
                            settings.muted = !settings.muted;
                            settings.save(&dir);
                        }
                        apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    winutil::TrayAction::ToggleClickThrough => {
                        let _ = proxy.send_event(UserEvent::Hotkey(HotkeyAction::ToggleClickThrough));
                    }
                    winutil::TrayAction::Exit => {
                        // 窓の × と同じ終わり方にする（窓の位置・前回のゲーム・プレイ時間などの保存を飛ばさない）
                        app_layout::request_close(main_hwnd);
                    }
                },
                UserEvent::Pad(o) => match o {
                    features::padmap::PadOut::Fire(a) => {
                        let Some(sess) = focus_target(view_mode, focused_sid, &sessions).and_then(|id| sessions.iter().find(|s| s.sid == id)) else {
                            return;
                        };
                        match &a {
                            features::padmap::Action::App(id) => {
                                if let Some(vk) = features::padmap::fkey_vk(id) {
                                    if fkey_edge(vk, true) {
                                        let _ = proxy.send_event(UserEvent::Key(vk));
                                    }
                                }
                            }
                            features::padmap::Action::Click { .. } => {
                                // ゲーム画面が出ていないとき（ログイン画面など）は押さない（アプリの操作は動かす）
                                let Some(rect) = pad_rects.get(&sess.sid).copied() else {
                                    return;
                                };
                                let Some((x, y)) = features::padmap::pick_point(&a, rect) else {
                                    return;
                                };
                                if let Some(c) = sess.core.as_ref() {
                                    cdp_call(c, "Input.dispatchMouseEvent", &json!({ "type": "mouseMoved", "x": x, "y": y, "button": "none" }).to_string());
                                    cdp_call(c, "Input.dispatchMouseEvent", &json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "buttons": 1, "clickCount": 1 }).to_string());
                                    let p = proxy.clone();
                                    let sid = sess.sid;
                                    let hold = 40 + (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0) % 40) as u64;
                                    std::thread::spawn(move || {
                                        std::thread::sleep(Duration::from_millis(hold));
                                        let _ = p.send_event(UserEvent::PadUp { sid, x, y });
                                    });
                                }
                            }
                        }
                    }
                    features::padmap::PadOut::Captured(name) => {
                        if let Some(sess) = focus_target(view_mode, focused_sid, &sessions).and_then(|id| sessions.iter().find(|s| s.sid == id)) {
                            let _ = sess.webview.evaluate_script(&format!("window.__apPadEditor && window.__apPadEditor({})", json!({ "captured": name })));
                        }
                    }
                },
                UserEvent::PadUp { sid, x, y } => {
                    if let Some(c) = sessions.iter().find(|s| s.sid == sid).and_then(|s| s.core.as_ref()) {
                        cdp_call(c, "Input.dispatchMouseEvent", &json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "buttons": 0, "clickCount": 1 }).to_string());
                    }
                }
                UserEvent::Overlay(ev) => match ev {
                    upscale::OverlayEvent::Mouse(params) => {
                        let spot_id = if view_mode == ViewMode::MultiView && settings.mv_layout == "spotlight" {
                            spotlight_sid.filter(|id| sessions.iter().any(|s| s.sid == *id)).or_else(|| sessions.first().map(|s| s.sid))
                        } else {
                            active_sid_of(view_mode)
                        };
                        if let Some(sess) = spot_id.and_then(|id| sessions.iter().find(|s| s.sid == id)) {
                            if let Some(c) = sess.core.as_ref() {
                                cdp_call(c, "Input.dispatchMouseEvent", &params);
                            }
                        }
                    }
                    upscale::OverlayEvent::Key(vk) => {
                        if fkey_edge(vk, true) {
                            let _ = proxy.send_event(UserEvent::Key(vk));
                        }
                    }
                    upscale::OverlayEvent::KeyCdp(params) => {
                        let spot_id = if view_mode == ViewMode::MultiView && settings.mv_layout == "spotlight" {
                            spotlight_sid.filter(|id| sessions.iter().any(|s| s.sid == *id)).or_else(|| sessions.first().map(|s| s.sid))
                        } else {
                            active_sid_of(view_mode)
                        };
                        if let Some(sess) = spot_id.and_then(|id| sessions.iter().find(|s| s.sid == id)) {
                            if let Some(c) = sess.core.as_ref() {
                                cdp_call(c, "Input.dispatchKeyEvent", &params);
                            }
                        }
                    }
                    upscale::OverlayEvent::Screenshot { w, h, mut rgb } => {
                        if let Some(s) = active_sid_of(view_mode).and_then(|id| sessions.iter().find(|s| s.sid == id)) {
                            features::privacy::apply_rgb(w, h, &mut rgb, &features::privacy::masks_for(&settings.v08.privacy_masks, &s.key()));
                        }
                        let prefix = active_sid_of(view_mode)
                            .and_then(|id| sessions.iter().find(|s| s.sid == id))
                            .and_then(|s| s.entry.as_ref())
                            .map(|g| g.id.clone())
                            .unwrap_or_else(|| "upscaled".to_string());
                        shots::save_shot_async(
                            shot_dir.clone(),
                            prefix,
                            settings.shot_to_clipboard,
                            proxy.clone(),
                            move || {
                                let png = codec::encode_png_rgb(w, h, &rgb)?;
                                Some((w, h, rgb, png))
                            },
                        );
                    }
                    upscale::OverlayEvent::Compare { w, h, mut rgb } => {
                        // 左右とも同じ大きさなので、目隠しは左右それぞれに当てる
                        if let Some(s) = active_sid_of(view_mode).and_then(|id| sessions.iter().find(|s| s.sid == id)) {
                            let masks = features::privacy::masks_for(&settings.v08.privacy_masks, &s.key());
                            if !masks.is_empty() {
                                let half = (w.saturating_sub(8)) / 2;
                                let mut l = vec![0u8; (half * h * 3) as usize];
                                let mut r = l.clone();
                                let row = (half * 3) as usize;
                                let full = (w * 3) as usize;
                                for y in 0..h as usize {
                                    l[y * row..(y + 1) * row].copy_from_slice(&rgb[y * full..y * full + row]);
                                    r[y * row..(y + 1) * row].copy_from_slice(&rgb[y * full + full - row..(y + 1) * full]);
                                }
                                features::privacy::apply_rgb(half, h, &mut l, &masks);
                                features::privacy::apply_rgb(half, h, &mut r, &masks);
                                for y in 0..h as usize {
                                    rgb[y * full..y * full + row].copy_from_slice(&l[y * row..(y + 1) * row]);
                                    rgb[y * full + full - row..(y + 1) * full].copy_from_slice(&r[y * row..(y + 1) * row]);
                                }
                            }
                        }
                        shots::save_shot_async(shot_dir.clone(), "compare".into(), false, proxy.clone(), move || {
                            let png = codec::encode_png_rgb(w, h, &rgb)?;
                            Some((w, h, rgb, png))
                        });
                    }
                    upscale::OverlayEvent::Error(msg) => {
                        // 設定ファイルを勝手に書き換えてユーザーのGPU設定を壊さない（一時休止して通知のみ出す）
                        gpu_runtime_paused = true;
                        {
                            native_host::toast(&(format!("{msg}（設定値は保持され、この画面のみ元画質で継続します）")), None, 8500, false);
                        }
                        notice = Some((msg, Instant::now() + Duration::from_secs(6)));
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                },
                UserEvent::ClipTick => {
                    if !clip_active.load(Ordering::Relaxed) || clip_in_flight {
                        return;
                    }
                    if clip_frames.len() >= 50 {
                        let _ = proxy.send_event(UserEvent::Hotkey(HotkeyAction::ToggleClipRec));
                        return;
                    }
                    if let Some(s) = target_sid_for_focus(view_mode, focused_sid, &sessions).and_then(|id| sessions.iter().find(|x| x.sid == id)) {
                        if let Some(c) = s.core.as_ref() {
                            clip_in_flight = true;
                            match app_layout::shot_area(&window, &sessions, &settings, view_mode, spotlight_sid, is_fullscreen, s) {
                                Some(a) => cdp_clip_frame(c, &proxy, Some(s.sid), a.origin, a.css_w, a.css_h, s.cur_w, s.cur_h, a.crop),
                                None => clip_in_flight = false,
                            }
                        }
                    }
                }
                UserEvent::ClipFrame { sid, json: raw, origin, css_w, css_h, game_w, game_h, crop } => {
                    clip_in_flight = false;
                    if !clip_active.load(Ordering::Relaxed) {
                        return;
                    }
                    let clip_masks = sid
                        .and_then(|id| sessions.iter().find(|s| s.sid == id))
                        .map(|s| features::privacy::masks_for(&settings.v08.privacy_masks, &s.key()))
                        .unwrap_or_default();
                    if let Some((w, h, mut rgb)) = serde_json::from_str::<Value>(&raw)
                        .ok()
                        .and_then(|v| codec::base64_decode(v["data"].as_str()?))
                        .and_then(|bytes| {
                            if crop {
                                shots::crop_and_encode_shot(&bytes, origin, css_w, css_h, game_w, game_h).map(|(w, h, r, _)| (w, h, r))
                            } else {
                                codec::decode_png_rgb(&bytes)
                            }
                        })
                    {
                        if crop {
                            features::privacy::apply_rgb(w, h, &mut rgb, &clip_masks);
                        }
                        let (sw, sh, srgb) = codec::downscale_rgb_bilinear(w, h, &rgb, 640);
                        clip_frames.push((sw, sh, srgb));
                        if clip_frames.len() >= 50 {
                            let _ = proxy.send_event(UserEvent::Hotkey(HotkeyAction::ToggleClipRec));
                        }
                    }
                }
                UserEvent::ClipSaved { filename, frames } => {
                    let msg = format!("🎬 GIFクリップ保存完了（{frames}フレーム）：{filename}");
                    notice = Some((msg.clone(), Instant::now() + Duration::from_secs(6)));
                    features::storage_rot::maybe_cleanup_async(&dir, &settings.recording.resolve_output_dirs(&dir).0, &settings.storage_rot);
                    {
                        native_host::toast(&(msg), Some(("📂 クリップフォルダ".to_string(), json!({ "t": "open_dir", "which": "clips" }))), 8500, false);
                    }
                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                }
                UserEvent::Shot { sid, json: raw, origin, css_w, css_h, game_w, game_h, crop } => {
                    let shot_masks = sid
                        .and_then(|id| sessions.iter().find(|s| s.sid == id))
                        .map(|s| features::privacy::masks_for(&settings.v08.privacy_masks, &s.key()))
                        .unwrap_or_default();
                    let prefix = sid
                        .and_then(|id| sessions.iter().find(|s| s.sid == id))
                        .and_then(|s| s.entry.as_ref())
                        .map(|g| g.id.clone())
                        .unwrap_or_else(|| "launcher".to_string());
                    shots::save_shot_async(
                        shot_dir.clone(),
                        prefix,
                        settings.shot_to_clipboard,
                        proxy.clone(),
                        move || {
                            let v = serde_json::from_str::<Value>(&raw).ok()?;
                            let b64 = v["data"].as_str()?;
                            let bytes = codec::base64_decode(b64)?;
                            if crop {
                                let r = shots::crop_and_encode_shot(&bytes, origin, css_w, css_h, game_w, game_h)?;
                                if shot_masks.is_empty() {
                                    Some(r)
                                } else {
                                    // プライバシーマスク：保存する画像にだけモザイク
                                    let (w, h, mut rgb, _) = r;
                                    features::privacy::apply_rgb(w, h, &mut rgb, &shot_masks);
                                    let png = codec::encode_png_rgb(w, h, &rgb)?;
                                    Some((w, h, rgb, png))
                                }
                            } else if let Some((cw, ch, rgb, _)) =
                                shots::crop_and_encode_shot(&bytes, (0.0, 0.0), css_w, css_h, css_w as u32, css_h as u32)
                            {
                                Some((cw, ch, rgb, bytes))
                            } else {
                                Some((0, 0, Vec::new(), bytes))
                            }
                        },
                    );
                }
                UserEvent::Hotkey(act) => match act {
                    HotkeyAction::BossKey => {
                        boss_hidden = !boss_hidden;
                        window_detach::set_all_visible(!boss_hidden);
                        if boss_hidden {
                            hidden_in_tray = true;
                            tray.show();
                            window.set_visible(false);
                            // F9・サイドパネルなどは別の窓なので、本体と一緒に隠す
                            app_layout::close_modals(&mut menu_open, &mut help_open);
                            native_host::hide_popups(true);
                            recorder.on_boss_key(settings.recording.replay_buffer.clear_on_boss_key);
                            // #77 個別録画も止めて保存する
                            for (_, r) in solo_recs.values() {
                                r.stop_recording();
                            }
                            // Discord の表示は次の見回りを待たずに消す
                            if settings.discord_rpc {
                                discord_rpc.configure(false, &settings.discord_app_id, "", "");
                                last_rpc_state = None;
                            }
                        } else {
                            hidden_in_tray = false;
                            if tray_can_hide(&settings, click_through) {
                                tray.hide();
                            }
                            window.set_visible(true);
                            native_host::restore_popups();
                            window.set_minimized(false);
                            window.set_focus();
                            if view_mode != ViewMode::Launcher {
                                recorder.set_paused(false);
                            }
                        }
                        apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        refresh_loading_hud(main_hwnd, view_mode, &sessions, &session_loads, &settings, boss_hidden || hidden_in_tray);
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    HotkeyAction::ToggleClickThrough if window_detach::pip_toggle_click_through().is_some() => {
                        // v1.4.0（A-03）PiP があるときは PiP のクリック透過を切り替える
                        let on = window_detach::snapshot().iter().filter_map(|w| w.pip).any(|p| p.click_through);
                        native_host::toast(if on { "PiP のクリック透過 ON（Ctrl+Shift+T で解除）" } else { "PiP のクリック透過 OFF" }, None, 4000, false);
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                    }
                    HotkeyAction::ToggleClickThrough => {
                        click_through = !click_through;
                        winutil::apply_window_opacity_and_passthrough(main_hwnd, settings.win_opacity, click_through);
                        if click_through {
                            tray.show();
                        } else if tray_can_hide(&settings, click_through) && !hidden_in_tray {
                            tray.hide();
                        }
                        notice = Some((
                            if click_through { "クリック透過 ON（Ctrl+Shift+T またはトレイで解除）".into() } else { "クリック透過 OFF".into() },
                            Instant::now() + Duration::from_secs(5),
                        ));
                        if menu_open {
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    HotkeyAction::HardReload => {
                        if let Some(sess) = target_sid_for_focus(view_mode, focused_sid, &sessions)
                            .and_then(|id| sessions.iter().find(|s| s.sid == id))
                        {
                            sess.last_applied_perf.borrow_mut().clear();
                            if let Some(c) = sess.core.as_ref() {
                                cdp_call(c, "Page.reload", r#"{"ignoreCache":true}"#);
                            }
                            notice = Some((
                                format!("「{}」をキャッシュ無視で強制再読込しました", sess.label()),
                                Instant::now() + Duration::from_secs(4),
                            ));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                    }
                    HotkeyAction::NavBack => {
                        if let Some(sess) = target_sid_for_focus(view_mode, focused_sid, &sessions)
                            .and_then(|id| sessions.iter().find(|s| s.sid == id))
                        {
                            if let Some(c) = sess.core.as_ref() {
                                if nav_back(c) {
                                    notice = Some(("前のページへ戻りました".into(), Instant::now() + Duration::from_secs(2)));
                                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                }
                            }
                        }
                    }
                    HotkeyAction::NavForward => {
                        if let Some(sess) = target_sid_for_focus(view_mode, focused_sid, &sessions)
                            .and_then(|id| sessions.iter().find(|s| s.sid == id))
                        {
                            if let Some(c) = sess.core.as_ref() {
                                if nav_forward(c) {
                                    notice = Some(("次のページへ進みました".into(), Instant::now() + Duration::from_secs(2)));
                                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                }
                            }
                        }
                    }
                    HotkeyAction::ToggleClipRec => {
                        if !try_accept_combo(1) {
                            return;
                        }
                        if clip_active.load(Ordering::Relaxed) {
                            clip_active.store(false, Ordering::Relaxed);
                            clip_in_flight = false;
                            let frames = std::mem::take(&mut clip_frames);
                            if frames.is_empty() {
                                notice = Some(("録画フレームがありませんでした".into(), Instant::now() + Duration::from_secs(3)));
                            } else {
                                let prefix = if clip_prefix.is_empty() { "clip".to_string() } else { clip_prefix.clone() };
                                let cdir = clip_dir.clone();
                                let cpx = proxy.clone();
                                notice = Some((format!("GIFクリップを生成中（{}フレーム）…", frames.len()), Instant::now() + Duration::from_secs(6)));
                                std::thread::spawn(move || {
                                    let (tw, th) = (frames[0].0, frames[0].1);
                                    let mut norm_frames: Vec<Vec<u8>> = Vec::with_capacity(frames.len());
                                    for (fw, fh, frgb) in frames {
                                        if fw == tw && fh == th {
                                            norm_frames.push(frgb);
                                        } else {
                                            let (_, _, scaled) = codec::downscale_rgb_bilinear(fw, fh, &frgb, tw);
                                            if scaled.len() >= (tw as usize) * (th as usize) * 3 {
                                                norm_frames.push(scaled);
                                            }
                                        }
                                    }
                                    if let Some(gif) = codec::encode_gif_rgb(tw, th, &norm_frames, 20) {
                                        let _ = std::fs::create_dir_all(&cdir);
                                        let (_, stamp) = watch::now_local();
                                        let clean = stamp.replace([' ', ':'], "-");
                                        let fname = format!("{prefix}-{clean}.gif");
                                        if std::fs::write(cdir.join(&fname), &gif).is_ok() {
                                            let _ = cpx.send_event(UserEvent::ClipSaved {
                                                filename: fname,
                                                frames: norm_frames.len(),
                                            });
                                        }
                                    }
                                });
                            }
                        } else if sessions.is_empty() {
                            notice = Some(("録画するゲームを先に起動してください".into(), Instant::now() + Duration::from_secs(3)));
                        } else {
                            clip_frames.clear();
                            clip_in_flight = false;
                            clip_prefix = target_sid_for_focus(view_mode, focused_sid, &sessions)
                                .and_then(|id| sessions.iter().find(|s| s.sid == id))
                                .and_then(|s| s.entry.as_ref())
                                .map(|g| g.id.clone())
                                .unwrap_or_else(|| "clip".to_string());
                            clip_active.store(true, Ordering::Relaxed);
                            let flag = clip_active.clone();
                            let px = proxy.clone();
                            std::thread::spawn(move || {
                                while flag.load(Ordering::Relaxed) {
                                    if px.send_event(UserEvent::ClipTick).is_err() {
                                        break;
                                    }
                                    std::thread::sleep(Duration::from_millis(200));
                                }
                            });
                            notice = Some(("⏺ GIFクリップ録画を開始しました（Ctrl+F10で停止・最大 10 秒）".into(), Instant::now() + Duration::from_secs(5)));
                        }
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        if menu_open {
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    HotkeyAction::ToggleVideoRec => {
                        if !try_accept_combo(2) {
                            return;
                        }
                        let st = recorder.ui_state();
                        if st.is_recording {
                            recorder.stop_recording();
                            notice = Some(("録画を停止して保存しています…".into(), Instant::now() + Duration::from_secs(4)));
                        } else if let Some(sess) = target_sid_for_focus(view_mode, focused_sid, &sessions)
                            .and_then(|id| sessions.iter().find(|s| s.sid == id))
                        {
                            let tgt = build_capture_target(
                                sess, &window, &sessions, &settings, view_mode, spotlight_sid,
                                is_fullscreen, menu_open, help_open, hidden_in_tray, gpu_runtime_paused,
                            );
                            features::privacy::set_recording_masks(Some(sess.sid), features::privacy::masks_for(&settings.v08.privacy_masks, &sess.key()));
                            recorder.start_recording(tgt, {
                                let rs = recorder.ui_state();
                                memory_opt::recording_cfg_for(&settings.recording, &settings.memory_opt, if view_mode == ViewMode::MultiView { sessions.len() } else { 0 }, false, rs.replay_active.then_some(rs.fps))
                            });
                            notice = Some((format!("● 動画録画を開始しました（{}）", sess.label()), Instant::now() + Duration::from_secs(4)));
                        } else {
                            notice = Some(("録画するゲームを先に起動してください".into(), Instant::now() + Duration::from_secs(3)));
                        }
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    HotkeyAction::SaveReplay => {
                        if !try_accept_combo(3) {
                            return;
                        }
                        let gid = target_sid_for_focus(view_mode, focused_sid, &sessions)
                            .and_then(|id| sessions.iter().find(|s| s.sid == id))
                            .and_then(|s| s.entry.as_ref())
                            .map(|g| g.id.clone())
                            .unwrap_or_else(|| "game".to_string());
                        recorder.save_replay(gid, settings.recording.clone());
                    }
                    HotkeyAction::ToggleReplayBuffer => {
                        if !try_accept_combo(4) {
                            return;
                        }
                        let st = recorder.ui_state();
                        if st.replay_active {
                            recorder.stop_replay(true);
                            settings.recording.replay_buffer.enabled = false;
                            settings.save(&dir);
                            notice = Some(("↺ リプレイバッファを停止しました".into(), Instant::now() + Duration::from_secs(4)));
                        } else if let Some(sess) = target_sid_for_focus(view_mode, focused_sid, &sessions)
                            .and_then(|id| sessions.iter().find(|s| s.sid == id))
                        {
                            let tgt = build_capture_target(
                                sess, &window, &sessions, &settings, view_mode, spotlight_sid,
                                is_fullscreen, menu_open, help_open, hidden_in_tray, gpu_runtime_paused,
                            );
                            settings.recording.replay_buffer.enabled = true;
                            settings.save(&dir);
                            features::privacy::set_recording_masks(Some(sess.sid), features::privacy::masks_for(&settings.v08.privacy_masks, &sess.key()));
                            recorder.start_replay(tgt, memory_opt::recording_cfg_for(&settings.recording, &settings.memory_opt, if view_mode == ViewMode::MultiView { sessions.len() } else { 0 }, true, None));
                            notice = Some((
                                format!("↺ リプレイバッファ待機を開始しました（直前 {} 秒）", settings.recording.replay_buffer.effective_secs()),
                                Instant::now() + Duration::from_secs(4),
                            ));
                        } else {
                            notice = Some(("リプレイ待機を開始するには先にゲームを起動してください".into(), Instant::now() + Duration::from_secs(3)));
                        }
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    HotkeyAction::Palette => {
                        native_host::palette_toggle(palette_commands(&games, &sessions));
                    }
                    HotkeyAction::Mark => {
                        features::marks::add(timer::now_unix_i64());
                        let r = recorder.ui_state();
                        let msg = if r.is_recording || r.replay_active || recorder::solo_count() > 0 {
                            "🔖 しおりを打ちました（ギャラリーの切り出しで前後 10 秒を選べます）"
                        } else {
                            "🔖 しおりを打ちました（録画・リプレイ中の動画で使えます）"
                        };
                        native_host::toast(msg, None, 3000, true);
                    }
                    HotkeyAction::Loupe(on) => {
                        if on && settings.loupe {
                            native_ui::loupe::show();
                        } else {
                            native_ui::loupe::hide();
                        }
                    }
                    HotkeyAction::InputLock => {
                        let sid = target_sid_for_focus(view_mode, focused_sid, &sessions);
                        let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "input_lock", "sid": sid }).to_string() });
                    }
                    HotkeyAction::LapAdd => {
                        let cur = target_sid_for_focus(view_mode, focused_sid, &sessions)
                            .and_then(|id| sessions.iter().find(|s| s.sid == id))
                            .and_then(|s| s.entry.as_ref().map(|e| (e.key(), e.name.clone())));
                        if let Some((key, name)) = cur {
                            let c = kit.lap_add(&dir, &key, &name, 1);
                            notice = Some((format!("🔁 {name}：{c} 周"), Instant::now() + Duration::from_secs(3)));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            push_panel(&sessions, view_mode, focused_sid, &timers, &kit, &settings);
                        }
                    }
                    HotkeyAction::RedockAll => {
                        let tabs = window_detach::all_tabs();
                        if tabs.is_empty() {
                            notice = Some(("分離ウィンドウはありません".into(), Instant::now() + Duration::from_secs(3)));
                        }
                        for (_, sid) in tabs {
                            let _ = proxy.send_event(UserEvent::Ipc {
                                from: WebViewId::Launcher,
                                body: json!({ "t": "detach_move", "sid": sid, "target": "main" }).to_string(),
                            });
                        }
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    HotkeyAction::ToggleMultiView if window_detach::foreground_win().is_some() => {
                        // 分離ウィンドウで Ctrl+M：メインウィンドウの全体管理ビューへフォーカスを移す
                        window_detach::clear_foreground();
                        window.set_visible(true);
                        native_host::restore_popups();
                        window.set_minimized(false);
                        window.set_focus();
                        if view_mode != ViewMode::MultiView && !is_child_window {
                            let _ = proxy.send_event(UserEvent::Ipc {
                                from: WebViewId::Launcher,
                                body: json!({ "t": "mv_enter" }).to_string(),
                            });
                        }
                    }
                    HotkeyAction::CycleNext | HotkeyAction::CyclePrev | HotkeyAction::JumpIndex(_)
                        if window_detach::foreground_win().is_some() =>
                    {
                        // 分離ウィンドウの中ではその窓のタブを切り替える
                        if let Some(wid) = window_detach::foreground_win() {
                            let changed = match act {
                                HotkeyAction::CycleNext => window_detach::cycle_tab(wid, true),
                                HotkeyAction::CyclePrev => window_detach::cycle_tab(wid, false),
                                HotkeyAction::JumpIndex(i) => window_detach::jump_tab(wid, i),
                                _ => None,
                            };
                            if changed.is_some() {
                                layout_detached_windows(&sessions, &settings);
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                            }
                        }
                    }
                    HotkeyAction::ToggleMultiView => {
                        if !is_child_window {
                            gpu_runtime_paused = false;
                            let next = if view_mode == ViewMode::MultiView {
                                ViewMode::Launcher
                            } else {
                                ViewMode::MultiView
                            };
                            switch_view(
                                &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                &mut menu_open, &mut help_open, is_fullscreen, next,
                            );
                            apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                    }
                    HotkeyAction::CycleNext | HotkeyAction::CyclePrev => {
                        if !sessions.is_empty() && !is_child_window {
                            gpu_runtime_paused = false;
                            let cur = target_sid_for_focus(view_mode, focused_sid, &sessions);
                            // 分離ウィンドウのゲームは本体に無いので飛ばす（1 本表示にすると真っ黒になる）
                            let main_sids: Vec<usize> = sessions.iter().filter(|s| s.detached_win.is_none()).map(|s| s.sid).collect();
                            let Some(nsid) = app_layout::cycle_sid(&main_sids, cur, matches!(act, HotkeyAction::CycleNext)) else { return };
                            if view_mode == ViewMode::MultiView {
                                focused_sid = Some(nsid);
                                if let Some(s) = sessions.iter().find(|x| x.sid == nsid) {
                                    let _ = s.webview.focus();
                                }
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                            } else {
                                if let Some(s) = sessions.iter().find(|s| s.sid == nsid) {
                                    if settings.auto_optimal_res && s.on_game_host {
                                        let _ = apply_optimal_window_size(&window, s.cur_w, s.cur_h, &settings, is_fullscreen);
                                    }
                                }
                                switch_view(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                    &mut menu_open, &mut help_open, is_fullscreen, ViewMode::Single(nsid),
                                );
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                            }
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                    }
                    HotkeyAction::RecentGame => {
                        // #60：直前に 1 本表示していたゲームへ（JumpIndex と同じ切り替えに任せる）
                        let cur = target_sid_for_focus(view_mode, focused_sid, &sessions);
                        let target = app_layout::mru_previous(cur, |sid| sessions.iter().any(|s| s.sid == sid));
                        if let Some(idx) = target.and_then(|sid| sessions.iter().position(|s| s.sid == sid)) {
                            let _ = proxy.send_event(UserEvent::Hotkey(HotkeyAction::JumpIndex(idx)));
                        }
                    }
                    HotkeyAction::Summon => {
                        // #34：全体管理ビューで選んでいるゲームを大きく出し、もう一度押すと元の並べ方へ戻す
                        let back = summon_back.take().filter(|b| {
                            view_mode == ViewMode::MultiView && settings.mv_layout == "spotlight" && spotlight_sid == Some(b.2)
                        });
                        if view_mode == ViewMode::MultiView {
                            let body = match back {
                                Some((layout, spot, _)) => match spot.filter(|sp| layout == "spotlight" && sessions.iter().any(|s| s.sid == *sp)) {
                                    Some(sp) => Some(json!({ "t": "mv_spotlight", "sid": sp })),
                                    None => Some(json!({ "t": "mv_layout", "layout": layout })),
                                },
                                None => focused_sid.filter(|f| sessions.iter().any(|s| s.sid == *f) && (spotlight_sid != Some(*f) || settings.mv_layout != "spotlight")).map(|f| {
                                    summon_back = Some((settings.mv_layout.clone(), spotlight_sid, f));
                                    json!({ "t": "mv_spotlight", "sid": f })
                                }),
                            };
                            if let Some(b) = body {
                                let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: b.to_string() });
                            }
                        }
                    }
                    HotkeyAction::NextStill => {
                        // #33：止まって操作を待っているゲームへ、今のゲームの次から順に
                        let cur = target_sid_for_focus(view_mode, focused_sid, &sessions);
                        let sids: Vec<usize> = sessions.iter().map(|s| s.sid).collect();
                        let target = app_layout::next_waiting(&sids, cur, features::still::is_still);
                        if let Some(idx) = target.and_then(|sid| sessions.iter().position(|s| s.sid == sid)) {
                            let _ = proxy.send_event(UserEvent::Hotkey(HotkeyAction::JumpIndex(idx)));
                        } else {
                            notice = Some(("操作を待っているゲームはありません".to_string(), Instant::now() + Duration::from_secs(4)));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                    }
                    HotkeyAction::JumpIndex(idx) => {
                        if let Some(s) = sessions.get(idx) {
                            let nsid = s.sid;
                            // 分離ウィンドウのゲームは、本体の表示を変えずにその窓を前へ出す
                            if sessions.iter().any(|s| s.sid == nsid && s.detached_win.is_some()) {
                                let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "launcher_switch_session", "sid": nsid }).to_string() });
                                return;
                            }
                            if !is_child_window {
                                gpu_runtime_paused = false;
                                if settings.auto_optimal_res && s.on_game_host && view_mode != ViewMode::MultiView {
                                    let _ = apply_optimal_window_size(&window, s.cur_w, s.cur_h, &settings, is_fullscreen);
                                }
                                let next_vm = if view_mode == ViewMode::MultiView {
                                    focused_sid = Some(nsid);
                                    ViewMode::MultiView
                                } else {
                                    ViewMode::Single(nsid)
                                };
                                switch_view(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                    &mut menu_open, &mut help_open, is_fullscreen, next_vm,
                                );
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            }
                        }
                    }
                },
                UserEvent::Key(vk) if (vk == 0x76 || vk == 0x7A) && window_detach::foreground_win().is_some() => {
                    if let Some(wid) = window_detach::foreground_win() {
                        if vk == 0x7A {
                            window_detach::toggle_fullscreen(wid);
                            layout_detached_windows(&sessions, &settings);
                        } else {
                            // F7：メインウィンドウのランチャーへ
                            window_detach::clear_foreground();
                            window.set_visible(true);
                            native_host::restore_popups();
                            window.set_minimized(false);
                            window.set_focus();
                            if !is_child_window && view_mode != ViewMode::Launcher {
                                switch_view(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                    &mut menu_open, &mut help_open, is_fullscreen, ViewMode::Launcher,
                                );
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                            }
                        }
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                    }
                }
                UserEvent::Key(vk) => match vk {
                    0x70 => {
                        help_open = !help_open;
                        if help_open && menu_open {
                            menu_open = false;
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, false, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        if view_mode == ViewMode::MultiView {
                            layout_views(
                                &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                            );
                        }
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        {
                            native_host::help(help_open);
                        }
                    }
                    0x71 => {
                        if let Some(sess) = target_sid_for_focus(view_mode, focused_sid, &sessions)
                            .and_then(|id| sessions.iter().find(|s| s.sid == id))
                        {
                            if sess.on_game_host {
                                let _ = sess.webview.evaluate_script("window.__apToggle && window.__apToggle()");
                            }
                        }
                    }
                    0x72 => {
                        settings.always_on_top = !settings.always_on_top;
                        settings.save(&dir);
                        window.set_always_on_top(settings.always_on_top);
                        window_detach::set_all_always_on_top(settings.always_on_top);
                        notice = Some((
                            if settings.always_on_top { "常に手前に表示：ON".into() } else { "常に手前に表示：OFF".into() },
                            Instant::now() + Duration::from_secs(3),
                        ));
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    0x73 => {
                        if features::idle::start_muted() {
                            // --mute で始めた消音を F4 で解く（設定は変えない）
                            features::idle::set_start_muted(false);
                        } else {
                            settings.muted = !settings.muted;
                            settings.save(&dir);
                        }
                        apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        if menu_open {
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        if view_mode == ViewMode::MultiView {
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                        }
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    0x74 => {
                        if let Some(sess) = target_sid_for_focus(view_mode, focused_sid, &sessions)
                            .and_then(|id| sessions.iter().find(|s| s.sid == id))
                        {
                            let u_json = last_usage
                                .as_ref()
                                .map(|u| json!({ "mb": u.private_mb, "procs": u.processes }))
                                .unwrap_or(Value::Null);
                            let _ = watch_tx.send(WatchCmd::Reload { sid: sess.sid, by: "f5".into(), usage: u_json });
                            if let Some(c) = sess.core.as_ref() {
                                unsafe { let _ = c.Reload(); }
                            }
                        } else {
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                        }
                    }
                    0x75 => {
                        gpu_runtime_paused = false;
                        // 全体管理ビューで選んでいるゲーム・前に出している分離ウィンドウのゲームの個別画質も戻す
                        if let Some(sess) = target_sid_for_focus(view_mode, focused_sid, &sessions).and_then(|id| sessions.iter_mut().find(|s| s.sid == id)) {
                            if let Some(cur) = sess.entry.as_mut() {
                                if cur.has_custom_quality() {
                                    cur.gpu_upscale = Some("off".into());
                                    cur.css_filter = Some("off".into());
                                    cur.integer_scale = Some(false);
                                    if let Some(s) = games.iter_mut().find(|g| g.id == cur.id && g.host == cur.host) {
                                        s.gpu_upscale = cur.gpu_upscale.clone();
                                        s.css_filter = cur.css_filter.clone();
                                        s.integer_scale = cur.integer_scale;
                                        config::save_games(&dir, &games);
                                    }
                                } else {
                                    settings.gpu_upscale = "off".to_string();
                                    settings.css_filter = "off".to_string();
                                    settings.integer_scale = false;
                                }
                            } else {
                                settings.gpu_upscale = "off".to_string();
                                settings.css_filter = "off".to_string();
                                settings.integer_scale = false;
                            }
                        } else {
                            settings.gpu_upscale = "off".to_string();
                            settings.css_filter = "off".to_string();
                            settings.integer_scale = false;
                        }
                        settings.gpu_compare = false;
                        settings.save(&dir);
                        notice = Some(("元の画質（標準）に戻しました".into(), Instant::now() + Duration::from_secs(3)));
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        if menu_open {
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        if view_mode == ViewMode::Launcher {
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                        }
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    0x76 => {
                        if is_child_window {
                            if !winutil::focus_existing_launcher(&dir) {
                                winutil::spawn_launcher_window();
                            }
                            notice = Some(("ランチャーを表示しました（このゲームは起動を維持しています）".into(), Instant::now() + Duration::from_secs(4)));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        } else if view_mode != ViewMode::Launcher {
                            if !recorder.ui_state().is_recording && recorder.ui_state().replay_active {
                                recorder.set_paused(true);
                            }
                            switch_view(
                                &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                &mut menu_open, &mut help_open, is_fullscreen, ViewMode::Launcher,
                            );
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            notice = Some(("ゲームを起動したままランチャーへ戻りました（もう一度 F7 でゲームへ復帰）".into(), Instant::now() + Duration::from_secs(4)));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        } else {
                            let target = last_single_sid
                                .filter(|id| sessions.iter().any(|s| s.sid == *id))
                                .or_else(|| sessions.last().map(|s| s.sid));
                            if let Some(tid) = target {
                                gpu_runtime_paused = false;
                                switch_view(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                    &mut menu_open, &mut help_open, is_fullscreen, ViewMode::Single(tid),
                                );
                                if !boss_hidden && recorder.ui_state().replay_paused {
                                    recorder.set_paused(false);
                                }
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            }
                        }
                    }
                    0x77 => {
                        let u_json = last_usage
                            .as_ref()
                            .map(|u| json!({ "mb": u.private_mb, "procs": u.processes, "cpu": u.cpu_percent, "top_core": u.top_core_percent }))
                            .unwrap_or_else(|| json!({}));
                        let mut u_json = u_json;
                        let lag_sid = target_sid_for_focus(view_mode, focused_sid, &sessions);
                        if let Some(s) = lag_sid.and_then(|id| sessions.iter().find(|s| s.sid == id)) {
                            if s.game_mem.max > 0 {
                                u_json["game_mem"] = json!({ "used": s.game_mem.used, "max": s.game_mem.max, "stopped": s.game_mem.stopped });
                            }
                            // ログイン画面などは写さない（ゲームを開いているときだけ）
                            if let Some(c) = s.core.as_ref().filter(|_| s.on_game_host) {
                                let name = watch::lag_shot_name();
                                u_json["shot"] = json!(name);
                                session::lag_shot(c, log_dir.clone(), name);
                            }
                            // ゲームから見た通信の様子も聞く（返事は game_net で来る）
                            let _ = s.webview.evaluate_script("window.__apAskNet && window.__apAskNet()");
                        }
                        let _ = watch_tx.send(WatchCmd::LagMark { sid: lag_sid, usage: u_json });
                        notice = Some(("ラグの印と画面をログに記録しました".into(), Instant::now() + Duration::from_secs(3)));
                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                    }
                    0x78 => {
                        menu_open = !menu_open;
                        if menu_open && help_open {
                            help_open = false;
                            {
                                native_host::help(false);
                            }
                        }
                        if view_mode == ViewMode::MultiView {
                            layout_views(
                                &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                            );
                        }
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                        push_menu(
                            &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                            boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                            crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                            &last_burst_summary, &last_usage, &latest_release,
                        );
                        if menu_open {
                            spawn_diag_scan(webview_dir.clone(), log_dir.clone(), proxy.clone());
                        }
                    }
                    0x79 => {
                        let cur_sess = target_sid_for_focus(view_mode, focused_sid, &sessions)
                            .and_then(|id| sessions.iter().find(|s| s.sid == id));
                        if let Some(s) = cur_sess {
                            let entry = s.entry.as_ref();
                            let eff_gpu = settings.effective_gpu_upscale(entry);
                            let gpu_mode = upscale::GpuMode::parse(eff_gpu);
                            // 分離ウィンドウのゲームは超解像の対象外。ここで頼むと本体の別のゲームが写る
                            let gpu_active = !gpu_runtime_paused
                                && s.detached_win.is_none()
                                && view_mode != ViewMode::MultiView
                                && gpu_mode != upscale::GpuMode::Off
                                && s.on_game_host
                                && s.game_only
                                && upscale::pill().0;
                            if gpu_active && settings.shot_upscaled {
                                upscaler.request_screenshot();
                            } else if let Some(c) = s.core.as_ref() {
                                if let Some(a) = app_layout::shot_area(&window, &sessions, &settings, view_mode, spotlight_sid, is_fullscreen, s) {
                                    cdp_shot(c, &proxy, Some(s.sid), a.origin, a.css_w, a.css_h, s.cur_w, s.cur_h, a.crop);
                                }
                            }
                        }
                    }
                    0x7A => {
                        is_fullscreen = !is_fullscreen;
                        window.set_fullscreen(if is_fullscreen { Some(Fullscreen::Borderless(None)) } else { None });
                        if view_mode == ViewMode::MultiView {
                            layout_views(
                                &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                            );
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                        }
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                    }
                    _ => {}
                },
                UserEvent::Ipc { from, body } => {
                    let Ok(v) = serde_json::from_str::<Value>(&body) else {
                        return;
                    };
                    if let WebViewId::Session(from_sid) = from {
                        if sessions.iter().any(|s| s.sid == from_sid && s.detached_win.is_some()) {
                            window_detach::set_ctx_sid(Some(from_sid));
                        }
                    }
                    match v["t"].as_str() {
                        Some("launcher_ready") if bench.as_ref().map(|b| !b.launched).unwrap_or(false) => {
                            // --benchmark：お気に入り（無ければ登録順）から最大 4 本を全体管理ビューに並べる
                            if let Some(b) = bench.as_mut() {
                                b.launched = true;
                                b.started = Instant::now();
                            }
                            let mut pick: Vec<config::GameEntry> = games.iter().filter(|g| g.favorite).cloned().collect();
                            if pick.is_empty() {
                                pick = games.clone();
                            }
                            for g in pick.into_iter().take(features::bench::MAX_GAMES) {
                                let _ = proxy.send_event(UserEvent::Ipc {
                                    from: WebViewId::Launcher,
                                    body: json!({ "t": "launcher_play", "id": g.id, "host": g.host, "new_window": false, "in_window": true }).to_string(),
                                });
                            }
                            let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "mv_enter" }).to_string() });
                            notice = Some((
                                format!("ベンチマーク中：慣らし {} 秒のあと記録します", features::bench::WARMUP_SECS),
                                Instant::now() + Duration::from_secs(10),
                            ));
                            let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "launcher_ready" }).to_string() });
                        }
                        Some("launcher_ready") => {
                            let help_acts = || vec![("❓ 使い方（F1）".to_string(), json!({ "t": "key", "vk": 0x70 })), ("⚙ 設定（F9）".to_string(), json!({ "t": "key", "vk": 0x78 }))];
                            if let Some(m) = first_run_msg.take() {
                                // 改善案：初回の案内（はじめの 3 歩）
                                let guide = format!(
                                    "ようこそ。はじめの 3 歩：\n1. DMM のゲームのページで、上に出る「＋ マイゲームに追加」を押す\n2. マイゲームの「遊ぶ」で開く（F1 で使い方）\n3. F9 で画質・通知などを設定（上の検索欄で探せます）\n{m}"
                                );
                                native_host::toast_multi(&guide, help_acts(), 30000, false);
                            }
                            // 改善案：更新したら最初の 1 回だけ変更点を出す（初回起動は案内だけ）
                            {
                                let seen_p = dir.join("seen_version.txt");
                                let cur = env!("CARGO_PKG_VERSION");
                                let seen = std::fs::read_to_string(&seen_p).unwrap_or_default();
                                if seen.trim() != cur && !opt.child {
                                    let _ = crate::config_store::write_atomic(&seen_p, cur.as_bytes());
                                    if !first_run {
                                        let items = codec::whats_new(cur);
                                        let mut t = format!("ブラゲランチャー を v{cur} に更新しました");
                                        if !items.is_empty() {
                                            t.push_str("。主な変更：");
                                            for i in &items {
                                                t.push_str(&format!("\n・{i}"));
                                            }
                                        }
                                        native_host::toast_multi(&t, help_acts(), 30000, false);
                                    }
                                }
                            }
                            // v1.5.0（D-02）起動オプション：最初の 1 回だけ
                            if !cli_applied {
                                cli_applied = true;
                                if let Some(name) = opt.workspace.clone() {
                                    if workspaces.iter().any(|w| w.name == name) {
                                        let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "ws_apply", "name": name }).to_string() });
                                    } else {
                                        native_host::toast(&format!("ワークスペース「{name}」が見つかりませんでした"), None, 6000, true);
                                    }
                                }
                                if let Some(pc_id) = opt.pc_game.clone() {
                                    if let Some(pg) = pc_store.games.iter().find(|g| g.id.eq_ignore_ascii_case(&pc_id)) {
                                        match features::pc_games::launch_game(pg, &pc_store.external) {
                                            Ok(m) => native_host::toast(&m, None, 5000, false),
                                            Err(e) => native_host::toast(&e, None, 7000, true),
                                        }
                                    } else {
                                        native_host::toast(&format!("PCゲーム「{pc_id}」が見つかりません"), None, 6000, true);
                                    }
                                }
                                if opt.minimized {
                                    if settings.minimize_to_tray {
                                        hidden_in_tray = true;
                                        tray.show();
                                        window.set_visible(false);
                                    } else {
                                        window.set_minimized(true);
                                    }
                                }
                            }
                            let mut healed = false;
                            for g in &mut games {
                                if should_replace_title(&g.name, &g.id, &g.host) {
                                    if let Some(cname) = config::lookup_catalog_name(&dir, &g.id, &g.host) {
                                        g.name = cname;
                                        healed = true;
                                    } else if config::looks_verbose_title(&g.name) {
                                        let simp = config::simplify_game_title(&g.name);
                                        if !config::is_placeholder_title(&simp) && simp != g.name {
                                            g.name = simp;
                                            healed = true;
                                        }
                                    }
                                }
                            }
                            if healed {
                                config::save_games(&dir, &games);
                            }
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                            let (td, _, _) = watch::now_local_hm();
                            pc_running = features::pc_games::scan_running_pc_games(&pc_store.games, &pc_running);
                            native_host::launcher_pc_data(pc_store.to_ui_json(
                                &pc_running,
                                pc_rec_id.as_deref(),
                                pc_upscale_id.as_deref(),
                                &td,
                            ));
                            let missing: Vec<config::GameEntry> = games
                                .iter()
                                .filter(|g| config::load_game_icon_data_uri(&dir, g).is_none() || should_replace_title(&g.name, &g.id, &g.host))
                                .cloned()
                                .collect();
                            spawn_icon_fetch_batch(dir.clone(), missing, proxy.clone());
                            spawn_pc_title_fetch(pc_store.auto_named_targets(), proxy.clone());
                            if view_mode == ViewMode::Launcher {
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                            }
                        }
                        Some("open_settings_tab") => {
                            let tab = v["tab"].as_str().unwrap_or("display");
                            menu_open = true;
                            if help_open {
                                help_open = false;
                                if let Some(_lwv) = launcher_wv.as_ref() {
                                    native_host::help(false);
                                }
                            }
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, true, Some(tab), is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                            spawn_diag_scan(webview_dir.clone(), log_dir.clone(), proxy.clone());
                        }
                        Some("mv_enter") => {
                            if !is_child_window {
                                gpu_runtime_paused = false;
                                apply_mv_tile_order(&mut sessions, &settings.mv_tile_order);
                                switch_view(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                    &mut menu_open, &mut help_open, is_fullscreen, ViewMode::MultiView,
                                );
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            }
                        }
                        Some("mv_exit") => {
                            if !is_child_window {
                                gpu_runtime_paused = false;
                                switch_view(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                    &mut menu_open, &mut help_open, is_fullscreen, ViewMode::Launcher,
                                );
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            }
                        }
                        Some("mv_toggle") => {
                            let _ = proxy.send_event(UserEvent::Hotkey(HotkeyAction::ToggleMultiView));
                        }
                        Some("mv_close_all") => {
                            recorder.stop_recording();
                            recorder.stop_replay(true);
                            for (_, r) in solo_recs.values() {
                                r.stop_recording();
                            }
                            let count = sessions.len();
                            for s in &sessions {
                                let _ = watch_tx.send(WatchCmd::RemoveSession(s.sid));
                            }
                            session_stalls.clear();
                            for s in &sessions {
                                window_detach::remove_tab(s.sid);
                            }
                            sessions.clear();
                            window_detach::prune_empty();
                            focused_sid = None;
                            last_single_sid = None;
                            spotlight_sid = None;
                            switch_view(
                                &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                &mut menu_open, &mut help_open, is_fullscreen, ViewMode::Launcher,
                            );
                            std::thread::spawn(|| {
                                std::thread::sleep(Duration::from_millis(500));
                                let _ = mem::trim_process_tree_memory();
                            });
                            apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            notice = Some((format!("起動中だった {count} 件のゲームをすべて停止しました"), Instant::now() + Duration::from_secs(5)));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("mv_reorder") => {
                            let f_sid = v["from_sid"].as_u64().map(|n| n as usize).unwrap_or(0);
                            let t_sid = v["to_sid"].as_u64().map(|n| n as usize).unwrap_or(0);
                            if let (Some(i), Some(j)) = (
                                sessions.iter().position(|s| s.sid == f_sid),
                                sessions.iter().position(|s| s.sid == t_sid),
                            ) {
                                if i != j {
                                    let item = sessions.remove(i);
                                    sessions.insert(j, item);
                                    settings.mv_tile_order = sessions.iter().map(|s| s.key()).collect();
                                    settings.save(&dir);
                                    if view_mode == ViewMode::MultiView {
                                        layout_views(
                                            &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                            view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                                        );
                                        push_launcher(
                                            &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                            focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                        );
                                        sync_display(
                                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                        );
                                    }
                                }
                            }
                        }
                        Some("iso_volume_ext") => {
                            // sndvol などで変えられた Windows 側の音量を、ゲーム別音量（全体音量・自動補正で割り戻す）と消音へ反映する
                            let (Some(root), Some(vol)) = (v["root"].as_u64().map(|n| n as u32), v["vol"].as_f64()) else { return };
                            let mute = v["mute"].as_bool().unwrap_or(false);
                            let Some(s) = sessions.iter_mut().find(|x| x.audio_root == Some(root)) else { return };
                            let denom = settings.volume as f64 / 100.0
                                * features::normalizer::shared_gain(s.sid, settings.v08.audio_normalizer_enabled) as f64
                                * duck_gain(&settings, s.sid);
                            let new_vol = if denom > 0.001 { ((vol / denom) * 100.0).round().clamp(0.0, 100.0) as u8 } else { s.volume };
                            s.volume = new_vol;
                            // F4（全体の消音）中に外で消音を外しても、全体の消音を優先して Windows 側も消音へ戻す
                            if !(settings.muted && mute) {
                                s.muted = mute;
                            }
                            if settings.muted && !mute {
                                notice = Some(("全体が消音中です（F4 で解除）".into(), Instant::now() + Duration::from_secs(4)));
                            }
                            if let Some(ref mut e) = s.entry {
                                e.volume = new_vol;
                                if let Some(saved) = games.iter_mut().find(|g| g.id == e.id && g.host == e.host) {
                                    saved.volume = new_vol;
                                    config::save_games(&dir, &games);
                                }
                            }
                            apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                        }
                        Some("mv_session_volume") => {
                            if let (Some(sid), Some(vol)) = (
                                v["sid"].as_u64().map(|n| n as usize),
                                v["volume"].as_u64().map(|n| n.min(100) as u8),
                            ) {
                                if let Some(s) = sessions.iter_mut().find(|x| x.sid == sid) {
                                    s.volume = vol;
                                    if let Some(ref mut e) = s.entry {
                                        e.volume = vol;
                                        if let Some(saved) = games.iter_mut().find(|g| g.id == e.id && g.host == e.host) {
                                            saved.volume = vol;
                                            config::save_games(&dir, &games);
                                        }
                                    }
                                }
                                // 0 にしたらエンジン側も消音・0 から戻したら解除
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                // タイルのつまみへ新しい値を送り直す（送っていなかったので、離すと元の値へ戻って見えた）
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                            }
                        }
                        Some("game_error") => {
                            if let WebViewId::Session(sid) = from {
                                let text: String = v["text"].as_str().unwrap_or("").chars().take(400).collect();
                                let _ = watch_tx.send(WatchCmd::Write("game_error", json!({ "sid": sid, "text": text })));
                            }
                        }
                        Some("image_retry") => {
                            if let WebViewId::Session(sid) = from {
                                let path: String = v["path"].as_str().unwrap_or("").chars().take(60).collect();
                                let _ = watch_tx.send(WatchCmd::Write("image_retry", json!({ "sid": sid, "path": path, "status": v["status"].as_i64().unwrap_or(0), "n": v["n"].as_u64().unwrap_or(0), "gave_up": v["gave_up"].as_bool() == Some(true) })));
                                // 取り直しても受け取れなかった。ゲームは黙って止まるので、代わりに知らせる
                                if v["gave_up"].as_bool() == Some(true) {
                                    if let Some(s) = sessions.iter().find(|s| s.sid == sid) {
                                        notice = Some((format!("「{}」の画像を受け取れませんでした。画面が進まないときは F5 で読み直してください", s.label()), Instant::now() + Duration::from_secs(20)));
                                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                    }
                                }
                            }
                        }
                        Some("game_net") => {
                            // 1回ぶんはせいぜい 3KB。ページが大きいものを送ってきたら残さない
                            if let WebViewId::Session(sid) = from {
                                if body.len() <= 8192 {
                                    let _ = watch_tx.send(WatchCmd::Write("game_net", json!({ "sid": sid, "open": v["open"], "last": v["last"], "held": v["held"], "frame": v["frame"] })));
                                }
                            }
                        }
                        Some("game_mem") => {
                            if let WebViewId::Session(sid) = from {
                                if let Some(s) = sessions.iter_mut().find(|s| s.sid == sid) {
                                    let mb = |k: &str| v[k].as_u64().unwrap_or(0).min(65_536) as u32;
                                    let (used, max) = (mb("used"), mb("max"));
                                    if let Some(a) = s.game_mem.note(used, max, v["abort"].as_bool() == Some(true)) {
                                        let msg = match a {
                                            freeze_guard::GameMemAlert::Low => format!("「{}」のメモリが残り少なくなりました（{used}/{max} MB）。区切りのよい所で F5 で読み直してください", s.label()),
                                            freeze_guard::GameMemAlert::Stopped => format!("「{}」の中身が止まりました（メモリ {used}/{max} MB）。F5 で読み直してください", s.label()),
                                        };
                                        let _ = watch_tx.send(WatchCmd::Write("game_mem", json!({ "sid": sid, "used": used, "max": max, "stopped": a == freeze_guard::GameMemAlert::Stopped })));
                                        notice = Some((msg, Instant::now() + Duration::from_secs(20)));
                                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                    }
                                }
                            }
                        }
                        Some("tile_fps") => {
                            if let WebViewId::Session(sid) = from {
                                if let Some(fps) = v["fps"].as_u64().map(|n| n.min(240) as u16) {
                                    if let Some(s) = sessions.iter_mut().find(|x| x.sid == sid) {
                                        s.last_fps = fps;
                                        s.fps_updated_at = Some(Instant::now());
                                        if fps > 0 {
                                            s.last_draw_at = Some(Instant::now());
                                        }
                                    }
                                }
                            }
                        }
                        Some("mv_layout") => {
                            if let Some(l) = v["layout"].as_str() {
                                gpu_runtime_paused = false;
                                settings.mv_layout = config::norm_mv_layout(l);
                                settings.save(&dir);
                                if view_mode == ViewMode::MultiView {
                                    layout_views(
                                        &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                        view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                                    );
                                    push_launcher(
                                        &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                        focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                    );
                                    sync_display(
                                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                    );
                                }
                            }
                        }
                        Some("mv_spotlight") => {
                            if let Some(sid) = v["sid"].as_u64().map(|n| n as usize) {
                                gpu_runtime_paused = false;
                                spotlight_sid = Some(sid);
                                focused_sid = Some(sid);
                                settings.mv_layout = "spotlight".to_string();
                                settings.save(&dir);
                                if view_mode == ViewMode::MultiView {
                                    layout_views(
                                        &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                        view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                                    );
                                    apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                    push_launcher(
                                        &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                        focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                    );
                                    sync_display(
                                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                    );
                                    sync_memo_overlay(main_hwnd, &sessions, view_mode, focused_sid, &kit, hidden_in_tray || boss_hidden || window.is_minimized());
                                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                }
                            }
                        }
                        Some("mv_spotlight_swap") => {
                            if let Some(sid) = v["sid"].as_u64().map(|n| n as usize) {
                                if let Some(target_idx) = sessions.iter().position(|s| s.sid == sid) {
                                    let cur_spot_idx = spotlight_sid
                                        .and_then(|sp| sessions.iter().position(|s| s.sid == sp))
                                        .or_else(|| sessions.iter().position(|s| s.detached_win.is_none()))
                                        .unwrap_or(0);
                                    swap_spotlight_in_order(&mut sessions, cur_spot_idx, target_idx);
                                    gpu_runtime_paused = false;
                                    spotlight_sid = Some(sid);
                                    focused_sid = Some(sid);
                                    settings.mv_layout = "spotlight".to_string();
                                    settings.mv_tile_order = sessions.iter().map(|s| s.key()).collect();
                                    settings.save(&dir);
                                    if view_mode == ViewMode::MultiView {
                                        layout_views(
                                            &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                            view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                                        );
                                        apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                        push_launcher(
                                            &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                            focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                        );
                                        sync_display(
                                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                        );
                                        sync_memo_overlay(main_hwnd, &sessions, view_mode, focused_sid, &kit, hidden_in_tray || boss_hidden || window.is_minimized());
                                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                    }
                                }
                            }
                        }
                        Some("mv_expand") => {
                            if let Some(sid) = v["sid"].as_u64().map(|n| n as usize) {
                                if let Some((cw, ch, on_game)) = sessions.iter().find(|s| s.sid == sid).map(|s| (s.cur_w, s.cur_h, s.on_game_host)) {
                                    gpu_runtime_paused = false;
                                    if settings.auto_optimal_res && on_game {
                                        let _ = apply_optimal_window_size(&window, cw, ch, &settings, is_fullscreen);
                                    }
                                    switch_view(
                                        &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                        &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                        &mut menu_open, &mut help_open, is_fullscreen, ViewMode::Single(sid),
                                    );
                                    apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                    sync_display(
                                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                    );
                                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                }
                            }
                        }
                        Some("tile_focus") => {
                            let sid_opt = v["sid"].as_u64().map(|n| n as usize).or(match from {
                                WebViewId::Session(sid) => Some(sid),
                                _ => None,
                            });
                            if let Some(sid) = sid_opt {
                                if focused_sid != Some(sid) {
                                    focused_sid = Some(sid);
                                    apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                    if view_mode == ViewMode::MultiView {
                                        push_launcher(
                                            &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                            focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                        );
                                        sync_display(
                                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                        );
                                    }
                                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                }
                            }
                        }
                        Some("mv_toggle_session_mute") => {
                            if let Some(sid) = v["sid"].as_u64().map(|n| n as usize) {
                                if let Some(s) = sessions.iter_mut().find(|x| x.sid == sid) {
                                    s.muted = !s.muted;
                                }
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                // 音量ミキサーのボタンの表示もすぐ変える
                                native_host::mixer_update(mixer_json(&sessions, &settings));
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                            }
                        }
                        Some("mv_reload_session") => {
                            if let Some(sid) = v["sid"].as_u64().map(|n| n as usize) {
                                if let Some(s) = sessions.iter().find(|x| x.sid == sid) {
                                    let u_json = last_usage.as_ref().map(|u| json!({ "mb": u.private_mb, "procs": u.processes })).unwrap_or(Value::Null);
                                    let _ = watch_tx.send(WatchCmd::Reload { sid, by: "mv_tile".into(), usage: u_json });
                                    if let Some(c) = s.core.as_ref() {
                                        unsafe { let _ = c.Reload(); }
                                    }
                                }
                            }
                        }
                        Some("mv_reload_all") => {
                            // v1.6.0（⑤）2 秒ずつずらして 1 本ずつ（見回りで読み直す）
                            stagger_queue = sessions.iter().map(|s| s.sid).collect();
                            notice = Some((format!("起動中 {} 件を 2 秒ずつずらして読み直します", sessions.len()), Instant::now() + Duration::from_secs(4)));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("mv_shot_all") => {
                            let tiles = compute_tiles(&window, &sessions, &settings, spotlight_sid, is_fullscreen);
                            for s in &sessions {
                                if let Some(c) = s.core.as_ref() {
                                    if let Some(t) = tiles.iter().find(|x| x.sid == s.sid) {
                                        let eff_int = settings.effective_integer_scale(s.entry.as_ref());
                                        let gw = s.cur_w.max(320) as f64;
                                        let gh = s.cur_h.max(240) as f64;
                                        let z = if s.on_game_host && s.game_only {
                                            fit_zoom_area(t.w as f64, t.game_h() as f64, eff_int, gw, gh)
                                        } else {
                                            1.0
                                        };
                                        let ox = ((t.w as f64 / z) - gw).max(0.0) / 2.0;
                                        let oy = ((t.game_h() as f64 / z) - gh).max(0.0) / 2.0;
                                        cdp_shot(c, &proxy, Some(s.sid), (ox, oy), t.w as f64 / z, t.game_h() as f64 / z, s.cur_w, s.cur_h, s.on_game_host && s.game_only);
                                    }
                                }
                            }
                        }
                        Some("launcher_browse") => {
                            if let Some(url) = v["url"].as_str() {
                                if url.starts_with("https://games.dmm.com/") || url.starts_with("https://games.dmm.co.jp/") {
                                    let existing_sid = sessions.iter().find(|s| s.entry.is_none()).map(|s| s.sid);
                                    let target_sid = if let Some(sid) = existing_sid {
                                        if let Some(s) = sessions.iter().find(|x| x.sid == sid) {
                                            let _ = s.webview.load_url(url);
                                        }
                                        Some(sid)
                                    } else {
                                        let sid = next_sid;
                                        next_sid += 1;
                                        let eff_muted = user_muted(&settings, boss_hidden) || (settings.auto_mute_bg && !is_focused);
                                        match spawn_session_webview(
                                            &window, &mut web_context, &mut shared_env, &args, &settings, &auth_path, sid, url, None,
                                            &proxy, &watch_tx, disabled_fkeys.clone(), fkey_edge,
                                            bar_height(settings.show_keybar), game_only_js(), effective_cdp,
                                            effective_runtime, eff_muted, &mut isolated_envs, &dir,
                                        ) {
                                            Ok(sess) => {
                                                sessions.push(sess);
                                                Some(sid)
                                            }
                                            Err(_) => None,
                                        }
                                    };
                                    if let Some(sid) = target_sid {
                                        switch_view(
                                            &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                            &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                            &mut menu_open, &mut help_open, is_fullscreen, ViewMode::Single(sid),
                                        );
                                        push_launcher(
                                            &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                            focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                        );
                                        sync_display(
                                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                        );
                                        notice = Some(("気になるゲームを開くと上部に追加ボタンが出ます（F7 でランチャーへ戻ります）".into(), Instant::now() + Duration::from_secs(8)));
                                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                    }
                                }
                            }
                        }
                        Some("launcher_play") => {
                            let id = v["id"].as_str().unwrap_or("");
                            let host = config::normalize_game_host(v["host"].as_str().unwrap_or(config::HOST_FANZA));
                            let force_new = v["new_window"].as_bool().unwrap_or(false);
                            let now_u = timer::now_unix_i64();
                            if let Some(idx) = games.iter().position(|g| g.id == id && g.host == host) {
                                games[idx].last_played = now_u;
                                let entry = games[idx].clone();
                                settings.last_game_key = entry.key();
                                settings.save(&dir);
                                config::save_games(&dir, &games);

                                if (force_new || settings.launch_new_window) && v["in_window"].as_bool() != Some(true) {
                                    let stem = entry.safe_icon_stem();
                                    let msg = if winutil::focus_existing_child(&dir, &stem) {
                                        format!("「{}」の別枠ウィンドウを前面に表示しました。", entry.name)
                                    } else if winutil::spawn_game_window(&entry.url(), profile_name.as_deref()) {
                                        format!("「{}」を別ウィンドウで起動しました。", entry.name)
                                    } else {
                                        "別ウィンドウの起動に失敗しました。".to_string()
                                    };
                                    push_launcher(
                                        &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                        focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                    );
                                    if let Some(_lwv) = launcher_wv.as_ref() {
                                        native_host::notice(&(msg));
                                    }
                                    notice = Some((msg, Instant::now() + Duration::from_secs(5)));
                                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                } else {
                                    gpu_runtime_paused = false;
                                    let existing = sessions
                                        .iter()
                                        .find(|s| s.entry.as_ref().map(|g| g.id == entry.id && g.host == entry.host).unwrap_or(false))
                                        .map(|s| s.sid);
                                    let target_sid = if let Some(sid) = existing {
                                        Some(sid)
                                    } else {
                                        let sid = next_sid;
                                        next_sid += 1;
                                        let url = entry.url();
                                        let eff_muted = user_muted(&settings, boss_hidden) || (settings.auto_mute_bg && !is_focused);
                                        match spawn_session_webview(
                                            &window, &mut web_context, &mut shared_env, &args, &settings, &auth_path, sid, &url,
                                            Some(entry), &proxy, &watch_tx, disabled_fkeys.clone(),
                                            fkey_edge, bar_height(settings.show_keybar), game_only_js(),
                                            effective_cdp, effective_runtime, eff_muted, &mut isolated_envs, &dir,
                                        ) {
                                            Ok(sess) => {
                                                sessions.push(sess);
                                                spawn_volume_apply(settings.volume, 700, settings.master_volume_internal);
                                                Some(sid)
                                            }
                                            Err(_) => None,
                                        }
                                    };
                                    if let Some(sid) = target_sid {
                                        // 分離ウィンドウのゲームは、本体の表示を変えずにその窓を前へ出す
                                        if sessions.iter().any(|s| s.sid == sid && s.detached_win.is_some()) {
                                            let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "launcher_switch_session", "sid": sid }).to_string() });
                                            return;
                                        }
                                        if view_mode != ViewMode::MultiView && settings.auto_optimal_res {
                                            if let Some(s) = sessions.iter().find(|x| x.sid == sid) {
                                                let _ = apply_optimal_window_size(&window, s.cur_w, s.cur_h, &settings, is_fullscreen);
                                            }
                                        }
                                        let next_vm = if view_mode == ViewMode::MultiView {
                                            focused_sid = Some(sid);
                                            ViewMode::MultiView
                                        } else {
                                            ViewMode::Single(sid)
                                        };
                                        switch_view(
                                            &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                            &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                            &mut menu_open, &mut help_open, is_fullscreen, next_vm,
                                        );
                                        apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                        push_launcher(
                                            &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                            focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                        );
                                        sync_display(
                                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                        );
                                        if settings.recording.replay_buffer.auto_start_on_game_launch && !recorder.ui_state().replay_active {
                                            if let Some(sess) = sessions.iter().find(|s| s.sid == sid) {
                                                let tgt = build_capture_target(
                                                    sess, &window, &sessions, &settings, view_mode, spotlight_sid,
                                                    is_fullscreen, menu_open, help_open, hidden_in_tray, gpu_runtime_paused,
                                                );
                                                features::privacy::set_recording_masks(Some(sess.sid), features::privacy::masks_for(&settings.v08.privacy_masks, &sess.key()));
                            recorder.start_replay(tgt, memory_opt::recording_cfg_for(&settings.recording, &settings.memory_opt, if view_mode == ViewMode::MultiView { sessions.len() } else { 0 }, true, None));
                                            }
                                        }
                                        refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                    }
                                }
                            }
                        }
                        Some("launcher_launch_favorites") => {
                            let favs: Vec<config::GameEntry> = games.iter().filter(|g| g.favorite).cloned().collect();
                            if favs.is_empty() {
                                if let Some(_lwv) = launcher_wv.as_ref() {
                                    native_host::notice("★お気に入り登録されたゲームがありません。カードの ☆ を押してお気に入りに追加してください。");
                                }
                                return;
                            }
                            let now_u = timer::now_unix_i64();
                            for g in &mut games {
                                if g.favorite {
                                    g.last_played = now_u;
                                }
                            }
                            config::save_games(&dir, &games);

                            let mut launched = 0usize;
                            for entry in &favs {
                                let already = sessions.iter().any(|s| {
                                    s.entry.as_ref().map(|g| g.id == entry.id && g.host == entry.host).unwrap_or(false)
                                });
                                if already {
                                    continue;
                                }
                                let sid = next_sid;
                                next_sid += 1;
                                let url = entry.url();
                                let eff_muted = user_muted(&settings, boss_hidden) || (settings.auto_mute_bg && !is_focused);
                                if let Ok(sess) = spawn_session_webview(
                                    &window, &mut web_context, &mut shared_env, &args, &settings, &auth_path, sid, &url,
                                    Some(entry.clone()), &proxy, &watch_tx,
                                    disabled_fkeys.clone(), fkey_edge, bar_height(settings.show_keybar),
                                    game_only_js(), effective_cdp, effective_runtime, eff_muted, &mut isolated_envs, &dir,
                                ) {
                                    sessions.push(sess);
                                    launched += 1;
                                }
                            }
                            apply_mv_tile_order(&mut sessions, &settings.mv_tile_order);
                            spawn_volume_apply(settings.volume, 900, settings.master_volume_internal);
                            gpu_runtime_paused = false;
                            if sessions.len() >= 2 {
                                switch_view(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                    &mut menu_open, &mut help_open, is_fullscreen, ViewMode::MultiView,
                                );
                            } else if let Some(first_sid) = sessions.first().map(|s| s.sid) {
                                switch_view(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                    &mut menu_open, &mut help_open, is_fullscreen, ViewMode::Single(first_sid),
                                );
                            }
                            apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            notice = Some((format!("お気に入り {} 件を起動しました", launched.max(favs.len())), Instant::now() + Duration::from_secs(5)));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("group_save") => {
                            let orig = v["orig_name"].as_str().unwrap_or("").trim();
                            let name = v["name"].as_str().unwrap_or("").trim().to_string();
                            let layout = config::norm_mv_layout(v["layout"].as_str().unwrap_or("auto"));
                            let keys: Vec<String> = v["keys"]
                                .as_array()
                                .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string())).filter(|s| !s.is_empty()).collect())
                                .unwrap_or_default();
                            if !name.is_empty() && !keys.is_empty() {
                                if !orig.is_empty() && orig != name {
                                    groups.retain(|g| g.name != orig);
                                }
                                if let Some(existing) = groups.iter_mut().find(|g| g.name == name) {
                                    existing.keys = keys;
                                    existing.layout = layout;
                                } else {
                                    groups.push(config::GameGroup { name: name.clone(), keys, layout });
                                }
                                config::save_groups(&dir, &groups);
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                                notice = Some((format!("起動グループ「{name}」を保存しました"), Instant::now() + Duration::from_secs(4)));
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            }
                        }
                        Some("group_delete") => {
                            let name = v["name"].as_str().unwrap_or("").trim();
                            groups.retain(|g| g.name != name);
                            config::save_groups(&dir, &groups);
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                        }
                        Some("group_launch") => {
                            let name = v["name"].as_str().unwrap_or("").trim();
                            if let Some(grp) = groups.iter().find(|g| g.name == name).cloned() {
                                let now_u = timer::now_unix_i64();
                                let mut launched = 0usize;
                                let mut target_sids: Vec<usize> = Vec::new();
                                for key in &grp.keys {
                                    if let Some(entry) = games.iter_mut().find(|g| g.key() == *key) {
                                        entry.last_played = now_u;
                                        let cloned = entry.clone();
                                        if let Some(esid) = sessions.iter().find(|s| s.key() == *key).map(|s| s.sid) {
                                            target_sids.push(esid);
                                            continue;
                                        }
                                        let sid = next_sid;
                                        next_sid += 1;
                                        let url = cloned.url();
                                        let eff_muted = user_muted(&settings, boss_hidden) || (settings.auto_mute_bg && !is_focused);
                                        if let Ok(sess) = spawn_session_webview(
                                            &window, &mut web_context, &mut shared_env, &args, &settings, &auth_path, sid, &url,
                                            Some(cloned), &proxy, &watch_tx,
                                            disabled_fkeys.clone(), fkey_edge, bar_height(settings.show_keybar),
                                            game_only_js(), effective_cdp, effective_runtime, eff_muted, &mut isolated_envs, &dir,
                                        ) {
                                            sessions.push(sess);
                                            target_sids.push(sid);
                                            launched += 1;
                                        }
                                    }
                                }
                                config::save_games(&dir, &games);
                                settings.mv_layout = config::norm_mv_layout(&grp.layout);
                                settings.save(&dir);
                                spawn_volume_apply(settings.volume, 900, settings.master_volume_internal);
                                gpu_runtime_paused = false;
                                if sessions.len() >= 2 {
                                    spotlight_sid = target_sids.first().copied();
                                    switch_view(
                                        &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                        &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                        &mut menu_open, &mut help_open, is_fullscreen, ViewMode::MultiView,
                                    );
                                } else if let Some(first_sid) = target_sids.first().copied().or_else(|| sessions.first().map(|s| s.sid)) {
                                    switch_view(
                                        &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                        &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                        &mut menu_open, &mut help_open, is_fullscreen, ViewMode::Single(first_sid),
                                    );
                                }
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                notice = Some((
                                    format!("グループ「{}」を起動しました（新規 {launched} 件）", grp.name),
                                    Instant::now() + Duration::from_secs(5),
                                ));
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            }
                        }
                        Some("jump_game_key") => {
                            let key = v["key"].as_str().unwrap_or("");
                            if let Some(tsid) = sessions.iter().find(|s| s.key() == key).map(|s| s.sid) {
                                // 分離ウィンドウのゲームは、本体の表示を変えずにその窓を前へ出す
                                if sessions.iter().any(|s| s.sid == tsid && s.detached_win.is_some()) {
                                    let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "launcher_switch_session", "sid": tsid }).to_string() });
                                    return;
                                }
                                let next_vm = if view_mode == ViewMode::MultiView {
                                    focused_sid = Some(tsid);
                                    ViewMode::MultiView
                                } else {
                                    ViewMode::Single(tsid)
                                };
                                switch_view(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                    &mut menu_open, &mut help_open, is_fullscreen, next_vm,
                                );
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            }
                        }
                        Some("profile_launch") => {
                            let raw = v["name"].as_str().unwrap_or("");
                            let clean = config::sanitize_profile_name(raw);
                            let launch_arg = clean.as_deref().unwrap_or("");
                            if let Some(ref p) = clean {
                                let _ = std::fs::create_dir_all(dir.join("profiles").join(p));
                            }
                            if winutil::spawn_profile_window(launch_arg) {
                                let label = clean.as_deref().unwrap_or("標準");
                                notice = Some((
                                    format!("プロファイル「{label}」を別ウィンドウで起動しました"),
                                    Instant::now() + Duration::from_secs(5),
                                ));
                            } else {
                                notice = Some(("別プロファイルの起動に失敗しました".into(), Instant::now() + Duration::from_secs(4)));
                            }
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("toggle_clip_rec") => {
                            let _ = proxy.send_event(UserEvent::Hotkey(HotkeyAction::ToggleClipRec));
                        }
                        Some("toggle_video_rec") => {
                            if let Some(req_sid) = v["sid"].as_u64().map(|n| n as usize) {
                                let st = recorder.ui_state();
                                if st.is_recording && st.target_sid == Some(req_sid) {
                                    recorder.stop_recording();
                                    notice = Some(("録画を停止して保存しています…".into(), Instant::now() + Duration::from_secs(4)));
                                } else if let Some((_, r)) = solo_recs.get(&req_sid) {
                                    r.stop_recording();
                                    notice = Some(("個別録画を停止して保存しています…".into(), Instant::now() + Duration::from_secs(4)));
                                } else if st.is_recording {
                                    // 個別録画：このゲームだけの録画機を足す（ほかの録画は続けたまま）
                                    if let Some(sess) = sessions.iter().find(|s| s.sid == req_sid) {
                                        let mut tgt = build_capture_target(
                                            sess, &window, &sessions, &settings, view_mode, spotlight_sid,
                                            is_fullscreen, menu_open, help_open, hidden_in_tray, gpu_runtime_paused,
                                        );
                                        tgt.use_upscaler_tap = false;
                                        features::privacy::set_recording_masks(Some(sess.sid), features::privacy::masks_for(&settings.v08.privacy_masks, &sess.key()));
                                        let px = proxy.clone();
                                        // #75 超解像の取り込み口は本録画のもの。共用すると個別録画の開始・終了で本録画の取り込みが切れる
                                        let own_tap = Arc::new(recorder::UpscalerFrameTap::new());
                                        let r = recorder::RecordingController::spawn(dir.clone(), own_tap, user_muted(&settings, boss_hidden) || sess.muted, move |ev| {
                                            let _ = px.send_event(UserEvent::Recorder(ev));
                                        });
                                        r.start_recording(
                                            tgt,
                                            memory_opt::recording_cfg_for(&settings.recording, &settings.memory_opt, if view_mode == ViewMode::MultiView { sessions.len() } else { 0 }, false, None),
                                        );
                                        solo_recs.insert(req_sid, (Instant::now(), r));
                                        recorder::set_solo_recs(solo_recs.iter().map(|(sid, (_, r))| (*sid, r.muted_arc())).collect());
                                        apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                        notice = Some((
                                            format!("● 個別録画を開始しました（{}・同時 {} 本）", sess.label(), solo_recs.len() + 1),
                                            Instant::now() + Duration::from_secs(4),
                                        ));
                                    }
                                } else if let Some(sess) = sessions.iter().find(|s| s.sid == req_sid) {
                                    let tgt = build_capture_target(
                                        sess, &window, &sessions, &settings, view_mode, spotlight_sid,
                                        is_fullscreen, menu_open, help_open, hidden_in_tray, gpu_runtime_paused,
                                    );
                                    features::privacy::set_recording_masks(Some(sess.sid), features::privacy::masks_for(&settings.v08.privacy_masks, &sess.key()));
                            recorder.start_recording(tgt, {
                                let rs = recorder.ui_state();
                                memory_opt::recording_cfg_for(&settings.recording, &settings.memory_opt, if view_mode == ViewMode::MultiView { sessions.len() } else { 0 }, false, rs.replay_active.then_some(rs.fps))
                            });
                                    notice = Some((format!("● タイル録画を開始しました（{}）", sess.label()), Instant::now() + Duration::from_secs(4)));
                                }
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            } else {
                                let _ = proxy.send_event(UserEvent::Hotkey(HotkeyAction::ToggleVideoRec));
                            }
                        }
                        Some("toggle_full_rec") => {
                            // v1.0 全画面録画：メイン窓の中身をまるごと（全体管理ビューなら全タイルと見出しごと・キーバーは除く）
                            let st = recorder.ui_state();
                            if st.is_recording {
                                recorder.stop_recording();
                                notice = Some(("録画を停止して保存しています…".into(), Instant::now() + Duration::from_secs(4)));
                            } else if sessions.is_empty() {
                                notice = Some(("録画するゲームを先に起動してください".into(), Instant::now() + Duration::from_secs(3)));
                            } else {
                                let pid = sessions
                                    .iter()
                                    .find(|s| s.detached_win.is_none())
                                    .or(sessions.first())
                                    .map(|s| s.web_process_pid())
                                    .unwrap_or(0);
                                let bh = if is_fullscreen { 0.0 } else { bar_height(settings.show_keybar) };
                                let tgt = recorder::CaptureTarget {
                                    sid: None,
                                    game_id: if view_mode == ViewMode::MultiView { "multiview".into() } else { "window".into() },
                                    hwnd: main_hwnd,
                                    target_pid: pid,
                                    client_sub_rect: None,
                                    bottom_inset_px: (bh * window.scale_factor()).round().max(0.0) as u32,
                                    use_upscaler_tap: false,
                                };
                                // 録り始める前に、今見えている全部のゲームの目隠しを窓の中の位置へ写しておく
                                REC_FULL_INSET.store(tgt.bottom_inset_px as i32, Ordering::Relaxed);
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                recorder.start_recording(tgt, {
                                    let rs = recorder.ui_state();
                                    memory_opt::recording_cfg_for(&settings.recording, &settings.memory_opt, if view_mode == ViewMode::MultiView { sessions.len() } else { 0 }, false, rs.replay_active.then_some(rs.fps))
                                });
                                notice = Some(("● 全画面録画を開始しました（もう一度押すと停止して保存）".into(), Instant::now() + Duration::from_secs(4)));
                            }
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("save_replay") => {
                            let _ = proxy.send_event(UserEvent::Hotkey(HotkeyAction::SaveReplay));
                        }
                        Some("toggle_replay_buffer") => {
                            let _ = proxy.send_event(UserEvent::Hotkey(HotkeyAction::ToggleReplayBuffer));
                        }
                        Some("recording_cfg") => {
                            let ff_changed = settings.recording.apply_patch(&v);
                            settings.save(&dir);
                            if ff_changed {
                                let px = proxy.clone();
                                recorder.probe_async(settings.recording.ffmpeg_path.clone(), move |c| {
                                    let _ = px.send_event(UserEvent::Recorder(recorder::RecorderEvent::CapabilitiesUpdated(c)));
                                });
                            }
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                        }
                        Some("recording_probe") => {
                            let px = proxy.clone();
                            recorder.probe_async(settings.recording.ffmpeg_path.clone(), move |c| {
                                let _ = px.send_event(UserEvent::Recorder(recorder::RecorderEvent::CapabilitiesUpdated(c)));
                            });
                        }
                        Some("browse_recording_dir") => {
                            let px = proxy.clone();
                            let (cur_dir, _) = settings.recording.resolve_output_dirs(&dir);
                            std::thread::spawn(move || {
                                if let Some(p) = winutil::pick_folder_dialog(Some(&cur_dir)) {
                                    let _ = px.send_event(UserEvent::BrowsePicked { kind: "rec_dir", path: p });
                                }
                            });
                        }
                        Some("browse_ffmpeg_path") => {
                            let px = proxy.clone();
                            let init = settings
                                .recording
                                .ffmpeg_path
                                .as_deref()
                                .and_then(|s| std::path::Path::new(s).parent().map(|p| p.to_path_buf()));
                            std::thread::spawn(move || {
                                if let Some(p) = winutil::pick_exe_dialog(init.as_deref()) {
                                    let _ = px.send_event(UserEvent::BrowsePicked { kind: "ffmpeg", path: p });
                                }
                            });
                        }
                        Some("clear_dmm_shell_cache") => {
                            for s in &sessions {
                                if let Some(c) = s.core.as_ref() {
                                    clear_dmm_shell_cache(c);
                                }
                            }
                            notice = Some((
                                "DMM 外枠キャッシュ＆ServiceWorker を即時消去しました（ログイン＆2 GB 資産は保持）".into(),
                                Instant::now() + Duration::from_secs(6),
                            ));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("launcher_reorder") => {
                            let from_k = v["from_key"].as_str().unwrap_or("");
                            let to_k = v["to_key"].as_str().unwrap_or("");
                            if let (Some(i), Some(j)) = (
                                games.iter().position(|g| g.key() == from_k),
                                games.iter().position(|g| g.key() == to_k),
                            ) {
                                if i != j && games[i].favorite == games[j].favorite {
                                    let item = games.remove(i);
                                    // 落とした相手の位置に入る（前から動かせば相手の後ろ、後ろから動かせば相手の前）
                                    games.insert(j, item);
                                    config::save_games(&dir, &games);
                                    push_launcher(
                                        &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                        focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                    );
                                }
                            }
                        }
                        Some("launcher_create_shortcut") => {
                            let id = v["id"].as_str().unwrap_or("");
                            let host = config::normalize_game_host(v["host"].as_str().unwrap_or(config::HOST_FANZA));
                            let name = v["name"].as_str().unwrap_or(id);
                            let url = games
                                .iter()
                                .find(|g| g.id == id && g.host == host)
                                .map(|g| g.url())
                                .unwrap_or_else(|| format!("https://{host}/game/{id}"));
                            let msg = match winutil::create_desktop_shortcut(name, &url, id) {
                                Ok(p) => format!("デスクトップにショートカットを作成しました（{}）", p.file_name().unwrap_or_default().to_string_lossy()),
                                Err(e) => format!("ショートカット作成に失敗しました：{e}"),
                            };
                            if let Some(_lwv) = launcher_wv.as_ref() {
                                native_host::notice(&(msg));
                            }
                        }
                        Some("audio_level") => {
                            // #8 ページの音量計からの報告（自動補正をかける前の大きさ）
                            if !settings.v08.audio_normalizer_enabled {
                                return;
                            }
                            let WebViewId::Session(src_sid) = from else { return };
                            let Some(rms) = v["rms"].as_f64() else { return };
                            let before = features::normalizer::shared_gain(src_sid, true);
                            let after = features::normalizer::feed_shared(src_sid, rms as f32);
                            if (after - before).abs() >= 0.015 {
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                            }
                        }
                        Some("v08_set") => {
                            // v0.8〜v0.9 の設定（F9）。届いた項目だけ上書きし、範囲の確認は from_json に任せる
                            let mut cur = settings.v08.to_value();
                            if let (Some(obj), Some(src)) = (cur.as_object_mut(), v.as_object()) {
                                for (k, val) in src {
                                    if k == "t" || !obj.contains_key(k) || k == "privacy_masks" || k == "alerts" {
                                        continue;
                                    }
                                    match (obj.get_mut(k), val) {
                                        (Some(Value::Object(dst)), Value::Object(inner)) => {
                                            for (ik, iv) in inner {
                                                dst.insert(ik.clone(), iv.clone());
                                            }
                                        }
                                        _ => {
                                            obj.insert(k.clone(), val.clone());
                                        }
                                    }
                                }
                            }
                            settings.v08 = features::V08Config::from_json(&cur);
                            if !settings.v08.audio_normalizer_enabled {
                                features::normalizer::shared_reset();
                            }
                            if !settings.v08.idle.enabled && features::idle::is_active() {
                                features::idle::set_active(false);
                                idle_state.active = false;
                            }
                            settings.save(&dir);
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        Some("fast_cors_remove") => {
                            if let Some(h) = v["host"].as_str() {
                                features::fast_cors::remove_host(h);
                            }
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                        }
                        Some("fast_cors_clear") => {
                            features::fast_cors::clear_hosts();
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                        }
                        Some("hotkey_set") => {
                            if let Some(id) = v["id"].as_str() {
                                let mods = v["mods"].as_u64().unwrap_or(0) as u8;
                                let vk = v["vk"].as_u64().unwrap_or(0) as u32;
                                settings.hotkeys.set(id, features::hotkeys::HotkeyBind::new(mods, vk));
                                features::hotkeys::set_active(&settings.hotkeys);
                                settings.save(&dir);
                                if menu_open {
                                    push_menu(
                                        &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                        boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                        crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                        &last_burst_summary, &last_usage, &latest_release,
                                    );
                                }
                            }
                        }
                        Some("hotkey_reset") => {
                            let id = v["id"].as_str().unwrap_or("");
                            if id.is_empty() {
                                settings.hotkeys = features::hotkeys::HotkeyMap::default();
                            } else {
                                settings.hotkeys.reset_one(id);
                            }
                            features::hotkeys::set_active(&settings.hotkeys);
                            settings.save(&dir);
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                        }
                        Some("storage_rot_set") => {
                            settings.storage_rot = features::storage_rot::StorageRotConfig::from_json(&v);
                            settings.save(&dir);
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                        }
                        Some("storage_rot_now") => {
                            let d = dir.clone();
                            let rd = settings.recording.resolve_output_dirs(&dir).0;
                            let cfg = settings.storage_rot.clone();
                            let px = proxy.clone();
                            std::thread::spawn(move || {
                                let (n, mb) = features::storage_rot::run_cleanup(&d, &rd, &cfg);
                                let msg = if n == 0 {
                                    "整理対象のファイルはありませんでした".to_string()
                                } else {
                                    format!("メディアを整理しました（{n} 件 / {:.1} MB 削減）", mb as f64 / 1_048_576.0)
                                };
                                let _ = px.send_event(UserEvent::Notice(msg));
                            });
                        }
                        Some("notify_pick_wav") => {
                            if let Some(p) = winutil::pick_file_dialog("WAV 音声 (*.wav)", "*.wav") {
                                settings.notify.wav_path = p.to_string_lossy().into_owned();
                                settings.save(&dir);
                                if menu_open {
                                    push_menu(
                                        &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                        boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                        crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                        &last_burst_summary, &last_usage, &latest_release,
                                    );
                                }
                            }
                        }
                        Some("notify_clear_wav") => {
                            settings.notify.wav_path.clear();
                            settings.save(&dir);
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                        }
                        Some("notify_test_wav") => {
                            features::notify_cfg::play_sound(&settings.notify.wav_path);
                        }
                        Some("notify_route_set") => {
                            if let Some(kind) = v["kind"].as_str() {
                                let cur = settings.notify.route(kind);
                                let nr = features::notify_cfg::NotifyRoute {
                                    sound: v["sound"].as_bool().unwrap_or(cur.sound),
                                    toast: v["toast"].as_bool().unwrap_or(cur.toast),
                                    webhook: v["webhook"].as_bool().unwrap_or(cur.webhook),
                                    night_webhook_only: v["night_webhook_only"].as_bool().unwrap_or(cur.night_webhook_only),
                                };
                                settings.notify.routes.insert(kind.to_string(), nr);
                                settings.save(&dir);
                                if menu_open {
                                    push_menu(
                                        &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                        boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                        crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                        &last_burst_summary, &last_usage, &latest_release,
                                    );
                                }
                            }
                        }
                        Some("crop_toggle") => {
                            // v1.5.0（B-04）切り抜き表示：かかっていれば外す、なければ範囲を選んでもらう
                            if let Some(sid) = target_sid_for_focus(view_mode, focused_sid, &sessions) {
                                if upscale::crop_of(sid).is_some() {
                                    upscale::set_crop_for(sid, None);
                                    native_host::toast("切り抜き表示をやめました", None, 3000, false);
                                    sync_display(
                                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                    );
                                } else if !upscale::pill().0 {
                                    native_host::toast("切り抜き表示は GPU 超解像が動いているときに使えます（キーバーの札が緑のとき）", None, 6000, true);
                                } else {
                                    let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "select_rect_start", "mode": "crop" }).to_string() });
                                }
                            }
                        }
                        Some("select_rect_start") => {
                            // プライバシーマスク・OCR・画面アラートの範囲をゲーム画面の上でドラッグして選ぶ
                            let mode = match v["mode"].as_str().unwrap_or("") {
                                "privacy" => "privacy",
                                "ocr" => "ocr",
                                "alert" => "alert",
                                "alert_image" => "alert_image",
                                "crop" => "crop",
                                _ => return,
                            };
                            let Some(s) = target_sid_for_focus(view_mode, focused_sid, &sessions).and_then(|id| sessions.iter().find(|s| s.sid == id)) else {
                                notice = Some(("先にゲーム画面を表示してください".into(), Instant::now() + Duration::from_secs(4)));
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                return;
                            };
                            menu_open = false;
                            native_host::menu(&json!({ "open": false }));
                            let _ = s.webview.evaluate_script(&format!(
                                "window.__apSelectRect && window.__apSelectRect({})",
                                json!(mode)
                            ));
                            let _ = s.webview.focus();
                        }
                        Some("rect_selected") => {
                            let WebViewId::Session(src_sid) = from else { return };
                            let Some(s) = sessions.iter().find(|s| s.sid == src_sid) else { return };
                            let arr4 = |k: &str| -> Option<[f64; 4]> {
                                let a: Vec<f64> = v[k].as_array()?.iter().filter_map(|x| x.as_f64()).collect();
                                (a.len() == 4).then(|| [a[0], a[1], a[2], a[3]])
                            };
                            let key = s.key();
                            match v["mode"].as_str().unwrap_or("") {
                                "privacy" => {
                                    let Some(g) = arr4("game") else { return };
                                    let n = settings.v08.privacy_masks.iter().filter(|m| m.game_key == key).count();
                                    if n >= features::privacy::MAX_MASKS_PER_GAME {
                                        notice = Some(("このゲームのマスクは 8 個までです".into(), Instant::now() + Duration::from_secs(4)));
                                    } else if let Some(m) = features::privacy::PrivacyMask::from_json(&json!({
                                        "game_key": key, "x": g[0], "y": g[1], "w": g[2], "h": g[3],
                                        "label": format!("範囲{}", n + 1),
                                    })) {
                                        settings.v08.privacy_masks.push(m);
                                        settings.save(&dir);
                                        notice = Some(("🙈 プライバシーマスクを追加しました（スクショ・GIF・動画にだけモザイク）".into(), Instant::now() + Duration::from_secs(5)));
                                    }
                                }
                                "alert" => {
                                    let Some(g) = arr4("game") else { return };
                                    if let Some(r) = features::alerts::AlertRule::from_json(&json!({
                                        "kind": "color", "game_key": key, "rect": [g[0], g[1], g[2], g[3]],
                                        "label": format!("画面の変化（{}）", s.label()),
                                    })) {
                                        settings.v08.alerts.push(r);
                                        settings.save(&dir);
                                        notice = Some(("🔔 画面の変化アラートを追加しました（今の色を基準にします）".into(), Instant::now() + Duration::from_secs(5)));
                                    }
                                }
                                "alert_image" => {
                                    let Some(g) = arr4("game") else { return };
                                    if let Some(r) = features::alerts::AlertRule::from_json(&json!({
                                        "kind": "image", "game_key": key, "rect": [g[0], g[1], g[2], g[3]],
                                        "label": format!("見本と同じ見た目（{}）", s.label()),
                                    })) {
                                        settings.v08.alerts.push(r);
                                        settings.save(&dir);
                                        notice = Some(("🖼 見た目のアラートを追加しました（今の見た目を見本にします）".into(), Instant::now() + Duration::from_secs(5)));
                                    }
                                }
                                "crop" => {
                                    let Some(g) = arr4("game") else { return };
                                    upscale::set_crop_for(s.sid, Some([g[0] as f32, g[1] as f32, g[2] as f32, g[3] as f32]));
                                    native_host::toast("✂ 選んだ範囲を拡大表示しています（もう一度「切り抜き」でやめます・超解像後の録画ならこの範囲が録られます）", None, 6000, false);
                                    sync_display(
                                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                    );
                                }
                                "ocr" => {
                                    let (Some(vr), Some(vw)) = (arr4("view"), v["vw"].as_f64()) else { return };
                                    if let Some(c) = s.core.as_ref() {
                                        features::ocr::capture_and_recognize(c, vr, vw, proxy.clone());
                                        notice = Some(("📝 文字を読み取っています…".into(), Instant::now() + Duration::from_secs(3)));
                                    }
                                }
                                _ => {}
                            }
                            // 録画・リプレイ・個別録画・全画面録画のどれが動いていても、すぐ新しい目隠しにする
                            sync_privacy_masks(&sessions, &settings);
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("privacy_del") | Some("alert_del") | Some("alert_toggle") => {
                            let Some(idx) = v["idx"].as_u64().map(|n| n as usize) else { return };
                            match v["t"].as_str() {
                                Some("privacy_del") if idx < settings.v08.privacy_masks.len() => {
                                    settings.v08.privacy_masks.remove(idx);
                                }
                                Some("alert_del") if idx < settings.v08.alerts.len() => {
                                    settings.v08.alerts.remove(idx);
                                    // 番号がずれるので、覚えた状態は全部やり直す
                                    alert_color.clear();
                                    alert_image.clear();
                                    alert_audio.clear();
                                }
                                Some("alert_toggle") if idx < settings.v08.alerts.len() => {
                                    let a = &mut settings.v08.alerts[idx];
                                    a.enabled = !a.enabled;
                                    // 止めていた間の変化を「今変わった」と取り違えない
                                    alert_color.clear();
                                    alert_image.clear();
                                    alert_audio.clear();
                                }
                                _ => return,
                            }
                            settings.save(&dir);
                            // 録画・リプレイ・個別録画・全画面録画のどれが動いていても、すぐ新しい目隠しにする
                            sync_privacy_masks(&sessions, &settings);
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        Some("alert_add_audio") => {
                            let scope_all = v["scope"].as_str() == Some("all");
                            let key = target_sid_for_focus(view_mode, focused_sid, &sessions)
                                .and_then(|id| sessions.iter().find(|s| s.sid == id))
                                .map(|s| s.key());
                            if !scope_all && key.is_none() {
                                notice = Some(("先にゲームを表示してください".into(), Instant::now() + Duration::from_secs(4)));
                            } else if let Some(r) = features::alerts::AlertRule::from_json(&json!({
                                "kind": "audio",
                                "game_key": if scope_all { "*".to_string() } else { key.unwrap_or_default() },
                                "label": "音が鳴りました",
                            })) {
                                settings.v08.alerts.push(r);
                                settings.save(&dir);
                                notice = Some(("🔔 音のアラートを追加しました（無音 → 音が鳴ったら通知）".into(), Instant::now() + Duration::from_secs(5)));
                            }
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        Some("ws_save") => {
                            let name: String = v["name"].as_str().unwrap_or("").trim().chars().take(40).collect();
                            if name.is_empty() {
                                return;
                            }
                            let ws = build_workspace(&name, &window, is_fullscreen, view_mode, &settings, &sessions);
                            features::workspace::upsert(&mut workspaces, ws);
                            features::workspace::save(&dir, &workspaces);
                            notice = Some((format!("💾 ワークスペース「{name}」を保存しました"), Instant::now() + Duration::from_secs(4)));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "ws_list" }).to_string() });
                        }
                        Some("ws_list") => {
                            if let Some(_lwv) = launcher_wv.as_ref() {
                                let names: Vec<Value> = workspaces
                                    .iter()
                                    .map(|w| json!({ "name": w.name, "games": w.all_games().len(), "detached": w.detached.len(), "view": w.view }))
                                    .collect();
                                native_host::workspaces(Value::Array(names));
                            }
                        }
                        Some("ws_delete") => {
                            let name = v["name"].as_str().unwrap_or("");
                            workspaces.retain(|w| w.name != name);
                            features::workspace::save(&dir, &workspaces);
                            let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "ws_list" }).to_string() });
                        }
                        Some("ws_apply") => {
                            // 足りないゲームを起動してから（同じ順番で処理される）配置を戻す
                            let name = v["name"].as_str().unwrap_or("").to_string();
                            let Some(ws) = workspaces.iter().find(|w| w.name == name).cloned() else { return };
                            if is_child_window {
                                return;
                            }
                            for k in ws.all_games() {
                                if sessions.iter().any(|s| s.key() == k) {
                                    continue;
                                }
                                if let Some(g) = games.iter().find(|g| g.key() == k) {
                                    let _ = proxy.send_event(UserEvent::Ipc {
                                        from: WebViewId::Launcher,
                                        body: json!({ "t": "launcher_play", "id": g.id, "host": g.host, "new_window": false, "in_window": true }).to_string(),
                                    });
                                }
                            }
                            let _ = proxy.send_event(UserEvent::Ipc {
                                from: WebViewId::Launcher,
                                body: json!({ "t": "ws_arrange", "name": name }).to_string(),
                            });
                        }
                        Some("restore_last_session") => {
                            if is_child_window {
                                return;
                            }
                            let Some(ws) = features::workspace::load_last_session(&dir) else { return };
                            // #53 起動時の遅延復元：前に見ていた 1 本だけ開き、ほかはゲーム一覧から開く
                            let lazy = v["lazy"].as_bool() == Some(true);
                            let all = ws.all_games();
                            let to_open: Vec<String> = if lazy { ws.first_to_open().into_iter().collect() } else { all.clone() };
                            if lazy && all.len() > to_open.len() {
                                notice = Some((
                                    format!("前回のゲームは 1 本だけ開きました。ほかの {} 本はゲーム一覧から開けます", all.len() - to_open.len()),
                                    Instant::now() + Duration::from_secs(8),
                                ));
                            }
                            for k in to_open {
                                if sessions.iter().any(|s| s.key() == k) {
                                    continue;
                                }
                                if let Some(g) = games.iter().find(|g| g.key() == k) {
                                    let _ = proxy.send_event(UserEvent::Ipc {
                                        from: WebViewId::Launcher,
                                        body: json!({ "t": "launcher_play", "id": g.id, "host": g.host, "new_window": false, "in_window": true }).to_string(),
                                    });
                                }
                            }
                            let _ = proxy.send_event(UserEvent::Ipc {
                                from: WebViewId::Launcher,
                                body: json!({ "t": "ws_arrange", "last_session": true }).to_string(),
                            });
                        }
                        Some("ws_arrange") => {
                            let is_last = v["last_session"].as_bool() == Some(true);
                            let name = v["name"].as_str().unwrap_or("").to_string();
                            let ws_opt = if is_last {
                                features::workspace::load_last_session(&dir)
                            } else {
                                workspaces.iter().find(|w| w.name == name).cloned()
                            };
                            let Some(ws) = ws_opt else { return };
                            let sid_of = |k: &str| sessions.iter().find(|s| s.key() == k).map(|s| s.sid);
                            if ws.main_maximized {
                                window.set_maximized(true);
                            } else if let Some(b) = ws.main_bounds {
                                window.set_maximized(false);
                                if winutil::is_pos_on_screen(b[0], b[1], b[2], b[3]) {
                                    window.set_outer_position(PhysicalPosition::new(b[0], b[1]));
                                }
                                window.set_inner_size(PhysicalSize::new(b[2].max(640) as u32, b[3].max(480) as u32));
                            }
                            if !ws.mv_layout.is_empty() {
                                settings.mv_layout = ws.mv_layout.clone();
                            }
                            let mut queue: Vec<Value> = Vec::new();
                            for k in &ws.main_games {
                                if let Some(sid) = sid_of(k) {
                                    if sessions.iter().any(|s| s.sid == sid && s.detached_win.is_some()) {
                                        queue.push(json!({ "t": "detach_move", "sid": sid, "target": "main", "no_switch": true }));
                                    }
                                }
                            }
                            for d in &ws.detached {
                                let sids: Vec<usize> = d.tabs.iter().filter_map(|k| sid_of(k)).collect();
                                let Some(first) = sids.first().copied() else { continue };
                                queue.push(json!({ "t": "detach_move", "sid": first, "target": "new", "bounds": d.bounds, "no_focus": true }));
                                for sid in sids.iter().skip(1) {
                                    queue.push(json!({ "t": "detach_move", "sid": sid, "target": "with", "with_sid": first }));
                                }
                                if let Some(a) = d.active.as_deref().and_then(sid_of) {
                                    queue.push(json!({ "t": "detach_move", "sid": a, "target": "with", "with_sid": first }));
                                }
                            }
                            match ws.view.as_str() {
                                "multi" => queue.push(json!({ "t": "mv_enter" })),
                                "single" => {
                                    if let Some(sid) = ws.single_game.as_deref().and_then(sid_of) {
                                        queue.push(json!({ "t": "launcher_switch_session", "sid": sid }));
                                    }
                                }
                                _ => {}
                            }
                            for m in queue {
                                let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: m.to_string() });
                            }
                            if !ws.volumes.is_empty() {
                                for s in &mut sessions {
                                    if let Some(&vol) = ws.volumes.get(&s.key()) {
                                        s.volume = vol.min(100);
                                    }
                                }
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                sync_iso_volumes(&sessions, &settings);
                                sync_page_volumes(&sessions, &settings);
                            }
                            settings.save(&dir);
                            let label = if is_last { "前回のセッション".to_string() } else { format!("ワークスペース「{name}」") };
                            notice = Some((format!("🗂 {label}を戻しました"), Instant::now() + Duration::from_secs(4)));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("gallery_list") => {
                            features::marks::refresh();
                            let md = media_dirs_for(&settings, &dir, &clip_dir, &shot_dir);
                            let caps = recorder.capabilities();
                            if caps.ffmpeg_exe.is_none() {
                                let px = proxy.clone();
                                recorder.probe_async(settings.recording.ffmpeg_path.clone(), move |c| {
                                    let _ = px.send_event(UserEvent::Recorder(recorder::RecorderEvent::CapabilitiesUpdated(c)));
                                });
                            }
                            if let Some(_lwv) = launcher_wv.as_ref() {
                                let list = features::gallery::list_with_favs(&md, 300, Some(&dir));
                                native_host::gallery(json!({ "items": list, "ffmpeg": caps.ffmpeg_exe.is_some() }));
                            }
                        }
                        Some("gallery_open") | Some("gallery_delete") | Some("gallery_trim") | Some("gallery_compress") => {
                            let md = media_dirs_for(&settings, &dir, &clip_dir, &shot_dir);
                            let Some(p) = features::gallery::resolve(&md, v["kind"].as_str().unwrap_or(""), v["name"].as_str().unwrap_or("")) else {
                                return;
                            };
                            let ffmpeg = recorder.capabilities().ffmpeg_exe;
                            match v["t"].as_str() {
                                Some("gallery_open") => {
                                    let _ = std::process::Command::new("explorer.exe").arg(&p).spawn();
                                }
                                Some("gallery_delete") => {
                                    let _ = std::fs::remove_file(&p);
                                    let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "gallery_list" }).to_string() });
                                }
                                Some(t) => {
                                    let Some(ff) = ffmpeg else {
                                        if let Some(_lwv) = launcher_wv.as_ref() {
                                            native_host::gallery_job("ffmpeg.exe が見つかりません（F9 → 🎬 録画 で場所を指定してください）");
                                        }
                                        return;
                                    };
                                    if t == "gallery_trim" {
                                        let start = v["start"].as_f64().unwrap_or(0.0).max(0.0);
                                        let end = v["end"].as_f64().unwrap_or(0.0);
                                        if end <= start + 0.2 {
                                            return;
                                        }
                                        features::gallery::spawn_trim(ff, p, start, end, proxy.clone());
                                    } else {
                                        let dur = v["duration"].as_f64().unwrap_or(30.0).max(1.0);
                                        features::gallery::spawn_compress(ff, p, dur, proxy.clone());
                                    }
                                    if let Some(_lwv) = launcher_wv.as_ref() {
                                        native_host::gallery_job("処理しています…（終わると一覧に出ます）");
                                    }
                                }
                                None => {}
                            }
                        }
                        Some("gallery_fav") => {
                            let name = v["name"].as_str().unwrap_or("");
                            if !name.is_empty() {
                                let _ = features::storage_rot::toggle_favorite(&dir, name);
                                let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "gallery_list" }).to_string() });
                            }
                        }
                        Some("gallery_folder") => {
                            let md = media_dirs_for(&settings, &dir, &clip_dir, &shot_dir);
                            if let Some(d) = md.iter().find(|d| d.kind == v["kind"].as_str().unwrap_or("")) {
                                winutil::open_folder(&d.dir);
                            }
                        }
                        Some("gallery_stitch") => {
                            let md = media_dirs_for(&settings, &dir, &clip_dir, &shot_dir);
                            let paths: Vec<std::path::PathBuf> = v["names"]
                                .as_array()
                                .map(|a| a.iter().filter_map(|n| features::gallery::resolve(&md, "shot", n.as_str().unwrap_or(""))).take(12).collect())
                                .unwrap_or_default();
                            features::gallery::spawn_stitch(paths, shot_dir.clone(), proxy.clone());
                        }
                        Some("freeze_set") | Some("runtime_set") => {
                            let is_freeze = v["t"].as_str() == Some("freeze_set");
                            let mut cur = if is_freeze { settings.freeze_guard.to_value() } else { settings.runtime_opt.to_value() };
                            if let (Some(obj), Some(src)) = (cur.as_object_mut(), v.as_object()) {
                                for (k, val) in src {
                                    if k != "t" && obj.contains_key(k) {
                                        obj.insert(k.clone(), val.clone());
                                    }
                                }
                            }
                            if is_freeze {
                                settings.freeze_guard = freeze_guard::FreezeGuardConfig::from_json(&cur);
                            } else {
                                settings.runtime_opt = runtime_opt::RuntimeOptConfig::from_json(&cur);
                                runtime_opt::set_cap_config(&settings.runtime_opt);
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                            }
                            settings.save(&dir);
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            // 押したらすぐ表示を変える
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                        }
                        Some("game_runtime") => {
                            // ゲーム別：極小リサイズ・GPU 隔離・ANGLE（隔離と ANGLE は次にそのゲームを起動したときから）
                            let key = v["key"].as_str().map(str::to_string).or_else(|| {
                                target_sid_for_focus(view_mode, focused_sid, &sessions)
                                    .and_then(|id| sessions.iter().find(|s| s.sid == id))
                                    .and_then(|s| s.entry.as_ref().map(|g| g.key()))
                            });
                            let Some(key) = key else { return };
                            let Some(g) = games.iter_mut().find(|g| g.key() == key) else { return };
                            let mut cur = g.runtime_opt.to_value();
                            if let (Some(obj), Some(src)) = (cur.as_object_mut(), v.as_object()) {
                                for (k, val) in src {
                                    if k != "t" && k != "key" && obj.contains_key(k) {
                                        obj.insert(k.clone(), val.clone());
                                    }
                                }
                            }
                            g.runtime_opt = runtime_opt::GameRuntimeOpt::from_json(&cur);
                            let newv = g.runtime_opt.clone();
                            config::save_games(&dir, &games);
                            for s in sessions.iter_mut() {
                                if let Some(e) = s.entry.as_mut().filter(|e| e.key() == key) {
                                    e.runtime_opt = newv.clone();
                                }
                            }
                            // 押したらすぐチェックの表示を変える（送り直していなかったので、閉じて開き直すまで変わらなかった）
                            native_host::game_modal_runtime(&key, newv.to_value());
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                        }
                        Some("diag_report") => {
                            // v1.1.1 診断レポート：logs\diag-日時.txt に書き、クリップボードにも写す
                            let (day, stamp) = watch::now_local();
                            let profile = std::env::var("USERPROFILE").unwrap_or_default();
                            let read = |p: &std::path::Path| std::fs::read_to_string(p).unwrap_or_default();
                            let mut set_v: Value = serde_json::from_str(&read(&dir.join("settings.json"))).unwrap_or(Value::Null);
                            features::diag::strip_secrets(&mut set_v);
                            let usage = last_usage
                                .as_ref()
                                .map(|u| format!("専用メモリ {} MB・プロセス {}・CPU {:.0}%・VRAM {}/{} MB", u.private_mb, u.processes, u.cpu_percent, u.vram_used_mb, u.vram_budget_mb))
                                .unwrap_or_else(|| "（まだ測っていません）".into());
                            let mut t = String::new();
                            t.push_str(&format!("ブラゲランチャー 診断レポート\n版: {} / 作成: {stamp}\n", env!("CARGO_PKG_VERSION")));
                            t.push_str(&format!("画面: {}\n", match view_mode { ViewMode::Launcher => "ランチャー", ViewMode::Single(_) => "単体表示", ViewMode::MultiView => "全体管理ビュー" }));
                            t.push_str(&format!("起動中のゲーム: {} 本（プライバシー保護のためタイトル名は非出力）\n登録ゲーム: {} 件\n分離ウィンドウ: {} 枚\n", sessions.len(), games.len(), window_detach::count()));
                            t.push_str(&format!("{}\n", upscale::status_text()));
                            let ext = shader_chain::state_text();
                            if !ext.is_empty() {
                                t.push_str(&format!("{ext}\n"));
                            }
                            t.push_str(&format!("使用量: {usage}\n描画プロセスの自動復旧: {} 回 {}\n", crash_count, last_crash_summary));
                            t.push_str("\n--- settings.json（ログイン・合言葉・Webhook などの項目は除いています）---\n");
                            t.push_str(&serde_json::to_string_pretty(&set_v).unwrap_or_default());
                            t.push_str("\n\n--- crash.log（末尾 20 行）---\n");
                            t.push_str(&features::diag::tail_lines(&read(&log_dir.join("crash.log")), 20));
                            t.push_str(&format!("\n\n--- 今日のログ {day}（末尾 80 行・Cookie などを含む行は除いています）---\n"));
                            t.push_str(&features::diag::tail_lines(&watch::todays_logs(&log_dir), 80));
                            let t = features::diag::mask_webhooks(&features::diag::mask_profile(&t, &profile));
                            let path = log_dir.join(format!("diag-{}.txt", stamp.replace([' ', ':', '.'], "-")));
                            let _ = std::fs::create_dir_all(&log_dir);
                            if std::fs::write(&path, t.as_bytes()).is_ok() {
                                let copied = features::ocr::copy_text_to_clipboard(&t);
                                native_host::toast(
                                    &format!("診断レポートを作りました：logs\\{}{}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), if copied { "（クリップボードにもコピー）" } else { "" }),
                                    None,
                                    6000,
                                    false,
                                );
                                winutil::open_folder(&log_dir);
                            } else {
                                native_host::toast("診断レポートを保存できませんでした", None, 5000, true);
                            }
                        }
                        Some("qpreset_save") | Some("qpreset_del") | Some("qpreset_export") | Some("qpreset_import") => {
                            // v1.4.0（B-02）画質プリセット
                            let t = v["t"].as_str().unwrap_or("");
                            let entry = target_sid_for_focus(view_mode, focused_sid, &sessions)
                                .and_then(|id| sessions.iter().find(|s| s.sid == id))
                                .and_then(|s| s.entry.as_ref());
                            let msg: Option<(String, bool)> = match t {
                                "qpreset_save" => {
                                    let cur = json!({
                                        "gpu_upscale": settings.effective_gpu_upscale(entry),
                                        "gpu_sharpness": settings.effective_gpu_sharpness(entry),
                                        "css_filter": settings.effective_css_filter(entry),
                                        "bar_color": settings.bar_color,
                                        "integer_scale": settings.effective_integer_scale(entry),
                                        "stretch_fill": settings.stretch_fill,
                                        "color_brightness": settings.color_brightness,
                                        "color_contrast": settings.color_contrast,
                                        "color_saturation": settings.color_saturation,
                                        "color_warmth": settings.color_warmth,
                                        "deband": settings.deband,
                                        "external_shader_pre": settings.external_shader_pre,
                                        "external_shader": settings.external_shader,
            "adaptive_fp16": settings.adaptive_fp16,
            "snap_detached": settings.snap_detached,
            "loupe": settings.loupe,
            "fast_cors": settings.fast_cors,
            "adaptive_on": features::adaptive::active(),
            "night_on": settings.night_on,
            "night_start": settings.night_start,
            "night_end": settings.night_end,
            "night_active": settings.night_saved.is_some(),
                                        "external_shader_down": settings.external_shader_down,
                                    });
                                    let name = v["name"].as_str().unwrap_or("");
                                    if features::qpreset::upsert(&mut settings.quality_presets, name, &cur) {
                                        Some((format!("画質プリセット「{}」を保存しました", name.trim()), false))
                                    } else {
                                        Some(("名前を入れてください".into(), true))
                                    }
                                }
                                "qpreset_del" => {
                                    let name = v["name"].as_str().unwrap_or("");
                                    settings.quality_presets.retain(|(n, _)| n != name);
                                    None
                                }
                                "qpreset_export" => {
                                    if settings.quality_presets.is_empty() {
                                        Some(("書き出す画質プリセットがありません".into(), true))
                                    } else if let Some(p) = winutil::save_file_dialog("dfp_quality_presets.json", "画質プリセット (JSON)", "*.json") {
                                        match std::fs::write(&p, features::qpreset::export_text(&settings.quality_presets)) {
                                            Ok(_) => Some((format!("画質プリセットを書き出しました：{}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()), false)),
                                            Err(e) => Some((format!("書き出せませんでした：{e}"), true)),
                                        }
                                    } else {
                                        None
                                    }
                                }
                                _ => match winutil::pick_file_dialog("画質プリセット (JSON)", "*.json").map(std::fs::read_to_string) {
                                    Some(Ok(text)) if text.len() <= 256 * 1024 => match features::qpreset::import_text(&mut settings.quality_presets, &text) {
                                        Ok(n) => Some((format!("画質プリセットを {n} 件読み込みました"), false)),
                                        Err(e) => Some((e, true)),
                                    },
                                    Some(Ok(_)) => Some(("ファイルが大きすぎます".into(), true)),
                                    Some(Err(e)) => Some((format!("読めませんでした：{e}"), true)),
                                    None => None,
                                },
                            };
                            settings.save(&dir);
                            if let Some((m, warn)) = msg {
                                native_host::toast(&m, None, 5000, warn);
                            }
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        Some("shader_dl") => {
                            // v1.4.0（B-01）ライセンスを見せてから取ってくる
                            if let Some(e) = features::shader_dl::find(v["file"].as_str().unwrap_or("")) {
                                let body = format!(
                                    "「{}」を Magpie の GitHub から取ってきて、シェーダーフォルダに置きます。\n\n{}\n\nライセンス：{}\n\n取得元：{}\n\nライセンスに同意して取得しますか？",
                                    e.file, e.desc, e.license, features::shader_dl::url_of(e)
                                );
                                if native_host::confirm("外部シェーダーの取得", &body) {
                                    let d = dir.join("shaders");
                                    let p = proxy.clone();
                                    native_host::toast(&format!("「{}」を取得しています…", e.file), None, 4000, false);
                                    std::thread::spawn(move || {
                                        let m = match features::shader_dl::download(e, &d) {
                                            Ok(()) => format!("「{}」を取得しました。F9 の外部シェーダーの「{}」で選べます", e.file, features::shader_dl::SLOT_NAMES[e.slot as usize]),
                                            Err(err) => format!("⚠ 「{}」を取得できませんでした：{err}", e.file),
                                        };
                                        let _ = p.send_event(UserEvent::Notice(m));
                                        let _ = p.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: json!({ "t": "menu_refresh" }).to_string() });
                                    });
                                }
                            }
                        }
                        Some("menu_refresh") => {
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                        }
                        Some("shader_cache_clear") => {
                            let n = features::shader_dl::clear_cache(&dir.join("shaders"));
                            native_host::toast(&format!("シェーダーのキャッシュを {n} 件消しました（次に使うときコンパイルし直します）"), None, 5000, false);
                        }
                        Some("open_net_settings") => winutil::open_network_settings(),
                        Some("catalog_import") | Some("catalog_reset") => {
                            // v1.5.0（F-10）カタログの外部 JSON
                            let msg = if v["t"] == "catalog_reset" {
                                let _ = std::fs::remove_file(dir.join("catalog.json"));
                                Some(("カタログを内蔵のものに戻しました".to_string(), false))
                            } else {
                                match winutil::pick_file_dialog("カタログ (JSON)", "*.json").map(std::fs::read_to_string) {
                                    Some(Ok(t)) if t.len() <= 1024 * 1024 => match config::import_catalog(&dir, &t) {
                                        Ok(n) => Some((format!("カタログに {n} 件を読み込みました"), false)),
                                        Err(e) => Some((e, true)),
                                    },
                                    Some(Ok(_)) => Some(("ファイルが大きすぎます".to_string(), true)),
                                    Some(Err(e)) => Some((format!("読めませんでした：{e}"), true)),
                                    None => None,
                                }
                            };
                            if let Some((m, w)) = msg {
                                native_host::toast(&m, None, 5000, w);
                            }
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                        }
                        Some("game_pack_export") | Some("game_pack_import") => {
                            // v1.5.0（D-04）ゲーム別の推奨設定パック
                            let msg: Option<(String, bool)> = if v["t"] == "game_pack_export" {
                                let key = v["key"].as_str().unwrap_or("");
                                match games.iter().find(|g| g.key() == key) {
                                    Some(g) => {
                                        let daily: Vec<(String, u8, u8, String)> = timers
                                            .items
                                            .iter()
                                            .filter(|t| t.kind == "daily" && t.game_key == key)
                                            .map(|t| (t.label.clone(), t.hour, t.minute, t.action.clone()))
                                            .collect();
                                        let text = serde_json::to_string_pretty(&features::game_pack::export(g, &daily)).unwrap_or_default();
                                        match winutil::save_file_dialog(&format!("{}_pack.json", g.id), "推奨設定パック (JSON)", "*.json") {
                                            Some(p) => match std::fs::write(&p, text) {
                                                Ok(_) => Some((format!("「{}」の推奨設定パックを書き出しました（メモ・プレイ時間などは入れていません）", g.name), false)),
                                                Err(e) => Some((format!("書き出せませんでした：{e}"), true)),
                                            },
                                            None => None,
                                        }
                                    }
                                    None => None,
                                }
                            } else {
                                match winutil::pick_file_dialog("推奨設定パック (JSON)", "*.json").map(std::fs::read_to_string) {
                                    Some(Ok(t)) if t.len() <= 256 * 1024 => match features::game_pack::parse(&t) {
                                        Ok(p) => {
                                            let key = format!("{}:{}", p.host, p.id);
                                            if !games.iter().any(|g| g.key() == key) {
                                                games.push(config::GameEntry::new_basic(p.id.clone(), p.name.clone(), p.host.clone(), 0, 0, 0));
                                            }
                                            if let Some(g) = games.iter_mut().find(|g| g.key() == key) {
                                                features::game_pack::apply(&p, g);
                                            }
                                            config::save_games(&dir, &games);
                                            let mut added = 0;
                                            for (label, h, m, action) in &p.timers {
                                                if !timers.items.iter().any(|t| t.kind == "daily" && t.game_key == key && t.label == *label && t.hour == *h && t.minute == *m) {
                                                    timers.add_daily_ext(label, *h, *m, &key, false, action);
                                                    added += 1;
                                                }
                                            }
                                            timers.save(&dir);
                                            Some((format!("「{}」に推奨設定パックを当てました（毎日のタイマー {added} 件を追加）", p.name), false))
                                        }
                                        Err(e) => Some((e, true)),
                                    },
                                    Some(Ok(_)) => Some(("ファイルが大きすぎます".into(), true)),
                                    Some(Err(e)) => Some((format!("読めませんでした：{e}"), true)),
                                    None => None,
                                }
                            };
                            if let Some((m, w)) = msg {
                                native_host::toast(&m, None, 6000, w);
                            }
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                        }
                        Some("input_lock") => {
                            // v1.5.0（A-05）誤爆防止ロック（マウスだけ止める）
                            let sid = v["sid"].as_u64().map(|n| n as usize).or(target_sid_for_focus(view_mode, focused_sid, &sessions));
                            if let Some(s) = sid.and_then(|id| sessions.iter().find(|s| s.sid == id)) {
                                let on = winutil::toggle_input_lock(s.host.0);
                                native_host::toast(
                                    &if on { format!("🔒「{}」のマウス操作をロックしました（Ctrl+Shift+X か 🔒 で解除）", s.label()) } else { format!("🔓「{}」のロックを解除しました", s.label()) },
                                    None,
                                    4000,
                                    false,
                                );
                                if view_mode == ViewMode::MultiView {
                                    push_launcher(
                                        &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                        focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                    );
                                }
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                            }
                        }
                        Some("result_card") => {
                            // v1.5.0（C-05）戦果まとめカード
                            let key = v["game"].as_str().unwrap_or("").to_string();
                            if let Some(g) = games.iter().find(|g| g.key() == key).cloned() {
                                let text = std::fs::read_to_string(sidekit::KitData::lap_csv(&dir, &key)).unwrap_or_default();
                                let (today, _) = watch::now_local();
                                let st = sidekit::lap_stats(&text, &today);
                                let lines = sidekit::card_lines(&st, if g.play_today_date == today { g.play_secs_today } else { 0 });
                                let shot = shots::latest_shot(&shot_dir, &g.id).and_then(|p| std::fs::read(p).ok()).and_then(|b| codec::decode_png_rgb(&b));
                                match native_ui::card::render(&format!("🏆 {}", g.name), &format!("{today} の戦果"), &lines, shot) {
                                    Some((w, h, rgb)) => {
                                        shots::save_png_async(shot_dir.clone(), g.id.clone(), format!("{}-card", g.id), true, proxy.clone(), move || {
                                            let png = codec::encode_png_rgb(w, h, &rgb)?;
                                            Some((w, h, rgb, png))
                                        });
                                    }
                                    None => native_host::toast("戦果カードを作れませんでした", None, 5000, true),
                                }
                            }
                        }
                        Some("stats_open") => {
                            let now_names: std::collections::BTreeMap<String, String> = games
                                .iter()
                                .map(|g| (g.key(), g.name.clone()))
                                .chain(pc_store.games.iter().map(|g| (format!("pc:{}", g.id), format!("{}（PC版）", g.name))))
                                .collect();
                            play_stats.refresh(&dir);
                            native_host::launcher_stats(play_stats.view(&watch::now_local().0, &now_names));
                        }
                        Some("open_url") => {
                            winutil::open_https(v["url"].as_str().unwrap_or(""));
                        }
                        Some("compare_shot") => {
                            if !upscale::request_compare() {
                                native_host::toast("比較画像は超解像が動いているときに作れます（キーバーの札が緑のとき）", None, 5000, true);
                            }
                        }
                        Some("detach_arrange") => {
                            let n = window_detach::snap::arrange(v["layout"].as_str().unwrap_or("h"));
                            native_host::toast(
                                &if n == 0 { "並べる分離ウィンドウがありません（PiP・全画面・最小化中の窓は動かしません）".to_string() } else { format!("分離ウィンドウ {n} 枚を並べました") },
                                None,
                                3000,
                                true,
                            );
                        }
                        Some("mark") => {
                            let _ = proxy.send_event(UserEvent::Hotkey(HotkeyAction::Mark));
                        }
                        Some("redock_all") => {
                            let _ = proxy.send_event(UserEvent::Hotkey(HotkeyAction::RedockAll));
                        }
                        Some("drag_start") => {
                            if let Some(sid) = v["sid"].as_u64().map(|n| n as usize) {
                                last_drag_hint = "";
                                window_detach::drag_tracker::start(sid, proxy.clone());
                            }
                        }
                        Some("drag_end") => {
                            let sid = v["sid"].as_u64().map(|n| n as usize).or(window_detach::drag_tracker::dragging_sid());
                            let _ = window_detach::drag_tracker::stop();
                            native_host::drag_hint("");
                            last_drag_hint = "";
                            let Some(sid) = sid else { return };
                            if is_child_window {
                                return;
                            }
                            let (Some(cur), Some((main_rect, thr))) = (
                                window_detach::drag_tracker::cursor_pos(),
                                window_detach::drop_main_rect(main_hwnd, settings.window_detach.drag_out_threshold_px),
                            ) else {
                                return;
                            };
                            let from_win = sessions.iter().find(|s| s.sid == sid).and_then(|s| s.detached_win);
                            let target = window_detach::drag_tracker::classify(cur, main_rect, &window_detach::window_rects(), thr);
                            // v1.1.1 分離できなかったときの調べ用（座標はすべて画面の物理 px）
                            let _ = watch_tx.send(WatchCmd::Write(
                                "drag_end",
                                json!({
                                    "sid": sid,
                                    "cursor": [cur.0, cur.1],
                                    "main": [main_rect.left, main_rect.top, main_rect.right, main_rect.bottom],
                                    "target": match target {
                                        window_detach::DropTarget::MainWindow => "main".to_string(),
                                        window_detach::DropTarget::Detached(id) => format!("win{id}"),
                                        window_detach::DropTarget::NewWindow => "new".to_string(),
                                    },
                                    "from_win": from_win,
                                    "enabled": settings.window_detach.enabled,
                                    "busy": recorder.is_busy_for_sid(sid),
                                }),
                            ));
                            let msg = match target {
                                window_detach::DropTarget::MainWindow => {
                                    from_win.map(|_| json!({ "t": "detach_move", "sid": sid, "target": "main" }))
                                }
                                window_detach::DropTarget::Detached(id) => {
                                    (from_win != Some(id)).then(|| json!({ "t": "detach_move", "sid": sid, "target": "win", "win": id }))
                                }
                                window_detach::DropTarget::NewWindow => settings.window_detach.enabled.then(|| {
                                    json!({ "t": "detach_move", "sid": sid, "target": "new", "x": cur.0, "y": cur.1 })
                                }),
                            };
                            if let Some(m) = msg {
                                let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: m.to_string() });
                            }
                        }
                        Some("mv_detach") => {
                            if let Some(sid) = v["sid"].as_u64().map(|n| n as usize) {
                                let _ = proxy.send_event(UserEvent::Ipc {
                                    from: WebViewId::Launcher,
                                    body: json!({ "t": "detach_move", "sid": sid, "target": "new" }).to_string(),
                                });
                            }
                        }
                        Some("detach_pip") => {
                            // v1.4.0（A-03）ミニ PiP の入り・切り（押した分離ウィンドウ）
                            let sid = v["sid"].as_u64().map(|n| n as usize).or(window_detach::foreground_active_sid());
                            if let Some(wid) = sid.and_then(|id| sessions.iter().find(|s| s.sid == id)).and_then(|s| s.detached_win) {
                                let dpi = window_detach::info(wid).map(|w| w.dpi).unwrap_or(1.0);
                                let bar = native_host::bar_px(bar_height(settings.show_keybar), dpi).max(0) as u32;
                                let on = window_detach::toggle_pip(wid, bar, settings.always_on_top);
                                if on {
                                    native_host::toast("ミニ PiP：下のバーをドラッグで移動・Ctrl+Shift+T でクリック透過", None, 5000, false);
                                }
                                layout_detached_windows(&sessions, &settings);
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                            }
                        }
                        Some("pip_opacity") => {
                            let sid = v["sid"].as_u64().map(|n| n as usize);
                            if let Some(wid) = sid.and_then(|id| sessions.iter().find(|s| s.sid == id)).and_then(|s| s.detached_win) {
                                window_detach::pip_set_opacity(wid, v["pct"].as_u64().unwrap_or(100) as u8);
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                            }
                        }
                        Some("detach_redock") => {
                            let sid = v["sid"].as_u64().map(|n| n as usize).or(window_detach::foreground_active_sid());
                            if let Some(sid) = sid {
                                let _ = proxy.send_event(UserEvent::Ipc {
                                    from: WebViewId::Launcher,
                                    body: json!({ "t": "detach_move", "sid": sid, "target": "main" }).to_string(),
                                });
                            }
                        }
                        Some("detach_settings") => {
                            let mut cur = settings.window_detach.to_value();
                            if let (Some(obj), Some(src)) = (cur.as_object_mut(), v.as_object()) {
                                for (k, val) in src {
                                    if k != "t" && k != "last_bounds" && obj.contains_key(k) {
                                        obj.insert(k.clone(), val.clone());
                                    }
                                }
                            }
                            settings.window_detach = window_detach::DetachConfig::from_json(&cur);
                            settings.save(&dir);
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        Some("detach_move") => {
                            // すべての分離・合体・再合体はここを通す（リロードなしの付け替え）
                            let Some(sid) = v["sid"].as_u64().map(|n| n as usize) else { return };
                            let target = v["target"].as_str().unwrap_or("new").to_string();
                            let Some(idx) = sessions.iter().position(|s| s.sid == sid) else { return };
                            if is_child_window || (target != "main" && !settings.window_detach.enabled) {
                                return;
                            }
                            if recorder.is_busy_for_sid(sid) {
                                let msg = "録画中・リプレイ待機中のゲームは移せません（録画を止めると移せます）";
                                notice = Some((msg.into(), Instant::now() + Duration::from_secs(5)));
                                if let Some(_lwv) = launcher_wv.as_ref() {
                                    native_host::notice(msg);
                                }
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                return;
                            }
                            let from_win = sessions[idx].detached_win;
                            // 分離したゲームを音量ミキサーで別の行に出す：まだ共有の環境なら、同じ番号のまま専用の環境で読み直してから移す
                            //（WebView2 は動いたまま環境を移せないので読み直しが要る。games.json は変えず、このときだけ）
                            if target != "main"
                                && from_win.is_none()
                                && settings.window_detach.separate_audio
                                && sessions[idx].entry.as_ref().map(|e| !e.runtime_opt.needs_isolated_env()).unwrap_or(false)
                            {
                                let mut e = sessions[idx].entry.clone().unwrap();
                                e.runtime_opt.separate_audio = true;
                                let url = sessions[idx].webview.url().ok().filter(|u| u.starts_with("http")).unwrap_or_else(|| e.url());
                                let _ = watch_tx.send(WatchCmd::RemoveSession(sid));
                                session_stalls.remove(&sid);
                                let eff_muted = user_muted(&settings, boss_hidden) || (settings.auto_mute_bg && !is_focused);
                                match spawn_session_webview(
                                    &window, &mut web_context, &mut shared_env, &args, &settings, &auth_path, sid, &url,
                                    Some(e), &proxy, &watch_tx, disabled_fkeys.clone(),
                                    fkey_edge, bar_height(settings.show_keybar), game_only_js(),
                                    effective_cdp, effective_runtime, eff_muted, &mut isolated_envs, &dir,
                                ) {
                                    Ok(mut sess) => {
                                        sess.muted = sessions[idx].muted;
                                        sess.volume = sessions[idx].volume;
                                        let old = std::mem::replace(&mut sessions[idx], sess);
                                        drop(old);
                                        // 古いプロセスに付けた CPU 上限・極小リサイズの覚えを捨てる
                                        runtime_opt::forget(sid);
                                        notice = Some((
                                            "音量ミキサーで別の行に出すため、専用の環境で読み直しました".into(),
                                            Instant::now() + Duration::from_secs(5),
                                        ));
                                    }
                                    Err(_) => {
                                        notice = Some((
                                            "専用の環境で起動できなかったので、そのまま分離しました".into(),
                                            Instant::now() + Duration::from_secs(5),
                                        ));
                                    }
                                }
                            }
                            let mut moved = false;
                            match target.as_str() {
                                "main" => {
                                    if from_win.is_some() {
                                        let phys = window.inner_size();
                                        if window_detach::reparent::move_session(&sessions[idx], main_hwnd, phys.width, phys.height) {
                                            window_detach::remove_tab(sid);
                                            sessions[idx].detached_win = None;
                                            moved = true;
                                        }
                                    }
                                }
                                "win" | "with" => {
                                    let wid = if target == "with" {
                                        v["with_sid"]
                                            .as_u64()
                                            .and_then(|w| sessions.iter().find(|s| s.sid == w as usize))
                                            .and_then(|s| s.detached_win)
                                    } else {
                                        v["win"].as_u64().map(|n| n as usize)
                                    };
                                    let Some(wid) = wid else { return };
                                    if from_win == Some(wid) {
                                        moved = window_detach::set_active(wid, sid);
                                    } else if let Some(info) = window_detach::info(wid) {
                                        if window_detach::reparent::move_session(&sessions[idx], info.hwnd, info.inner.width, info.inner.height) {
                                            window_detach::add_tab(wid, sid, true);
                                            sessions[idx].detached_win = Some(wid);
                                            moved = true;
                                            window_detach::focus(wid);
                                        }
                                    }
                                }
                                _ => {
                                    let spec = {
                                        let s = &sessions[idx];
                                        let key = s.key();
                                        let (mut pos, size) = window_detach::initial_size(
                                            &settings.window_detach,
                                            &key,
                                            s.cur_w,
                                            s.cur_h,
                                            bar_height(settings.show_keybar),
                                            window.scale_factor(),
                                        );
                                        if let (Some(x), Some(y)) = (v["x"].as_i64(), v["y"].as_i64()) {
                                            pos = Some((x as i32 - 60, y as i32 - 16));
                                        }
                                        if let Some(b) = v["bounds"].as_array().filter(|a| a.len() == 4) {
                                            let n: Vec<i32> = b.iter().filter_map(|x| x.as_i64().map(|n| n as i32)).collect();
                                            if n.len() == 4 {
                                                pos = Some((n[0], n[1]));
                                            }
                                        }
                                        if pos.is_none() {
                                            if let Ok(p) = window.outer_position() {
                                                pos = Some((p.x + 48, p.y + 48));
                                            }
                                        }
                                        // v1.1.1 画面の端で離しても窓が外へはみ出さないように（枠・題名の分も見込む）
                                        if let Some(p) = pos {
                                            let anchor = match (v["x"].as_i64(), v["y"].as_i64()) {
                                                (Some(x), Some(y)) => (x as i32, y as i32),
                                                _ => p,
                                            };
                                            if let Some(work) = window_detach::work_area_at(anchor) {
                                                let sc = window.scale_factor().max(0.5);
                                                let px = ((size.0 as f64 * sc) as i32 + 16, (size.1 as f64 * sc) as i32 + 40);
                                                pos = Some(window_detach::fit_in(p, px, work));
                                            }
                                        }
                                        window_detach::host_window::NewWindowSpec {
                                            title: format!("{} - ブラゲランチャー 分離ウィンドウ", s.label()),
                                            pos,
                                            size,
                                            always_on_top: settings.always_on_top,
                                        }
                                    };
                                    if let Some((w, hwnd)) = window_detach::host_window::create(elwt, &spec) {
                                        if let Some(b) = v["bounds"].as_array().filter(|a| a.len() == 4) {
                                            let n: Vec<u32> = b.iter().filter_map(|x| x.as_i64().map(|n| n.max(1) as u32)).collect();
                                            if n.len() == 4 {
                                                w.set_inner_size(PhysicalSize::new(n[2], n[3]));
                                            }
                                        }
                                        let inner = w.inner_size();
                                        let wid = window_detach::register(w, hwnd);
                                        if window_detach::reparent::move_session(&sessions[idx], hwnd, inner.width, inner.height) {
                                            window_detach::add_tab(wid, sid, true);
                                            sessions[idx].detached_win = Some(wid);
                                            moved = true;
                                            if v["no_focus"].as_bool() != Some(true) {
                                                window_detach::focus(wid);
                                                window_detach::mark_foreground(wid);
                                            }
                                        }
                                    }
                                }
                            }
                            window_detach::prune_empty();
                            if moved {
                                let first_main = sessions.iter().find(|s| s.detached_win.is_none()).map(|s| s.sid);
                                if target != "main" {
                                    if view_mode == ViewMode::Single(sid) {
                                        let next = if first_main.is_some() { ViewMode::MultiView } else { ViewMode::Launcher };
                                        switch_view(
                                            &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                            &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                            &mut menu_open, &mut help_open, is_fullscreen, next,
                                        );
                                    }
                                    if focused_sid == Some(sid) {
                                        focused_sid = first_main;
                                    }
                                    if spotlight_sid == Some(sid) {
                                        spotlight_sid = first_main;
                                    }
                                    if last_single_sid == Some(sid) {
                                        last_single_sid = first_main;
                                    }
                                } else if view_mode != ViewMode::MultiView && v["no_switch"].as_bool() != Some(true) {
                                    switch_view(
                                        &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                        &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                        &mut menu_open, &mut help_open, is_fullscreen, ViewMode::MultiView,
                                    );
                                    focused_sid = Some(sid);
                                }
                                layout_views(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                                );
                                layout_detached_windows(&sessions, &settings);
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                let _ = watch_tx.send(WatchCmd::Write(
                                    "detach",
                                    json!({ "sid": sid, "target": target, "windows": window_detach::count() }),
                                ));
                            }
                        }
                        Some("launcher_switch_session") => {
                            if let Some(sid) = v["sid"].as_u64().map(|n| n as usize) {
                                // 分離ウィンドウにあるゲームは、その窓を前に出してタブを切り替える
                                if app_layout::show_detached(&sessions, &settings, sid) {
                                    apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                    sync_display(
                                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                    );
                                    return;
                                }
                                if let Some((cw, ch, on_game)) = sessions.iter().find(|s| s.sid == sid).map(|s| (s.cur_w, s.cur_h, s.on_game_host)) {
                                    gpu_runtime_paused = false;
                                    if settings.auto_optimal_res && on_game {
                                        let _ = apply_optimal_window_size(&window, cw, ch, &settings, is_fullscreen);
                                    }
                                    switch_view(
                                        &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                        &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                        &mut menu_open, &mut help_open, is_fullscreen, ViewMode::Single(sid),
                                    );
                                    apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                    sync_display(
                                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                    );
                                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                }
                            }
                        }
                        Some("launcher_close_session") => {
                            if let Some(sid) = v["sid"].as_u64().map(|n| n as usize) {
                                app_layout::stop_recorders_of(&recorder, &solo_recs, sid, sessions.iter().any(|s| s.sid != sid), true);
                                let closed_name = sessions.iter().find(|s| s.sid == sid).map(|s| s.label());
                                let _ = watch_tx.send(WatchCmd::RemoveSession(sid));
                                session_stalls.remove(&sid);
                                if active_sid_of(view_mode) == Some(sid) {
                                    switch_view(
                                        &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                        &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                        &mut menu_open, &mut help_open, is_fullscreen, ViewMode::Launcher,
                                    );
                                }
                                sessions.retain(|s| s.sid != sid);
                                window_detach::remove_tab(sid);
                                window_detach::prune_empty();
                                if last_single_sid == Some(sid) {
                                    last_single_sid = sessions.last().map(|s| s.sid);
                                }
                                if focused_sid == Some(sid) {
                                    focused_sid = sessions.first().map(|s| s.sid);
                                }
                                if spotlight_sid == Some(sid) {
                                    spotlight_sid = sessions.first().map(|s| s.sid);
                                }
                                if view_mode == ViewMode::MultiView {
                                    layout_views(
                                        &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                        view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                                    );
                                }
                                // 残っているゲームがあるときは返さない（遊んでいるゲームのメモリまで追い出され、直後の操作が重くなる）。
                                // 閉じたゲームの分は、そのプロセスが終わった時点で戻っている
                                if sessions.is_empty() {
                                    std::thread::spawn(|| {
                                        std::thread::sleep(Duration::from_millis(500));
                                        let _ = mem::trim_process_tree_memory();
                                    });
                                }
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                                if let Some(nm) = closed_name {
                                    if let Some(_lwv) = launcher_wv.as_ref() {
                                        native_host::notice(&(format!("「{nm}」を停止しました。")));
                                    }
                                }
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            }
                        }
                        Some("launcher_restart_session") => {
                            if let Some(sid) = v["sid"].as_u64().map(|n| n as usize) {
                                let old_info = sessions.iter().find(|s| s.sid == sid).map(|s| {
                                    let entry = s.entry.clone();
                                    let url = entry
                                        .as_ref()
                                        .map(|g| g.url())
                                        .unwrap_or_else(|| "https://games.dmm.co.jp/list/pc/".to_string());
                                    let nm = s.label();
                                    (entry, url, nm)
                                });
                                if let Some((entry, url, nm)) = old_info {
                                    app_layout::stop_recorders_of(&recorder, &solo_recs, sid, sessions.iter().any(|s| s.sid != sid), true);
                                    let was_mv = view_mode == ViewMode::MultiView;
                                    // タイルの並びとタイルの消音は、開き直しても変えない
                                    let old_idx = sessions.iter().position(|s| s.sid == sid).unwrap_or(sessions.len());
                                    let old_muted = sessions.get(old_idx).map(|s| s.muted);
                                    let old_win = sessions.get(old_idx).and_then(|s| s.detached_win);
                                    let old_bounds = old_win.and_then(window_detach::outer_bounds);
                                    if !was_mv && old_win.is_none() {
                                        switch_view(
                                            &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                            &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                            &mut menu_open, &mut help_open, is_fullscreen, ViewMode::Launcher,
                                        );
                                    }
                                    let _ = watch_tx.send(WatchCmd::RemoveSession(sid));
                                    session_stalls.remove(&sid);
                                    sessions.retain(|s| s.sid != sid);
                                    window_detach::remove_tab(sid);
                                    window_detach::prune_empty();
                                    let new_sid = next_sid;
                                    next_sid += 1;
                                    let fresh_entry = entry.map(|e| {
                                        games.iter().find(|g| g.id == e.id && g.host == e.host).cloned().unwrap_or(e)
                                    });
                                    let eff_muted = user_muted(&settings, boss_hidden) || (settings.auto_mute_bg && !is_focused);
                                    match spawn_session_webview(
                                        &window, &mut web_context, &mut shared_env, &args, &settings, &auth_path, new_sid, &url,
                                        fresh_entry, &proxy, &watch_tx, disabled_fkeys.clone(),
                                        fkey_edge, bar_height(settings.show_keybar), game_only_js(),
                                        effective_cdp, effective_runtime, eff_muted, &mut isolated_envs, &dir,
                                    ) {
                                        Ok(mut sess) => {
                                            if let Some(m) = old_muted {
                                                sess.muted = m;
                                            }
                                            sessions.insert(old_idx.min(sessions.len()), sess);
                                            spawn_volume_apply(settings.volume, 700, settings.master_volume_internal);
                                            if spotlight_sid == Some(sid) { spotlight_sid = Some(new_sid); }
                                            if focused_sid == Some(sid) { focused_sid = Some(new_sid); }
                                            // 分離ウィンドウのゲームのときは、本体の表示は変えない
                                            let next_vm = if was_mv || old_win.is_some() { view_mode } else { ViewMode::Single(new_sid) };
                                            switch_view(
                                                &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                                &mut view_mode, &mut focused_sid, &mut last_single_sid, spotlight_sid,
                                                &mut menu_open, &mut help_open, is_fullscreen, next_vm,
                                            );
                                            // 分離ウィンドウにあったゲームは、元の窓（閉じていれば同じ場所の新しい窓）へ戻す
                                            if let Some(wid) = old_win {
                                                let body = if window_detach::info(wid).is_some() {
                                                    json!({ "t": "detach_move", "sid": new_sid, "target": "win", "win": wid })
                                                } else {
                                                    json!({ "t": "detach_move", "sid": new_sid, "target": "new", "bounds": old_bounds })
                                                };
                                                let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: body.to_string() });
                                            }
                                            notice = Some((
                                                format!("「{nm}」を再起動しました"),
                                                Instant::now() + Duration::from_secs(4),
                                            ));
                                        }
                                        Err(_) => {
                                            notice = Some((
                                                "再起動に失敗しました".into(),
                                                Instant::now() + Duration::from_secs(4),
                                            ));
                                        }
                                    }
                                    // ここで全プロセスのメモリを Windows へ返すと、開いたばかりのゲームまで読み戻しで重くなるので、何もしない
                                    apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                    push_launcher(
                                        &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                        focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                    );
                                    sync_display(
                                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                    );
                                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                }
                            }
                        }
                        Some("launcher_add") => {
                            let raw_input = v["input"].as_str().unwrap_or("");
                            let default_host = v["host"].as_str().unwrap_or(config::HOST_DMM);
                            let raw_name = v["name"].as_str().unwrap_or("").trim().to_string();
                            let Some(parsed) = config::parse_any_game_input(raw_input, default_host) else {
                                if let Some(_lwv) = launcher_wv.as_ref() {
                                    native_host::notice("DMM / FANZA のURL・ID、または非 DMM の URL（https://...）を入力してください。");
                                }
                                return;
                            };
                            let (host, id, custom_url) = (parsed.host, parsed.id, parsed.custom_url);
                            if games.iter().any(|g| g.id == id && g.host == host) {
                                if let Some(_lwv) = launcher_wv.as_ref() {
                                    native_host::notice("そのゲームはすでに一覧に登録されています。");
                                }
                                return;
                            }
                            let is_dmm = custom_url.is_empty() && config::is_supported_game_host(&host);
                            let name = if !config::is_placeholder_title(&raw_name) {
                                raw_name
                            } else if is_dmm {
                                config::lookup_catalog_name(&dir, &id, &host).unwrap_or_else(|| id.clone())
                            } else {
                                host.clone()
                            };
                            let (kw, kh, kox) = if is_dmm { config::known_game_metrics(&id) } else { (0, 0, 0) };
                            let req_w = v["width"].as_u64().unwrap_or(0) as u32;
                            let req_h = v["height"].as_u64().unwrap_or(0) as u32;
                            let req_ox = v["offset_x"].as_i64().map(|n| n as i32).unwrap_or(kox);
                            let req_icon_url = v["icon_url"].as_str().unwrap_or("").trim().to_string();
                            let mut new_entry = config::GameEntry::new_basic(
                                id,
                                name.clone(),
                                host,
                                if req_w >= 320 { req_w } else { kw },
                                if req_h >= 240 { req_h } else { kh },
                                if req_ox != 0 { req_ox } else { kox },
                            );
                            new_entry.custom_url = custom_url;
                            new_entry.icon_url = req_icon_url;
                            games.push(new_entry.clone());
                            config::save_games(&dir, &games);
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                            spawn_icon_fetch_batch(dir.clone(), vec![new_entry], proxy.clone());
                            if let Some(_lwv) = launcher_wv.as_ref() {
                                native_host::notice(&(format!("「{name}」をマイゲームに追加しました（タイトル・アイコンを自動取得中…）")));
                            }
                        }
                        Some("launcher_fetch_icon") => {
                            let id = v["id"].as_str().unwrap_or("");
                            let host = config::normalize_game_host(v["host"].as_str().unwrap_or(config::HOST_FANZA));
                            if let Some(g) = games.iter_mut().find(|g| g.id == id && g.host == host) {
                                config::remove_game_icon(&dir, g);
                                g.icon_url.clear();
                                let target = g.clone();
                                config::save_games(&dir, &games);
                                spawn_icon_fetch_batch(dir.clone(), vec![target], proxy.clone());
                                if let Some(_lwv) = launcher_wv.as_ref() {
                                    native_host::notice("タイトル・高画質アイコンを再取得しています…");
                                }
                            }
                        }
                        Some("launcher_refresh_all_icons") => {
                            let mut targets = Vec::new();
                            for g in &mut games {
                                config::remove_game_icon(&dir, g);
                                g.icon_url.clear();
                                targets.push(g.clone());
                            }
                            config::save_games(&dir, &games);
                            if !targets.is_empty() {
                                spawn_icon_fetch_batch(dir.clone(), targets, proxy.clone());
                            }
                            if let Some(_lwv) = launcher_wv.as_ref() {
                                native_host::notice("全ゲームの公式高画質アイコンを再取得しています…");
                            }
                        }
                        Some("quick_add_detail") => {
                            let id = v["id"].as_str().unwrap_or("").trim().to_string();
                            let host = config::normalize_game_host(v["host"].as_str().unwrap_or(config::HOST_DMM));
                            let raw_title = config::simplify_game_title(v["title"].as_str().unwrap_or(""));
                            let icon_url = v["icon_url"].as_str().unwrap_or("").trim().to_string();
                            if config::valid_id(&id) {
                                let name = if !config::is_placeholder_title(&raw_title) {
                                    raw_title
                                } else {
                                    config::lookup_catalog_name(&dir, &id, &host).unwrap_or_else(|| id.clone())
                                };
                                if !games.iter().any(|g| g.id == id && g.host == host) {
                                    let (kw, kh, kox) = config::known_game_metrics(&id);
                                    let mut entry = config::GameEntry::new_basic(
                                        id,
                                        name.clone(),
                                        host,
                                        kw,
                                        kh,
                                        kox,
                                    );
                                    entry.icon_url = icon_url;
                                    games.push(entry.clone());
                                    config::save_games(&dir, &games);
                                    spawn_icon_fetch_batch(dir.clone(), vec![entry], proxy.clone());
                                    push_launcher(
                                        &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                        focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                    );
                                    notice = Some((
                                        format!("「{name}」をマイゲームに追加しました！（タイトル・公式アイコンも自動取得中）"),
                                        Instant::now() + Duration::from_secs(5),
                                    ));
                                } else {
                                    notice = Some((
                                        format!("「{name}」はすでにマイゲームに登録済みです"),
                                        Instant::now() + Duration::from_secs(4),
                                    ));
                                }
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            }
                        }
                        Some("launcher_update_game") => {
                            let id = v["id"].as_str().unwrap_or("");
                            let host = config::normalize_game_host(v["host"].as_str().unwrap_or(config::HOST_FANZA));
                            if let Some(g) = games.iter_mut().find(|g| g.id == id && g.host == host) {
                                if let Some(nm) = v["name"].as_str() {
                                    let t = nm.trim();
                                    if !t.is_empty() { g.name = t.to_string(); }
                                }
                                let w = v["width"].as_u64().unwrap_or(0) as u32;
                                let h = v["height"].as_u64().unwrap_or(0) as u32;
                                g.width = if w >= 320 && h >= 240 { w.min(2560) } else { 0 };
                                g.height = if w >= 320 && h >= 240 { h.min(1440) } else { 0 };
                                g.offset_x = v["offset_x"].as_i64().unwrap_or(0).clamp(-100, 200) as i32;
                                g.offset_y = v["offset_y"].as_i64().unwrap_or(0).clamp(-100, 200) as i32;
                                if let Some(t) = v["tags"].as_str() { g.tags = t.trim().to_string(); }
                                if let Some(m) = v["memo"].as_str() { g.memo = m.trim().to_string(); }
                                if let Some(m) = v["wiki_search"].as_str() { g.wiki_search = features::ocr::sanitize_search_url(m); }
                                if let Some(b) = v["muted"].as_bool() { g.muted = b; }
                                if let Some(fps_v) = v.get("fps_limit") {
                                    g.fps_limit = fps_v
                                        .as_u64()
                                        .filter(|n| matches!(*n, 0 | 15 | 30 | 60))
                                        .map(|n| n as u32);
                                }
                                if let Some(kbg_v) = v.get("keep_bg_active") {
                                    g.keep_bg_active = kbg_v.as_bool();
                                }
                                if let Some(fc_v) = v.get("fast_cors") {
                                    g.fast_cors = fc_v.as_bool();
                                }

                                if v["reset_icon"].as_bool() == Some(true) {
                                    config::remove_game_icon(&dir, g);
                                    g.icon_url.clear();
                                } else {
                                    if let Some(data_uri) = v["icon_data"].as_str() {
                                        if !data_uri.is_empty() {
                                            config::save_game_icon_data_uri(&dir, g, data_uri);
                                        }
                                    }
                                    // v1.0：個別設定で選んだ画像ファイル
                                    if let Some(uri) = v["icon_path"].as_str().filter(|p| !p.is_empty()).and_then(|p| config::image_file_data_uri(std::path::Path::new(p))) {
                                        if let Some(old) = config::game_icon_path(&dir, g) {
                                            let _ = std::fs::remove_file(&old);
                                            native_ui::forget_image(&old.to_string_lossy());
                                        }
                                        config::save_game_icon_data_uri(&dir, g, &uri);
                                    }
                                    if let Some(u) = v["icon_url"].as_str() {
                                        g.icon_url = u.trim().to_string();
                                    }
                                }

                                if v["use_custom_quality"].as_bool() == Some(true) {
                                    let gpu = v["gpu_upscale"].as_str().unwrap_or("off");
                                    let gpu = if matches!(gpu, "off" | "fsr1" | "anime4k" | "cas" | "anime4k_cnn") { gpu } else { "off" };
                                    let css = v["css_filter"].as_str().unwrap_or("off");
                                    let css = if matches!(css, "off" | "pixelated") { css } else { "off" };
                                    g.gpu_upscale = Some(gpu.to_string());
                                    g.gpu_sharpness = Some(v["gpu_sharpness"].as_u64().unwrap_or(60).min(100) as u8);
                                    g.css_filter = Some(css.to_string());
                                    g.integer_scale = Some(v["integer_scale"].as_bool().unwrap_or(false));
                                } else {
                                    g.clear_custom_quality();
                                }
                                let updated = g.clone();
                                for s in &mut sessions {
                                    if s.entry.as_ref().map(|e| e.id == updated.id && e.host == updated.host).unwrap_or(false) {
                                        let (ew, eh) = updated.effective_size();
                                        if updated.width >= 320 && updated.height >= 240 {
                                            s.cur_w = ew;
                                            s.cur_h = eh;
                                        }
                                        s.cur_ox = updated.offset_x;
                                        s.cur_oy = updated.offset_y;
                                        s.muted = updated.muted;
                                        if let Some(c) = s.core.as_ref() {
                                            set_webview_focus_emulation(c, settings.effective_keep_bg_active(Some(&updated)));
                                            if settings.effective_fast_cors(Some(&updated)) {
                                                features::fast_cors::install(c, effective_cdp);
                                            } else {
                                                features::fast_cors::uninstall(c);
                                            }
                                        }
                                        s.entry = Some(updated.clone());
                                    }
                                }
                                features::fast_cors::set_enabled(settings.any_fast_cors(&games));
                                config::save_games(&dir, &games);
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                if let Some(_lwv) = launcher_wv.as_ref() {
                                    native_host::notice(&(format!("「{}」の個別設定を保存しました。", updated.name)));
                                }
                            }
                        }
                        Some("launcher_remove") => {
                            let id = v["id"].as_str().unwrap_or("");
                            let host = config::normalize_game_host(v["host"].as_str().unwrap_or(config::HOST_FANZA));
                            if let Some(g) = games.iter().find(|g| g.id == id && g.host == host) {
                                config::remove_game_icon(&dir, g);
                            }
                            games.retain(|g| !(g.id == id && g.host == host));
                            config::save_games(&dir, &games);
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                            if let Some(_lwv) = launcher_wv.as_ref() {
                                native_host::notice("一覧から削除しました（ゲームのデータは消えません）。");
                            }
                        }
                        Some("launcher_fav") => {
                            let id = v["id"].as_str().unwrap_or("");
                            let host = config::normalize_game_host(v["host"].as_str().unwrap_or(config::HOST_FANZA));
                            if let Some(g) = games.iter_mut().find(|g| g.id == id && g.host == host) {
                                g.favorite = !g.favorite;
                                config::save_games(&dir, &games);
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                            }
                        }
                        Some("game_meta") => {
                            let id = v["id"].as_str().unwrap_or("");
                            let host = config::normalize_game_host(v["host"].as_str().unwrap_or(config::HOST_FANZA));
                            let simp_title = config::simplify_game_title(v["title"].as_str().unwrap_or(""));
                            let clean_title = (!config::is_placeholder_title(&simp_title)).then_some(simp_title.as_str());
                            let icon_url = v["icon_url"].as_str().unwrap_or("").trim();
                            let icon_data = v["icon_data"].as_str().unwrap_or("");

                            if let Some(t) = clean_title {
                                for sess in &mut sessions {
                                    if let Some(cur) = sess.entry.as_mut() {
                                        if cur.id == id && cur.host == host && should_replace_title(&cur.name, &cur.id, &cur.host) {
                                            cur.name = t.to_string();
                                        }
                                    }
                                }
                            }
                            let mut launcher_dirty = false;
                            if let Some(saved) = games.iter_mut().find(|g| g.id == id && g.host == host) {
                                let has_local = config::load_game_icon_data_uri(&dir, saved).is_some();
                                let mut changed = false;
                                if let Some(t) = clean_title {
                                    if should_replace_title(&saved.name, &saved.id, &saved.host) {
                                        saved.name = t.to_string();
                                        changed = true;
                                        launcher_dirty = true;
                                    }
                                }
                                if !has_local && !icon_data.is_empty() {
                                    config::save_game_icon_data_uri(&dir, saved, icon_data);
                                    launcher_dirty = true;
                                }
                                if saved.icon_url.is_empty() && !icon_url.is_empty() {
                                    saved.icon_url = icon_url.to_string();
                                    changed = true;
                                    launcher_dirty = true;
                                }
                                if changed {
                                    config::save_games(&dir, &games);
                                }
                            }
                            if launcher_dirty {
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                            }
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("quick_add_current") => {
                            if let WebViewId::Session(sid) = from {
                                if let Some(sess) = sessions.iter_mut().find(|s| s.sid == sid) {
                                    if let Some(cur) = sess.entry.as_mut() {
                                        let simp_title = config::simplify_game_title(v["title"].as_str().unwrap_or(""));
                                        let clean_title = (!config::is_placeholder_title(&simp_title)).then_some(simp_title.as_str());
                                        let icon_url = v["icon_url"].as_str().unwrap_or("").trim();
                                        let icon_data = v["icon_data"].as_str().unwrap_or("");
                                        if let Some(t) = clean_title {
                                            cur.name = t.to_string();
                                        } else if should_replace_title(&cur.name, &cur.id, &cur.host) {
                                            if let Some(cname) = config::lookup_catalog_name(&dir, &cur.id, &cur.host) {
                                                cur.name = cname;
                                            }
                                        }
                                        if !icon_url.is_empty() { cur.icon_url = icon_url.to_string(); }
                                        if !games.iter().any(|g| g.id == cur.id && g.host == cur.host) {
                                            let entry = cur.clone();
                                            if !icon_data.is_empty() {
                                                config::save_game_icon_data_uri(&dir, &entry, icon_data);
                                            }
                                            if icon_data.is_empty() || should_replace_title(&entry.name, &entry.id, &entry.host) {
                                                spawn_icon_fetch_batch(dir.clone(), vec![entry.clone()], proxy.clone());
                                            }
                                            games.push(entry);
                                            config::save_games(&dir, &games);
                                        }
                                        settings.last_game_key = cur.key();
                                        settings.save(&dir);
                                        sess.unregistered_game = false;
                                        notice = Some((
                                            format!("「{}」をマイゲームに追加しました！", cur.name),
                                            Instant::now() + Duration::from_secs(5),
                                        ));
                                    }
                                }
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            }
                        }
                        Some("hard_reload") => {
                            if let WebViewId::Session(sid) = from {
                                if let Some(sess) = sessions.iter_mut().find(|s| s.sid == sid) {
                                    sess.last_applied_perf.borrow_mut().clear();
                                    let u_json = last_usage
                                        .as_ref()
                                        .map(|u| json!({ "mb": u.private_mb, "procs": u.processes }))
                                        .unwrap_or(Value::Null);
                                    let _ = watch_tx.send(WatchCmd::Reload {
                                        sid,
                                        by: if v["hard"].as_bool().unwrap_or(false) { "stale_shell_hard_reload" } else { "stale_shell_reload" }.into(),
                                        usage: u_json,
                                    });
                                    // 1 回目はふつうの読み直し（外枠のページだけ取り直す）。ゲーム本体まで取り直すと 30 秒ほどかかる。
                                    // それでも直らないときだけ、保存した写しを全部使わずに読み直す
                                    let hard = v["hard"].as_bool().unwrap_or(false);
                                    if let Some(c) = sess.core.as_ref() {
                                        cdp_call(c, "Page.reload", if hard { r#"{"ignoreCache":true}"# } else { "{}" });
                                    }
                                    notice = Some((
                                        format!("「{}」の古い画面キャッシュを自動リフレッシュしました", sess.label()),
                                        Instant::now() + Duration::from_secs(5),
                                    ));
                                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                }
                            }
                        }
                        Some("pad_typing") => {
                            features::padmap::set_typing(v["on"].as_bool().unwrap_or(false));
                        }
                        Some("pad_rect") => {
                            if let Some(sid) = match from { WebViewId::Session(s) => Some(s), _ => None } {
                                let (x, y, w, h) = (
                                    v["x"].as_f64().unwrap_or(0.0),
                                    v["y"].as_f64().unwrap_or(0.0),
                                    v["w"].as_f64().unwrap_or(0.0),
                                    v["h"].as_f64().unwrap_or(0.0),
                                );
                                if w >= 64.0 && h >= 64.0 && x.is_finite() && y.is_finite() {
                                    pad_rects.insert(sid, (x, y, w, h));
                                } else {
                                    pad_rects.remove(&sid);
                                }
                            }
                        }
                        Some("pad_editor_closed") => {
                            pad_editor_sid = None;
                            features::padmap::set_capture(false);
                            if pad_gpu_hold {
                                pad_gpu_hold = false;
                                gpu_runtime_paused = false;
                                sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            }
                        }
                        Some("pad_capture") => {
                            features::padmap::set_capture(v["on"].as_bool().unwrap_or(false));
                        }
                        Some("pad_save") => {
                            if let Some(game) = v["game"].as_str() {
                                settings.padmap.set_binds(game, features::padmap::binds_from_json(&v["binds"]));
                            }
                            if let Some(b) = v["cursor"].as_bool() {
                                settings.padmap.cursor = b;
                            }
                            if let Some(b) = v["enabled"].as_bool() {
                                settings.padmap.enabled = b;
                            }
                            features::padmap::set_active(&settings.padmap);
                            settings.save(&dir);
                        }
                        Some("pad_use") => {
                            settings.padmap.pad = v["on"].as_bool().unwrap_or(true);
                            features::padmap::set_active(&settings.padmap);
                            settings.save(&dir);
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                        }
                        Some("pad_export") => {
                            let msg = if settings.padmap.games.is_empty() {
                                Some(("書き出すキーの割り当てがありません".to_string(), true))
                            } else if let Some(p) = winutil::save_file_dialog("key_mapping.json", "キーの割り当て (JSON)", "*.json") {
                                match std::fs::write(&p, settings.padmap.export_text()) {
                                    Ok(_) => Some((format!("キーの割り当てを書き出しました：{}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()), false)),
                                    Err(e) => Some((format!("書き出せませんでした：{e}"), true)),
                                }
                            } else {
                                None
                            };
                            if let Some((m, warn)) = msg {
                                native_host::toast(&m, None, 5000, warn);
                            }
                        }
                        Some("pad_import") => {
                            let msg = match winutil::pick_file_dialog("キーの割り当て (JSON)", "*.json").map(std::fs::read_to_string) {
                                Some(Ok(text)) if text.len() <= 1024 * 1024 => match settings.padmap.import_text(&text) {
                                    Ok(n) => {
                                        features::padmap::set_active(&settings.padmap);
                                        settings.save(&dir);
                                        Some((format!("{n} 本のゲームのキー割り当てを読み込みました"), false))
                                    }
                                    Err(e) => Some((e, true)),
                                },
                                Some(Ok(_)) => Some(("ファイルが大きすぎます".into(), true)),
                                Some(Err(e)) => Some((format!("読めませんでした：{e}"), true)),
                                None => None,
                            };
                            if let Some((m, warn)) = msg {
                                native_host::toast(&m, None, 5000, warn);
                            }
                        }
                        Some("pad_editor_open") => {
                            let Some(sess) = focus_target(view_mode, focused_sid, &sessions).and_then(|id| sessions.iter().find(|s| s.sid == id)) else {
                                notice = Some(("先にゲーム画面を表示してください".into(), Instant::now() + Duration::from_secs(4)));
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                return;
                            };
                            menu_open = false;
                            native_host::menu(&json!({ "open": false }));
                            // 超解像の窓の下に割り当て画面が隠れるので、開いている間だけ止める
                            if !gpu_runtime_paused {
                                gpu_runtime_paused = true;
                                pad_gpu_hold = true;
                            }
                            pad_editor_sid = Some(sess.sid);
                            let key = sess.key();
                            let binds: Vec<Value> = settings.padmap.binds(&key).iter().map(|b| b.to_value()).collect();
                            let actions: Vec<Value> = native_ui::keybar::FKEYS
                                .iter()
                                .filter(|(k, ..)| *k != "F12")
                                .map(|(k, _, label, _)| json!({ "id": k, "label": label }))
                                .collect();
                            let pad_names: serde_json::Map<String, Value> =
                                features::padmap::PAD_BUTTONS.iter().map(|(n, l, _)| (n.to_string(), json!(l))).collect();
                            let d = json!({
                                "open": true,
                                "game": key,
                                "title": sess.label(),
                                "binds": binds,
                                "cursor": settings.padmap.cursor,
                                "enabled": settings.padmap.enabled,
                                "pad": features::padmap::pad_connected(),
                                "padUse": settings.padmap.pad,
                                "actions": actions,
                                "padNames": pad_names,
                            });
                            let _ = sess.webview.evaluate_script(&format!("window.__apPadEditor && window.__apPadEditor({})", d));
                            if pad_gpu_hold {
                                sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            }
                        }
                        Some("page_ready") => {
                            if matches!(from, WebViewId::Session(_)) {
                                bench_log::mark("s4_dom_ready");
                            }
                            features::padmap::set_typing(false);
                            if let WebViewId::Session(s) = &from {
                                if pad_editor_sid == Some(*s) {
                                    pad_editor_sid = None;
                                    features::padmap::set_capture(false);
                                    if pad_gpu_hold {
                                        pad_gpu_hold = false;
                                        gpu_runtime_paused = false;
                                        sync_display(
                                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                    );
                                    }
                                }
                            }
                            if let WebViewId::Session(sid) = from {
                                if let Some(sess) = sessions.iter_mut().find(|s| s.sid == sid) {
                                    sess.last_applied_perf.borrow_mut().clear();
                                    sess.last_applied_zoom.set(-1.0);
                                    sess.last_page_vol.set(f64::NAN);
                                }
                                // 裏にいるゲームは表に出るまで設定を送らない。音量だけは今の値をすぐ送る（読み直しで元の大きさに戻るため）
                                sync_page_volumes(&sessions, &settings);
                                let detached = sessions.iter().any(|s| s.sid == sid && s.detached_win.is_some());
                                if active_sid_of(view_mode) == Some(sid) || view_mode == ViewMode::MultiView || detached {
                                    sync_display(
                                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                    );
                                }
                            }
                        }
                        Some("size") => {
                            if let WebViewId::Session(sid) = from {
                                bench_log::mark("s5_first_paint");
                                if let (Some(w), Some(h)) = (v["w"].as_u64(), v["h"].as_u64()) {
                                    let nw = (w as u32).clamp(320, 2560);
                                    let nh = (h as u32).clamp(240, 1440);
                                    let mut size_changed = false;
                                    let mut major_size_changed = false;
                                    if let Some(sess) = sessions.iter_mut().find(|s| s.sid == sid) {
                                        let first_login = !sess.logged_in_seen;
                                        sess.logged_in_seen = true;
                                        if sess.on_game_host && (first_login || last_auth_save.elapsed() >= Duration::from_secs(30)) {
                                            if let Some(c) = sess.core.as_ref() {
                                                last_auth_save = Instant::now();
                                                auth::save_dmm_cookies_async_at(c, auth_path.clone());
                                            }
                                        }
                                        if sess.cur_w != nw || sess.cur_h != nh {
                                            major_size_changed = (nw as i32 - sess.cur_w as i32).abs() >= 16
                                                || (nh as i32 - sess.cur_h as i32).abs() >= 16;
                                            sess.cur_w = nw;
                                            sess.cur_h = nh;
                                            size_changed = true;
                                        }
                                    }
                                    let detached = sessions.iter().any(|s| s.sid == sid && s.detached_win.is_some());
                                    if (active_sid_of(view_mode) == Some(sid) || view_mode == ViewMode::MultiView || detached) && size_changed {
                                        if active_sid_of(view_mode) == Some(sid) && major_size_changed && settings.auto_optimal_res {
                                            let _ = apply_optimal_window_size(&window, nw, nh, &settings, is_fullscreen);
                                        }
                                        sync_display(
                                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                        );
                                    }
                                }
                            }
                        }
                        Some("game_quality") => {
                            if let Some(sess) = target_sid_for_focus(view_mode, focused_sid, &sessions)
                                .and_then(|id| sessions.iter_mut().find(|s| s.sid == id))
                            {
                                if let Some(cur) = sess.entry.as_mut() {
                                    if v["clear"].as_bool() == Some(true) {
                                        cur.clear_custom_quality();
                                        cur.fps_limit = None;
                                        cur.keep_bg_active = None;
                                        gpu_runtime_paused = false;
                                        notice = Some(("このゲームの画質・FPS設定を共通設定に戻しました".into(), Instant::now() + Duration::from_secs(3)));
                                    } else {
                                        if !cur.has_custom_quality() {
                                            cur.gpu_upscale = Some(settings.gpu_upscale.clone());
                                            cur.gpu_sharpness = Some(settings.gpu_sharpness);
                                            cur.css_filter = Some(settings.css_filter.clone());
                                            cur.integer_scale = Some(settings.integer_scale);
                                        }
                                        if let Some(m) = v["gpu_upscale"].as_str() {
                                            if matches!(m, "off" | "fsr1" | "anime4k" | "cas" | "anime4k_cnn") {
                                                cur.gpu_upscale = Some(m.to_string());
                                                gpu_runtime_paused = false;
                                            }
                                        }
                                        if let Some(n) = v["gpu_sharpness"].as_u64() {
                                            cur.gpu_sharpness = Some(n.min(100) as u8);
                                        }
                                        if let Some(m) = v["css_filter"].as_str() {
                                            if matches!(m, "off" | "pixelated") {
                                                cur.css_filter = Some(m.to_string());
                                            }
                                        }
                                        if let Some(b) = v["integer_scale"].as_bool() {
                                            cur.integer_scale = Some(b);
                                        }
                                        if let Some(fps_val) = v.get("fps_limit") {
                                            if let Some(n) = fps_val.as_i64() {
                                                cur.fps_limit = if n < 0 {
                                                    None
                                                } else if matches!(n, 0 | 15 | 30 | 60) {
                                                    Some(n as u32)
                                                } else {
                                                    cur.fps_limit
                                                };
                                            } else if fps_val.is_null() {
                                                cur.fps_limit = None;
                                            }
                                        }
                                        if let Some(bg_val) = v.get("keep_bg_active") {
                                            if let Some(b) = bg_val.as_bool() {
                                                cur.keep_bg_active = Some(b);
                                            } else if bg_val.is_null() {
                                                cur.keep_bg_active = None;
                                            }
                                        }
                                    }
                                    let bg_eff = settings.effective_keep_bg_active(Some(cur));
                                    if let Some(c) = sess.core.as_ref() {
                                        set_webview_focus_emulation(c, bg_eff);
                                    }
                                    if let Some(saved) = games.iter_mut().find(|g| g.id == cur.id && g.host == cur.host) {
                                        saved.gpu_upscale = cur.gpu_upscale.clone();
                                        saved.gpu_sharpness = cur.gpu_sharpness;
                                        saved.css_filter = cur.css_filter.clone();
                                        saved.integer_scale = cur.integer_scale;
                                        saved.fps_limit = cur.fps_limit;
                                        saved.keep_bg_active = cur.keep_bg_active;
                                        config::save_games(&dir, &games);
                                    }
                                }
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                if menu_open {
                                    push_menu(
                                        &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                        boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                        crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                        &last_burst_summary, &last_usage, &latest_release,
                                    );
                                }
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            }
                        }
                        Some("game_metrics") => {
                            let w = v["width"].as_u64().unwrap_or(0) as u32;
                            let h = v["height"].as_u64().unwrap_or(0) as u32;
                            let ox = v["offset_x"].as_i64().unwrap_or(0).clamp(-100, 200) as i32;
                            let oy = v["offset_y"].as_i64().unwrap_or(0).clamp(-100, 200) as i32;
                            if let Some(sess) = target_sid_for_focus(view_mode, focused_sid, &sessions)
                                .and_then(|id| sessions.iter_mut().find(|s| s.sid == id))
                            {
                                if let Some(cur) = sess.entry.as_mut() {
                                    cur.width = if w >= 320 && h >= 240 { w.min(2560) } else { 0 };
                                    cur.height = if w >= 320 && h >= 240 { h.min(1440) } else { 0 };
                                    cur.offset_x = ox;
                                    cur.offset_y = oy;
                                    if let Some(saved) = games.iter_mut().find(|g| g.id == cur.id && g.host == cur.host) {
                                        saved.width = cur.width;
                                        saved.height = cur.height;
                                        saved.offset_x = cur.offset_x;
                                        saved.offset_y = cur.offset_y;
                                        config::save_games(&dir, &games);
                                    }
                                    if cur.width >= 320 && cur.height >= 240 {
                                        sess.cur_w = cur.width;
                                        sess.cur_h = cur.height;
                                    }
                                    sess.cur_ox = cur.offset_x;
                                    sess.cur_oy = cur.offset_y;
                                    notice = Some(("このゲームの解像度・余白を保存しました".into(), Instant::now() + Duration::from_secs(3)));
                                }
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                if menu_open {
                                    push_menu(
                                        &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                        boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                        crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                        &last_burst_summary, &last_usage, &latest_release,
                                    );
                                }
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            }
                        }
                        Some("mode") => {
                            if let WebViewId::Session(sid) = from {
                                if let Some(lean) = v["lean"].as_bool() {
                                    if let Some(sess) = sessions.iter_mut().find(|s| s.sid == sid) {
                                        sess.game_only = lean;
                                    }
                                    if active_sid_of(view_mode) == Some(sid) {
                                        session::GAME_ONLY.store(lean, Ordering::Relaxed);
                                    }
                                    sync_display(
                                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                    );
                                }
                            }
                        }
                        Some("auto_full") => {
                            if let WebViewId::Session(sid) = from {
                                if let Some(sess) = sessions.iter_mut().find(|s| s.sid == sid) {
                                    sess.game_only = false;
                                }
                                if active_sid_of(view_mode) == Some(sid) {
                                    session::GAME_ONLY.store(false, Ordering::Relaxed);
                                    notice = Some(("購入画面のため DMM 全体表示に切り替えました（F2 で戻せます）".into(), Instant::now() + Duration::from_secs(6)));
                                    sync_display(
                                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                    );
                                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                }
                            }
                        }
                        Some("key") => {
                            if let Some(vk) = v["vk"].as_u64() {
                                let vk = vk as u32;
                                if (VK_F1..=VK_F12).contains(&vk) {
                                    let _ = proxy.send_event(UserEvent::Key(vk));
                                }
                            }
                        }
                        Some("toggle_keybar") => {
                            let old_bh = bar_height(settings.show_keybar);
                            settings.show_keybar = !settings.show_keybar;
                            let new_bh = bar_height(settings.show_keybar);
                            settings.save(&dir);
                            if !window.is_maximized() && !is_fullscreen {
                                let sz = window.inner_size().to_logical::<f64>(window.scale_factor());
                                let next_h = (sz.height + (new_bh - old_bh)).max(360.0);
                                window.set_inner_size(LogicalSize::new(sz.width, next_h));
                            }
                            if view_mode == ViewMode::MultiView {
                                layout_views(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                                );
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                            }
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                        }
                        Some("close_help") => {
                            help_open = false;
                            {
                                native_host::help(false);
                            }
                            if view_mode == ViewMode::MultiView {
                                layout_views(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                                );
                            }
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                        }
                        Some("close") => {
                            menu_open = false;
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, false, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                            if view_mode == ViewMode::MultiView {
                                layout_views(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                                );
                            }
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                        }
                        Some("reset_quality") => {
                            let _ = proxy.send_event(UserEvent::Key(0x75));
                        }
                        Some("preset") => {
                            if let Some(name) = v["name"].as_str() {
                                settings.apply_preset(name);
                                adblock::set_dmm_block(settings.strip_outer_iframes);
                                settings.save(&dir);
                                gpu_runtime_paused = false;
                                if name == "recommended" {
                                    if let Some(sess) = active_sid_of(view_mode).and_then(|id| sessions.iter().find(|s| s.sid == id)) {
                                        if sess.on_game_host {
                                            let _ = apply_optimal_window_size(&window, sess.cur_w, sess.cur_h, &settings, is_fullscreen);
                                        }
                                    }
                                }
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                                if view_mode == ViewMode::Launcher || view_mode == ViewMode::MultiView {
                                    push_launcher(
                                        &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                        focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                    );
                                }
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            }
                        }
                        Some("memopt") => {
                            // 省メモリ＆低負荷チューニング（F9 → 軽量化・遷移）。届いた項目だけ上書きし、下限クランプは from_json に任せる
                            let mut cur = settings.memory_opt.to_value();
                            if let (Some(obj), Some(src)) = (cur.as_object_mut(), v.as_object()) {
                                for (k, val) in src {
                                    if k != "t" && obj.contains_key(k) {
                                        obj.insert(k.clone(), val.clone());
                                    }
                                }
                            }
                            settings.memory_opt = memory_opt::MemoryOptConfig::from_json(&cur);
                            settings.save(&dir);
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        Some("game_memopt") => {
                            if let Some(sess) = target_sid_for_focus(view_mode, focused_sid, &sessions)
                                .and_then(|id| sessions.iter_mut().find(|s| s.sid == id))
                            {
                                if let Some(cur) = sess.entry.as_mut() {
                                    if let Some(dv) = v.get("force_dpi_1x") {
                                        cur.memory_opt.force_dpi_1x = dv.as_bool();
                                    }
                                    if let Some(b) = v["allow_background_suspend"].as_bool() {
                                        cur.memory_opt.allow_background_suspend = b;
                                    }
                                    if let Some(saved) = games.iter_mut().find(|g| g.id == cur.id && g.host == cur.host) {
                                        saved.memory_opt = cur.memory_opt.clone();
                                        config::save_games(&dir, &games);
                                    }
                                }
                            }
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        Some("perf") => {
                            if let Some(b) = v["split_services"].as_bool() { settings.split_services = b; }
                            if let Some(b) = v["split_renderer"].as_bool() { settings.split_renderer = b; }
                            if let Some(b) = v["no_cdp_watch"].as_bool() { settings.no_cdp_watch = b; }
                            if let Some(b) = v["runtime_log"].as_bool() { settings.runtime_log = b; }
                            if let Some(b) = v["hide_outer_dom"].as_bool() { settings.hide_outer_dom = b; }
                            if let Some(b) = v["no_clip_path"].as_bool() { settings.no_clip_path = b; }
                            if let Some(b) = v["strip_outer_iframes"].as_bool() { settings.strip_outer_iframes = b; adblock::set_dmm_block(b); }
                            if let Some(n) = v["auto_reload_secs"].as_u64() {
                                if matches!(n, 0 | 30 | 60 | 120) {
                                    settings.auto_reload_secs = n;
                                    auto_reload_secs = n;
                                }
                            }
                            if let Some(n) = v["mem_gc_mins"].as_u64() {
                                if matches!(n, 0 | 5 | 10 | 15 | 30) {
                                    settings.mem_gc_mins = n;
                                    last_mem_gc = Instant::now();
                                }
                            }
                            if let Some(n) = v["mem_limit_mb"].as_u64() {
                                if matches!(n, 0 | 2000 | 3000 | 4000 | 6000 | 8000 | 10000 | 12000 | 16000) {
                                    settings.mem_limit_mb = n;
                                    last_mem_alert = None;
                                }
                            }
                            if let Some(b) = v["mem_auto_reload"].as_bool() { settings.mem_auto_reload = b; }
                            if let Some(b) = v["bg_low_memory"].as_bool() {
                                settings.bg_low_memory = b;
                                layout_views(
                                    &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                    view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                                );
                            }
                            if let Some(b) = v["keep_bg_active"].as_bool() {
                                settings.keep_bg_active = b;
                                for s in &sessions {
                                    let bg_eff = settings.effective_keep_bg_active(s.entry.as_ref());
                                    if let Some(c) = s.core.as_ref() {
                                        set_webview_focus_emulation(c, bg_eff);
                                    }
                                }
                            }
                            if let Some(b) = v["auto_restore_last_session"].as_bool() {
                                settings.auto_restore_last_session = b;
                            }
                            if let Some(b) = v["gpu_vram_offload"].as_bool() {
                                settings.gpu_vram_offload = b;
                            }
                            settings.save(&dir);
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                            if view_mode == ViewMode::Launcher || view_mode == ViewMode::MultiView {
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                            }
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("display") => {
                            let old_bh = bar_height(settings.show_keybar);
                            if let Some(m) = v["gpu_upscale"].as_str() {
                                if matches!(m, "off" | "fsr1" | "anime4k" | "cas" | "anime4k_cnn") {
                                    settings.gpu_upscale = m.to_string();
                                    gpu_runtime_paused = false;
                                }
                            }
                            if let Some(n) = v["gpu_sharpness"].as_u64() {
                                settings.gpu_sharpness = n.min(100) as u8;
                            }
                            if let Some(b) = v["gpu_compare"].as_bool() { settings.gpu_compare = b; }
                            if let Some(n) = v["gpu_fps_limit"].as_u64() {
                                if matches!(n, 0 | 15 | 30 | 60) { settings.gpu_fps_limit = n as u32; }
                            }
                            if let Some(n) = v["mv_inactive_fps"].as_u64() {
                                if matches!(n, 0 | 15 | 30) { settings.mv_inactive_fps = n as u32; }
                            }
                            if let Some(b) = v["gpu_bg_throttle"].as_bool() { settings.gpu_bg_throttle = b; }
                            if let Some(b) = v["gpu_mv_spotlight"].as_bool() { settings.gpu_mv_spotlight = b; }
                            if let Some(n) = v["color_brightness"].as_i64() { settings.color_brightness = n.clamp(-30, 30) as i8; }
                            if let Some(n) = v["color_contrast"].as_i64() { settings.color_contrast = n.clamp(-30, 30) as i8; }
                            if let Some(n) = v["color_saturation"].as_i64() { settings.color_saturation = n.clamp(-50, 50) as i8; }
                            if let Some(n) = v["color_warmth"].as_u64() { settings.color_warmth = n.min(100) as u8; }
                            if let Some(m) = v["css_filter"].as_str() {
                                if matches!(m, "off" | "pixelated") {
                                    settings.css_filter = m.to_string();
                                }
                            }
                            if let Some(b) = v["integer_scale"].as_bool() { settings.integer_scale = b; }
                            if let Some(b) = v["stretch_fill"].as_bool() { settings.stretch_fill = b; }
                            if let Some(n) = v["win_opacity"].as_u64() {
                                settings.win_opacity = n.clamp(30, 100) as u8;
                                winutil::apply_window_opacity_and_passthrough(main_hwnd, settings.win_opacity, click_through);
                            }
                            if let Some(b) = v["click_through"].as_bool() {
                                click_through = b;
                                winutil::apply_window_opacity_and_passthrough(main_hwnd, settings.win_opacity, click_through);
                                if click_through {
                                    tray.show();
                                } else if tray_can_hide(&settings, click_through) && !hidden_in_tray {
                                    tray.hide();
                                }
                                notice = Some((
                                    if click_through {
                                        "クリック透過を ON にしました（Ctrl+Shift+T またはトレイ右クリックで解除）".into()
                                    } else {
                                        "クリック透過を解除しました".into()
                                    },
                                    Instant::now() + Duration::from_secs(4),
                                ));
                            }
                            let mut reapply_opt = false;
                            if let Some(b) = v["auto_optimal_res"].as_bool() {
                                settings.auto_optimal_res = b;
                                if b { reapply_opt = true; }
                            }
                            if let Some(t) = v["res_target"].as_str() {
                                settings.res_target = config::norm_res_target(t);
                                reapply_opt = true;
                            }
                            if reapply_opt {
                                if let Some(sess) = active_sid_of(view_mode).and_then(|id| sessions.iter().find(|s| s.sid == id)) {
                                    if sess.on_game_host {
                                        if let Some((ow, oh)) = apply_optimal_window_size(&window, sess.cur_w, sess.cur_h, &settings, is_fullscreen) {
                                            let lbl = config::res_target_label(&settings.res_target);
                                            notice = Some((
                                                format!("最適解像度（{ow}×{oh}・{lbl}）に合わせました"),
                                                Instant::now() + Duration::from_secs(4),
                                            ));
                                        }
                                    }
                                }
                            }
                            if let Some(b) = v["muted"].as_bool() {
                                settings.muted = b;
                                if !b {
                                    // --mute で始めた消音も一緒に解く（解かないと「音あり」にしても鳴らない）
                                    features::idle::set_start_muted(false);
                                }
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                            }
                            if let Some(b) = v["master_volume_internal"].as_bool() {
                                settings.master_volume_internal = b;
                                spawn_volume_apply(settings.volume, 0, b);
                            }
                            if let Some(n) = v["volume"].as_u64() {
                                settings.volume = n.min(100) as u8;
                                if !settings.master_volume_internal {
                                    // 自分のプロセス（起動時刻で確かめた子孫）の音声セッションだけ
                                    let vol = (settings.volume as f32) / 100.0;
                                    std::thread::spawn(move || {
                                        winutil::set_tree_volume(&non_iso_tree_pids(), vol);
                                    });
                                }
                            }
                            if let Some(n) = v["external_shader"].as_str() {
                                settings.external_shader = n.to_string();
                                features::adaptive::reset();
                            }
                            if let Some(b) = v["snap_detached"].as_bool() {
                                settings.snap_detached = b;
                                window_detach::snap::set_enabled(b);
                            }
                            if let Some(b) = v["fast_cors"].as_bool() {
                                settings.fast_cors = b;
                                features::fast_cors::set_enabled(settings.any_fast_cors(&games));
                            }
                            if let Some(b) = v["loupe"].as_bool() {
                                settings.loupe = b;
                            }
                            if let Some(b) = v["tile_watch"].as_bool() {
                                settings.tile_watch = b;
                            }
                            if let Some(b) = v["adaptive_fp16"].as_bool() {
                                settings.adaptive_fp16 = b;
                                features::adaptive::reset();
                            }
                            if let Some(b) = v["night_on"].as_bool() {
                                settings.night_on = b;
                            }
                            if let Some(n) = v["night_start"].as_u64() {
                                settings.night_start = (n % 24) as u8;
                            }
                            if let Some(n) = v["night_end"].as_u64() {
                                settings.night_end = (n % 24) as u8;
                            }
                            if let Some(n) = v["external_shader_pre"].as_str() {
                                settings.external_shader_pre = n.to_string();
                            }
                            if let Some(n) = v["external_shader_down"].as_str() {
                                settings.external_shader_down = n.to_string();
                            }
                            if let Some(b) = v["ext_fp16"].as_bool() {
                                settings.ext_fp16 = b;
                            }
                            if let Some(b) = v["perf_graph"].as_bool() {
                                settings.perf_graph = b;
                            }
                            if let Some(b) = v["show_loading_gauge"].as_bool() {
                                settings.show_loading_gauge = b;
                                if b {
                                    native_host::loading_hud_reset_dismissed();
                                }
                                refresh_loading_hud(main_hwnd, view_mode, &sessions, &session_loads, &settings, boss_hidden || hidden_in_tray);
                            }
                            if let Some(n) = v["hdr_gain"].as_u64() {
                                settings.hdr_gain = (n as u32).clamp(50, 150);
                            }
                            if let Some(n) = v["hdr_gamma"].as_u64() {
                                settings.hdr_gamma = (n as u32).clamp(70, 130);
                            }
                            if let Some(b) = v["gpu_follow_detached"].as_bool() {
                                settings.gpu_follow_detached = b;
                            }
                            if let Some(b) = v["deband"].as_bool() {
                                settings.deband = b;
                                upscale::set_deband(b);
                            }
                            if let Some(b) = v["auto_mute_bg"].as_bool() {
                                settings.auto_mute_bg = b;
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                            }
                            if let Some(b) = v["mute_inactive_games"].as_bool() {
                                settings.mute_inactive_games = b;
                                ACTIVE_AUDIO.store(usize::MAX, Ordering::Relaxed);
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                            }
                            if let Some(n) = v["duck_inactive_pct"].as_u64() {
                                settings.duck_inactive_pct = (n as u32).min(80);
                                ACTIVE_AUDIO.store(usize::MAX, Ordering::Relaxed);
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                            }
                            if let Some(c) = v["bar_color"].as_str() {
                                settings.bar_color = config::sanitize_color(c);
                            }
                            if let Some(b) = v["always_on_top"].as_bool() {
                                settings.always_on_top = b;
                                window.set_always_on_top(b);
                                window_detach::set_all_always_on_top(b);
                            }
                            if let Some(b) = v["show_keybar"].as_bool() {
                                settings.show_keybar = b;
                                let new_bh = bar_height(b);
                                if (new_bh - old_bh).abs() > 0.5 && !window.is_maximized() && !is_fullscreen {
                                    let sz = window.inner_size().to_logical::<f64>(window.scale_factor());
                                    window.set_inner_size(LogicalSize::new(sz.width, (sz.height + (new_bh - old_bh)).max(360.0)));
                                }
                                // 最大化・全画面では大きさが変わらず置き直しが来ないので、ここでタイルを並べ直す
                                if view_mode == ViewMode::MultiView {
                                    layout_views(
                                        &window, &launcher_host, &launcher_wv, &sessions, &settings,
                                        view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                                    );
                                }
                            }
                            if let Some(b) = v["launch_new_window"].as_bool() { settings.launch_new_window = b; }
                            if let Some(b) = v["minimize_to_tray"].as_bool() { settings.minimize_to_tray = b; }
                            if let Some(x) = v["lang"].as_str() {
                                settings.lang = x.to_string();
                                i18n::apply_setting(x);
                                native_host::toast(
                                    &i18n::tr("表示の言語を切り替えました。ゲームの中の表示は、ゲームを読み直すと切り替わります"),
                                    None,
                                    6000,
                                    false,
                                );
                            }
                            if let Some(b) = v["tray_always"].as_bool() {
                                settings.tray_always = b;
                                tray.set_always(b);
                                if !b && tray_can_hide(&settings, click_through) && !hidden_in_tray {
                                    tray.hide();
                                }
                            }
                            if let Some(b) = v["shot_to_clipboard"].as_bool() { settings.shot_to_clipboard = b; }
                            if let Some(b) = v["shot_by_game"].as_bool() {
                                settings.shot_by_game = b;
                                shots::SHOT_BY_GAME.store(b, Ordering::Relaxed);
                            }
                            if let Some(b) = v["shot_upscaled"].as_bool() { settings.shot_upscaled = b; }
                            if let Some(sm) = v["sort_mode"].as_str() { settings.sort_mode = config::norm_sort_mode(sm); }
                            if let Some(n) = v["disabled_fkeys"].as_u64() {
                                let mask = (n as u16) & 0x0FFF;
                                settings.disabled_fkeys = mask;
                                disabled_fkeys.store(mask, Ordering::Relaxed);
                            }
                            if let Some(b) = v["check_updates"].as_bool() { settings.check_updates = b; }
                            if let Some(b) = v["discord_rpc"].as_bool() { settings.discord_rpc = b; }
                            if let Some(id) = v["discord_app_id"].as_str() { settings.discord_app_id = id.trim().to_string(); }
                            settings.save(&dir);
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                            if view_mode == ViewMode::Launcher || view_mode == ViewMode::MultiView {
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                            }
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("scale") => {
                            let bh = bar_height(settings.show_keybar);
                            let cur_sess = active_sid_of(view_mode).and_then(|id| sessions.iter().find(|s| s.sid == id));
                            let cw = cur_sess.map(|s| s.cur_w).unwrap_or(config::DEFAULT_GAME_W) as f64;
                            let ch = cur_sess.map(|s| s.cur_h).unwrap_or(config::DEFAULT_GAME_H) as f64;
                            match v["value"].as_str() {
                                Some("optimal") => {
                                    is_fullscreen = false;
                                    window.set_fullscreen(None);
                                    window.set_maximized(false);
                                    let work = max_game_work_area(&window, bh);
                                    let (ow, oh) = config::optimal_game_resolution(cw as u32, ch as u32, &settings.res_target, work);
                                    window.set_inner_size(LogicalSize::new(ow as f64, oh as f64 + bh));
                                    let lbl = config::res_target_label(&settings.res_target);
                                    notice = Some((
                                        format!("最適解像度（{ow}×{oh}・{lbl}）に合わせました"),
                                        Instant::now() + Duration::from_secs(4),
                                    ));
                                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                }
                                Some("max") => {
                                    is_fullscreen = false;
                                    window.set_fullscreen(None);
                                    window.set_maximized(true);
                                }
                                Some("full") => {
                                    let _ = proxy.send_event(UserEvent::Key(0x7A));
                                }
                                Some(num) => {
                                    // F9 の拡大ボタンの値だけ（str::parse::<f64> を使うと浮動小数点の変換表で exe が 10KB 増える）
                                    let sc = match num {
                                        "0.5" => Some(0.5),
                                        "0.75" => Some(0.75),
                                        "1" => Some(1.0),
                                        "1.25" => Some(1.25),
                                        "1.5" => Some(1.5),
                                        "2" => Some(2.0),
                                        _ => None,
                                    };
                                    if let Some(sc) = sc {
                                        is_fullscreen = false;
                                        window.set_fullscreen(None);
                                        window.set_maximized(false);
                                        window.set_inner_size(LogicalSize::new((cw * sc).round(), (ch * sc + bh).round()));
                                    }
                                }
                                None => {}
                            }
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                        }
                        Some("kit") => {
                            match kit.handle(&dir, &v) {
                                sidekit::Effect::Timer(label, secs, game) => {
                                    let now_u = timer::now_unix_i64();
                                    timers.add_countdown_ext(&label, ((secs + 59) / 60).max(1) as u64, now_u, &game, false, "notify");
                                    // 分単位で作ってから、秒まで合わせる
                                    if let Some(t) = timers.items.last_mut() {
                                        t.fire_at_unix = now_u + secs;
                                    }
                                    timers.save(&dir);
                                    notice = Some((format!("⏰ 「{label}」をあと {} で知らせます", sidekit::left_text(secs)), Instant::now() + Duration::from_secs(5)));
                                    refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                                }
                                sidekit::Effect::Open(p) => {
                                    let _ = std::fs::create_dir_all(&p);
                                    winutil::open_folder(&p);
                                }
                                sidekit::Effect::Notice(m) => {
                                    native_host::toast(&m, None, 5000, true);
                                }
                                sidekit::Effect::GameDone(g) => {
                                    // v1.6.0（⑧）巡回：次の未消化のゲームを前に出す（起動していなければ起動する）
                                    if settings.kit.tour {
                                        match kit.next_tour_game(&sidekit::local_now(), &g) {
                                            Some((nk, nn)) => {
                                                let body = if let Some(s) = sessions.iter().find(|s| s.key() == nk) {
                                                    json!({ "t": "launcher_switch_session", "sid": s.sid })
                                                } else if let Some(e) = games.iter().find(|e| e.key() == nk) {
                                                    json!({ "t": "launcher_play", "id": e.id, "host": e.host, "new_window": false, "in_window": true })
                                                } else {
                                                    Value::Null
                                                };
                                                if !body.is_null() {
                                                    native_host::toast(&format!("🚶 デイリー巡回：次は「{nn}」"), None, 4000, true);
                                                    let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: body.to_string() });
                                                }
                                            }
                                            None => native_host::toast("🎉 ゲーム用のデイリーはすべて済みました", None, 5000, true),
                                        }
                                    }
                                }
                                sidekit::Effect::None => {}
                            }
                            push_panel(&sessions, view_mode, focused_sid, &timers, &kit, &settings);
                        }
                        Some("kit_set") => {
                            let mut cur = settings.kit.to_value();
                            if let (Some(obj), Some(src)) = (cur.as_object_mut(), v.as_object()) {
                                for (k, val) in src {
                                    if k != "t" && k != "panel_bounds" && obj.contains_key(k) {
                                        obj.insert(k.clone(), val.clone());
                                    }
                                }
                            }
                            // パレット・キーバーからの切り替え
                            for (key, flag) in [("panel_open", "panel_toggle"), ("dnd_manual", "dnd_toggle"), ("aspect_lock", "aspect_toggle"), ("tour", "tour_toggle")] {
                                if v[flag].as_bool() == Some(true) {
                                    let now = cur[key].as_bool() == Some(true);
                                    cur[key] = json!(!now);
                                }
                            }
                            // 開いていた位置と大きさを覚える
                            if let Some(b) = native_host::side_panel_bounds() {
                                cur["panel_bounds"] = json!(b);
                            }
                            let old_mirror = settings.kit.mirror_dir.clone();
                            settings.kit = sidekit::KitConfig::from_json(&cur);
                            sidekit::apply_cfg(&settings.kit);
                            settings.save(&dir);
                            native_host::side_panel(
                                settings.kit.panel_open,
                                settings.kit.panel_bounds,
                                panel_json(&sessions, view_mode, focused_sid, &timers, &kit, &settings),
                            );
                            if settings.kit.mirror_dir != old_mirror && !settings.kit.mirror_dir.is_empty() {
                                run_mirror(&dir, &settings.kit.mirror_dir, &proxy);
                            }
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("memo_set") => {
                            let game = v["game"].as_str().unwrap_or("");
                            let text = v["text"].as_str().unwrap_or("").to_string();
                            let overlay = v["overlay"].as_bool().unwrap_or(false);
                            kit.set_memo(game, text, overlay);
                            kit.save(&dir);
                            sync_memo_overlay(main_hwnd, &sessions, view_mode, focused_sid, &kit, hidden_in_tray || boss_hidden || window.is_minimized());
                            push_panel(&sessions, view_mode, focused_sid, &timers, &kit, &settings);
                        }
                        Some("memo_toggle_line") => {
                            let game = v["game"].as_str().unwrap_or("");
                            let idx = v["idx"].as_u64().unwrap_or(0) as usize;
                            if kit.toggle_memo_line(game, idx) {
                                kit.save(&dir);
                                sync_memo_overlay(main_hwnd, &sessions, view_mode, focused_sid, &kit, hidden_in_tray || boss_hidden || window.is_minimized());
                                push_panel(&sessions, view_mode, focused_sid, &timers, &kit, &settings);
                            }
                        }
                        Some("palette_close") => native_host::palette_hide(),
                        Some("lap_hotkey") => {
                            let _ = proxy.send_event(UserEvent::Hotkey(HotkeyAction::LapAdd));
                        }
                        Some("mirror_now") => {
                            if settings.kit.mirror_dir.is_empty() {
                                notice = Some(("先に同期フォルダを選んでください".into(), Instant::now() + Duration::from_secs(4)));
                            } else {
                                run_mirror(&dir, &settings.kit.mirror_dir, &proxy);
                            }
                        }
                        Some("mirror_done") => {
                            let n = v["n"].as_u64().unwrap_or(0);
                            notice = Some((format!("☁ 同期フォルダへ {n} 件を写しました"), Instant::now() + Duration::from_secs(4)));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("browse_mirror_dir") => {
                            let px = proxy.clone();
                            let init = (!settings.kit.mirror_dir.is_empty()).then(|| std::path::PathBuf::from(&settings.kit.mirror_dir));
                            std::thread::spawn(move || {
                                if let Some(p) = winutil::pick_folder_dialog(init.as_deref()) {
                                    let _ = px.send_event(UserEvent::BrowsePicked { kind: "mirror", path: p });
                                }
                            });
                        }
                        Some("timer_add") => {
                            let lbl = v["label"].as_str().unwrap_or("");
                            let gkey = v["game_key"].as_str().unwrap_or("").trim();
                            let auto_focus = v["auto_focus"].as_bool().unwrap_or(false);
                            let action = v["action"].as_str().unwrap_or("notify");
                            let now_u = timer::now_unix_i64();
                            if v["kind"].as_str() == Some("daily") {
                                let h = v["hour"].as_u64().unwrap_or(4).min(23) as u8;
                                let m = v["minute"].as_u64().unwrap_or(0).min(59) as u8;
                                timers.add_daily_ext(lbl, h, m, gkey, auto_focus, action);
                            } else {
                                let mins = v["mins"].as_u64().unwrap_or(15);
                                timers.add_countdown_ext(lbl, mins, now_u, gkey, auto_focus, action);
                            }
                            timers.save(&dir);
                            push_panel(&sessions, view_mode, focused_sid, &timers, &kit, &settings);
                            if menu_open {
                                push_menu(
                                    &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                    boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                    crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                    &last_burst_summary, &last_usage, &latest_release,
                                );
                            }
                        }
                        Some("timer_toggle") => {
                            if let Some(id) = v["id"].as_u64() {
                                if timers.toggle(id, timer::now_unix_i64()) {
                                    timers.save(&dir);
                                    push_panel(&sessions, view_mode, focused_sid, &timers, &kit, &settings);
                                    if menu_open {
                                        push_menu(
                                            &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                            boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                            crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                            &last_burst_summary, &last_usage, &latest_release,
                                        );
                                    }
                                }
                            }
                        }
                        Some("timer_remove") => {
                            if let Some(id) = v["id"].as_u64() {
                                if timers.remove(id) {
                                    timers.save(&dir);
                                    push_panel(&sessions, view_mode, focused_sid, &timers, &kit, &settings);
                                    if menu_open {
                                        push_menu(
                                            &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                            boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                            crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                            &last_burst_summary, &last_usage, &latest_release,
                                        );
                                    }
                                }
                            }
                        }
                        Some("esc") => {
                            // ゲーム画面にフォーカスがあるときの Esc：ネイティブの F1 / F9 を閉じる
                            let t = if help_open { "close_help" } else if menu_open { "close" } else { return };
                            let _ = proxy.send_event(UserEvent::Ipc { from, body: json!({ "t": t }).to_string() });
                        }
                        Some("open_mixer") => {
                            native_host::mixer(mixer_json(&sessions, &settings));
                        }
                        Some("open_game_settings") => {
                            let key = v["key"].as_str().unwrap_or("");
                            if let Some(g) = games.iter().find(|g| g.key() == key) {
                                let mut j = g.to_launcher_json(&config::IconIndex::scan(&dir), &settings.res_target);
                                j["res_target"] = json!(settings.res_target);
                                j["res_target_label"] = json!(config::res_target_label(&settings.res_target));
                                native_host::game_modal(j);
                            }
                        }
                        Some("confirm") => {
                            let ok = v["ok"].clone();
                            if ok.is_object() && native_host::confirm(v["title"].as_str().unwrap_or("確認"), v["body"].as_str().unwrap_or("")) {
                                let _ = proxy.send_event(UserEvent::Ipc { from, body: ok.to_string() });
                            }
                        }
                        Some("copy_text") => {
                            let _ = features::ocr::copy_text_to_clipboard(v["text"].as_str().unwrap_or(""));
                            if let Some(t) = v["then"].as_str() {
                                let _ = proxy.send_event(UserEvent::Ipc { from, body: json!({ "t": t }).to_string() });
                            }
                        }
                        Some("pick_icon_file") => {
                            if let Some(p) = winutil::pick_file_dialog("画像 (png / jpg / webp / gif)", "*.png;*.jpg;*.jpeg;*.webp;*.gif") {
                                native_host::game_modal_icon(&p.to_string_lossy());
                            }
                        }
                        Some("import_backup_pick") => {
                            if let Some(p) = winutil::pick_file_dialog("JSON (*.json)", "*.json") {
                                match std::fs::read_to_string(&p) {
                                    Ok(text) => {
                                        let _ = proxy.send_event(UserEvent::Ipc { from, body: json!({ "t": "import_backup", "json": text }).to_string() });
                                    }
                                    Err(_) => native_host::toast("⚠️ ファイルを読めませんでした", None, 5000, true),
                                }
                            }
                        }
                        Some("export_backup") => {
                            let backup = config::export_backup_json(&games, &settings, &timers, &groups);
                            if let Ok(text) = serde_json::to_string_pretty(&backup) {
                                let name = format!("browser-game-launcher-backup-{}.json", timer::now_unix_i64());
                                if let Some(p) = winutil::save_file_dialog(&name, "JSON (*.json)", "*.json") {
                                    let msg = if std::fs::write(&p, text.as_bytes()).is_ok() {
                                        format!("設定・マイゲームのバックアップを保存しました：{}", p.display())
                                    } else {
                                        "⚠️ バックアップを書き込めませんでした（保存先を確かめてください）".to_string()
                                    };
                                    native_host::toast(&msg, None, 6000, msg.starts_with('⚠'));
                                }
                            }
                        }
                        Some("import_backup") => {
                            let raw = v["json"].as_str().unwrap_or("");
                            let ok = serde_json::from_str::<Value>(raw)
                                .ok()
                                .and_then(|val| config::import_backup_json(&dir, &val));
                            if let Some((new_games, new_settings, new_timers, new_groups)) = ok {
                                games = new_games;
                                settings = new_settings;
                                timers = new_timers;
                                groups = new_groups;
                                gpu_runtime_paused = false;
                                // 起動時に一度だけ配っている設定も配り直す（しないと再起動するまで前の設定のまま動く）
                                app_layout::apply_settings_everywhere(&settings, &games);
                                auto_reload_secs = settings.auto_reload_secs;
                                tray.set_always(settings.tray_always);
                                spawn_volume_apply(settings.volume, 0, settings.master_volume_internal);
                                disabled_fkeys.store(settings.disabled_fkeys, Ordering::Relaxed);
                                window.set_always_on_top(settings.always_on_top);
                                window_detach::set_all_always_on_top(settings.always_on_top);
                                winutil::apply_window_opacity_and_passthrough(main_hwnd, settings.win_opacity, click_through);
                                apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                                push_launcher(
                                    &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                    focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                                );
                                sync_display(
                                    &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                    &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                );
                                if menu_open {
                                    push_menu(
                                        &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                        boot_flags, true, None, is_fullscreen, click_through, clip_frames.len(),
                                        crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                        &last_burst_summary, &last_usage, &latest_release,
                                    );
                                }
                                notice = Some(("バックアップから設定・ゲーム一覧・グループを復元しました".into(), Instant::now() + Duration::from_secs(5)));
                            } else {
                                notice = Some(("バックアップ JSON の形式が正しくありません".into(), Instant::now() + Duration::from_secs(5)));
                            }
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("check_update_now") => {
                            let px = proxy.clone();
                            std::thread::spawn(move || {
                                let res = icon_fetch::check_latest_github_release(env!("CARGO_PKG_VERSION"));
                                let _ = px.send_event(UserEvent::UpdateChecked(res));
                            });
                        }
                        Some("open_release_url") => {
                            let target = v["url"]
                                .as_str()
                                .filter(|u| features::updater::is_allowed_release_url(u))
                                .unwrap_or(features::updater::RELEASES_PAGE_URL);
                            winutil::open_url(target);
                        }
                        Some("open_dir") => match v["which"].as_str() {
                            Some("shots") => winutil::open_folder(&shot_dir),
                            Some("clips") => winutil::open_folder(&clip_dir),
                            Some("recordings") => {
                                let (rec_dir, _) = settings.recording.resolve_output_dirs(&dir);
                                winutil::open_folder(&rec_dir);
                            }
                            Some("replays") => {
                                let (_, replay_dir) = settings.recording.resolve_output_dirs(&dir);
                                winutil::open_folder(&replay_dir);
                            }
                            Some("logs") => winutil::open_folder(&log_dir),
                            Some("shaders") => {
                                let d = dir.join("shaders");
                                let _ = std::fs::create_dir_all(&d);
                                winutil::open_folder(&d);
                            }
                            _ => {}
                        },
                        Some("loading_hud_pos") => {
                            if let (Some(x), Some(y)) = (v["x"].as_i64(), v["y"].as_i64()) {
                                let clamped = [x.clamp(-4000, 4000) as i32, y.clamp(-4000, 4000) as i32];
                                settings.loading_hud_pos = Some(clamped);
                                native_host::set_loading_hud_pos(Some(clamped));
                                settings.save(&dir);
                            }
                        }
                        Some("hide_tray") => {
                            menu_open = false;
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, false, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                            hidden_in_tray = true;
                            tray.show();
                            window.set_visible(false);
                            native_host::hide_popups(false);
                            native_host::loading_hud_hide();
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                        }
                        Some("clear_storage") => {
                            settings.clear_storage_next_boot = true;
                            settings.clear_storage_profile = profile_name.clone().unwrap_or_default();
                            settings.save(&dir);
                            native_host::toast("次回起動時にゲームデータキャッシュ（IndexedDB / WebStorage / Cache）を消します。ログインはそのままです。", None, 7000, false);
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        Some("dns_flush") => {
                            let px = proxy.clone();
                            std::thread::spawn(move || {
                                let ok = winutil::flush_dns_cache();
                                let msg = if ok { "🌐 DNS キャッシュをクリアしました" } else { "⚠️ DNS キャッシュをクリアできませんでした" };
                                let _ = px.send_event(UserEvent::Notice(msg.to_string()));
                            });
                        }
                        Some("browser_speed") => {
                            if let Some(b) = v["disable_win_occlusion"].as_bool() { settings.bs_disable_occlusion = b; }
                            if let Some(b) = v["enable_quic"].as_bool() { settings.bs_quic = b; }
                            if let Some(b) = v["enable_zero_copy"].as_bool() { settings.bs_zero_copy = b; }
                            if let Some(n) = v["media_cache_mb"].as_u64() { settings.bs_media_cache_mb = (n as u32).min(4096); }
                            settings.save(&dir);
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        Some("clear_cache") => {
                            settings.clear_cache_next_boot = true;
                            settings.save(&dir);
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                        }
                        Some("clear_saved_auth") => {
                            let target_core = sessions.first().and_then(|s| s.core.as_ref());
                            auth::clear_saved_auth_at(target_core, &auth_path);
                            for s in &mut sessions {
                                s.logged_in_seen = false;
                            }
                            notice = Some((
                                "保存済みログインを消去しました（F5 で読み直すと別アカウントでログインできます）".into(),
                                Instant::now() + Duration::from_secs(6),
                            ));
                            push_menu(
                                &launcher_wv, &sessions, &games, view_mode, focused_sid, &settings, &timers,
                                boot_flags, menu_open, None, is_fullscreen, click_through, clip_frames.len(),
                                crash_count, &last_crash_summary, &discord_rpc, last_cache_mb,
                                &last_burst_summary, &last_usage, &latest_release,
                            );
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("mem_purge") => {
                            last_mem_gc = Instant::now();
                            last_mem_limit_gc = Some(Instant::now());
                            for s in &sessions {
                                if let Some(c) = s.core.as_ref() {
                                    purge_webview_memory(c, true);
                                }
                            }
                            let before_mb = last_usage.as_ref().map(|u| u.private_mb).unwrap_or(0);
                            let px = proxy.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(Duration::from_millis(600));
                                let _ = mem::trim_process_tree_memory();
                                std::thread::sleep(Duration::from_millis(150));
                                let mut sampler = mem::Sampler::new(false);
                                let after_mb = sampler.measure().private_mb;
                                let _ = px.send_event(UserEvent::MemPurged { before_mb, after_mb });
                            });
                            notice = Some((
                                format!("メモリ解放を実行中…（実行前 {before_mb} MB）"),
                                Instant::now() + Duration::from_secs(4),
                            ));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("mem_reload") => {
                            mem_alert_shown = false;
                            last_mem_limit_gc = Some(Instant::now());
                            last_mem_alert = Some(Instant::now());
                            if let Some(sess) = target_sid_for_focus(view_mode, focused_sid, &sessions)
                                .and_then(|id| sessions.iter().find(|s| s.sid == id))
                            {
                                let u_json = last_usage
                                    .as_ref()
                                    .map(|u| json!({ "mb": u.private_mb, "procs": u.processes }))
                                    .unwrap_or(Value::Null);
                                let _ = watch_tx.send(WatchCmd::Reload {
                                    sid: sess.sid,
                                    by: "mem_banner".into(),
                                    usage: u_json,
                                });
                                if let Some(c) = sess.core.as_ref() {
                                    unsafe { let _ = c.Reload(); }
                                }
                                notice = Some(("メモリをリセットするため安全に読み直しました".into(), Instant::now() + Duration::from_secs(4)));
                                refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                            }
                        }
                        Some("copied_defender") => {
                            notice = Some(("Defender 除外コマンドをコピーしました".into(), Instant::now() + Duration::from_secs(4)));
                            refresh_title(&window, &sessions, view_mode, focused_sid, &settings, &last_usage, &session_stalls, &notice);
                        }
                        Some("pc_rescan") => {
                            let (added, updated) = pc_store.rescan_default();
                            pc_store.save(&dir);
                            pc_running = features::pc_games::scan_running_pc_games(&pc_store.games, &pc_running);
                            let (td, _, _) = watch::now_local_hm();
                            native_host::launcher_pc_data(pc_store.to_ui_json(&pc_running, pc_rec_id.as_deref(), pc_upscale_id.as_deref(), &td));
                            native_host::toast(&format!("DMM PC ゲームを再検出しました（新規 {added} 件 / 更新 {updated} 件）"), None, 5000, false);
                            spawn_pc_title_fetch(pc_store.auto_named_targets(), proxy.clone());
                        }
                        Some("steam_rescan") => {
                            let (added, updated) = pc_store.rescan_steam();
                            pc_store.save(&dir);
                            pc_running = features::pc_games::scan_running_pc_games(&pc_store.games, &pc_running);
                            let (td, _, _) = watch::now_local_hm();
                            native_host::launcher_pc_data(pc_store.to_ui_json(&pc_running, pc_rec_id.as_deref(), pc_upscale_id.as_deref(), &td));
                            native_host::toast(&format!("Steam ゲームを再検出しました（新規 {added} 件 / 更新 {updated} 件）"), None, 5000, false);
                        }
                        Some("pc_set_sort") => {
                            pc_store.sort_mode = features::pc_games::norm_pc_sort(v["sort"].as_str().unwrap_or("favorite"));
                            pc_store.save(&dir);
                            let (td, _, _) = watch::now_local_hm();
                            native_host::launcher_pc_data(pc_store.to_ui_json(&pc_running, pc_rec_id.as_deref(), pc_upscale_id.as_deref(), &td));
                        }
                        Some("pc_show_uninstalled") => {
                            pc_store.show_uninstalled = v["value"].as_bool().unwrap_or(!pc_store.show_uninstalled);
                            pc_store.save(&dir);
                            let (td, _, _) = watch::now_local_hm();
                            native_host::launcher_pc_data(pc_store.to_ui_json(&pc_running, pc_rec_id.as_deref(), pc_upscale_id.as_deref(), &td));
                        }
                        Some("pc_fav") => {
                            let gid = v["id"].as_str().unwrap_or("");
                            if let Some(pg) = pc_store.games.iter_mut().find(|g| g.id == gid) {
                                pg.favorite = !pg.favorite;
                                pc_store.save(&dir);
                                let (td, _, _) = watch::now_local_hm();
                                native_host::launcher_pc_data(pc_store.to_ui_json(&pc_running, pc_rec_id.as_deref(), pc_upscale_id.as_deref(), &td));
                            }
                        }
                        Some("pc_launch") => {
                            let gid = v["id"].as_str().unwrap_or("");
                            if let Some(pg) = pc_store.games.iter_mut().find(|g| g.id == gid) {
                                match features::pc_games::launch_game(pg, &pc_store.external) {
                                    Ok(msg) => {
                                        pg.last_played_unix = timer::now_unix_i64();
                                        pc_dirty = true;
                                        pc_store.save(&dir);
                                        native_host::toast(&msg, None, 4500, false);
                                    }
                                    Err(e) => native_host::toast(&e, None, 7000, true),
                                }
                                let (td, _, _) = watch::now_local_hm();
                                native_host::launcher_pc_data(pc_store.to_ui_json(&pc_running, pc_rec_id.as_deref(), pc_upscale_id.as_deref(), &td));
                            }
                        }
                        Some("pc_open_dir") => {
                            let gid = v["id"].as_str().unwrap_or("");
                            if let Some(pg) = pc_store.games.iter().find(|g| g.id == gid) {
                                let p = if !pg.install_dir.is_empty() && Path::new(&pg.install_dir).is_dir() {
                                    Some(PathBuf::from(&pg.install_dir))
                                } else {
                                    Path::new(&pg.exe_path).parent().map(Path::to_path_buf).filter(|d| d.is_dir())
                                };
                                if let Some(d) = p {
                                    winutil::open_folder(&d);
                                } else {
                                    native_host::toast("インストール先フォルダが見つかりません", None, 4000, true);
                                }
                            }
                        }
                        Some("pc_shortcut") => {
                            let gid = v["id"].as_str().unwrap_or("");
                            if let Some(pg) = pc_store.games.iter().find(|g| g.id == gid) {
                                match features::pc_games::create_pc_shortcut(pg) {
                                    Ok(p) => native_host::toast(&format!("デスクトップにショートカットを作成しました：{}", p.file_name().unwrap_or_default().to_string_lossy()), None, 5000, false),
                                    Err(e) => native_host::toast(&e, None, 6000, true),
                                }
                            }
                        }
                        Some("pc_focus") => {
                            let gid = v["id"].as_str().unwrap_or("");
                            if let Some(r) = pc_running.get(gid) {
                                if r.hwnd != 0 {
                                    features::pc_games::focus_window(r.hwnd);
                                } else {
                                    native_host::toast("ゲームウィンドウがまだ見つかりません", None, 3500, true);
                                }
                            }
                        }
                        Some("pc_save_pos") => {
                            let gid = v["id"].as_str().unwrap_or("");
                            if let (Some(r), Some(pg)) = (pc_running.get(gid), pc_store.games.iter_mut().find(|g| g.id == gid)) {
                                if let Some((x, y, w, h)) = features::pc_games::capture_window_rect(r.hwnd) {
                                    pg.win_x = Some(x);
                                    pg.win_y = Some(y);
                                    pg.win_w = Some(w);
                                    pg.win_h = Some(h);
                                    pg.remember_window_pos = true;
                                    let saved_name = pg.name.clone();
                                    pc_store.save(&dir);
                                    native_host::toast(&format!("「{saved_name}」の位置・サイズ（{w}×{h}）を記憶しました"), None, 4500, false);
                                } else {
                                    native_host::toast("最小化中のため位置を取得できませんでした", None, 4000, true);
                                }
                            }
                        }
                        Some("pc_close") => {
                            let gid = v["id"].as_str().unwrap_or("");
                            if let Some(r) = pc_running.get(gid) {
                                if r.hwnd != 0 && features::pc_games::close_window_gracefully(r.hwnd) {
                                    native_host::toast("終了要求（WM_CLOSE）を送信しました", None, 3500, false);
                                } else {
                                    native_host::toast("対象ウィンドウが見つかりません（応答がない場合は「✕ 強制終了」を使用してください）", None, 5000, true);
                                }
                            }
                        }
                        Some("pc_kill") => {
                            let gid = v["id"].as_str().unwrap_or("");
                            if let Some(r) = pc_running.get(gid) {
                                let ok = features::pc_games::terminate_process(r.pid);
                                if pc_upscale_id.as_deref() == Some(gid) {
                                    pc_upscale_id = None;
                                    PC_UPSCALE_HWND.store(0, Ordering::Relaxed);
                                    sync_display(
                                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                                    );
                                }
                                pc_running = features::pc_games::scan_running_pc_games(&pc_store.games, &pc_running);
                                let (td, _, _) = watch::now_local_hm();
                                native_host::launcher_pc_data(pc_store.to_ui_json(&pc_running, pc_rec_id.as_deref(), pc_upscale_id.as_deref(), &td));
                                if ok {
                                    native_host::toast("PC ゲームプロセスを終了しました", None, 3500, false);
                                }
                            }
                        }
                        Some("pc_toggle_rec") => {
                            let gid = v["id"].as_str().unwrap_or("").to_string();
                            let st = recorder.ui_state();
                            if st.is_recording {
                                recorder.stop_recording();
                                pc_rec_id = None;
                                native_host::toast("録画を停止して保存しています…", None, 4000, false);
                            } else if let (Some(r), Some(pg)) = (pc_running.get(&gid), pc_store.games.iter().find(|g| g.id == gid)) {
                                if r.hwnd == 0 {
                                    native_host::toast("録画対象のウィンドウがまだ見つかりません", None, 4000, true);
                                } else {
                                    let tgt = recorder::CaptureTarget {
                                        sid: None,
                                        game_id: pg.id.clone(),
                                        hwnd: r.hwnd,
                                        target_pid: r.pid,
                                        client_sub_rect: None,
                                        bottom_inset_px: 0,
                                        use_upscaler_tap: pc_upscale_id.as_deref() == Some(gid.as_str()),
                                    };
                                    pc_rec_id = Some(gid.clone());
                                    REC_FULL_INSET.store(-1, Ordering::Relaxed);
                                    features::privacy::set_recording_masks(None, Vec::new());
                                    recorder.start_recording(tgt, memory_opt::recording_cfg_for(&settings.recording, &settings.memory_opt, 0, false, None));
                                    native_host::toast(&format!("● PC 版「{}」の録画を開始しました", pg.name), None, 4000, false);
                                }
                            }
                            let (td, _, _) = watch::now_local_hm();
                            native_host::launcher_pc_data(pc_store.to_ui_json(&pc_running, pc_rec_id.as_deref(), pc_upscale_id.as_deref(), &td));
                        }
                        Some("pc_toggle_upscale") => {
                            let gid = v["id"].as_str().unwrap_or("").to_string();
                            if pc_upscale_id.as_deref() == Some(gid.as_str()) {
                                pc_upscale_id = None;
                                PC_UPSCALE_HWND.store(0, Ordering::Relaxed);
                                native_host::toast("PC ゲームの GPU 超解像オーバーレイを OFF にしました", None, 3500, false);
                            } else if let Some(r) = pc_running.get(&gid) {
                                if r.hwnd == 0 {
                                    native_host::toast("対象ゲームのウィンドウがまだ見つかりません", None, 4000, true);
                                } else {
                                    gpu_runtime_paused = false;
                                    pc_upscale_id = Some(gid.clone());
                                    PC_UPSCALE_HWND.store(r.hwnd, Ordering::Relaxed);
                                    features::pc_games::focus_window(r.hwnd);
                                    native_host::toast("PC ゲームへ GPU 超解像オーバーレイを適用しました", None, 4000, false);
                                }
                            }
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                            let (td, _, _) = watch::now_local_hm();
                            native_host::launcher_pc_data(pc_store.to_ui_json(&pc_running, pc_rec_id.as_deref(), pc_upscale_id.as_deref(), &td));
                        }
                        Some("pc_save_game") => {
                            let is_new = v["is_new"].as_bool() == Some(true);
                            let gid = v["id"].as_str().unwrap_or("").trim().to_string();
                            let name = v["name"].as_str().unwrap_or("").trim().to_string();
                            let exe_path = v["exe_path"].as_str().unwrap_or("").trim().to_string();
                            let launch_mode = features::pc_games::norm_launch_mode(v["launch_mode"].as_str().unwrap_or("direct"));
                            let launch_args = v["launch_args"].as_str().unwrap_or("").to_string();
                            let external_args = v["external_args"].as_str().unwrap_or("").to_string();
                            let run_as_admin = v["run_as_admin"].as_bool().unwrap_or(false);
                            let priority_boost = v["priority_boost"].as_bool().unwrap_or(false);
                            let remember_window_pos = v["remember_window_pos"].as_bool().unwrap_or(true);
                            let tags = v["tags"].as_str().unwrap_or("").trim().to_string();
                            let memo = v["memo"].as_str().unwrap_or("").trim().to_string();
                            if is_new {
                                let clean_id = if gid.is_empty() {
                                    format!("custom_{}", timer::now_unix_i64())
                                } else if features::pc_games::is_safe_product_id(&gid) {
                                    gid
                                } else {
                                    native_host::toast("ゲームID は半角英数字・_・- のみ使えます", None, 5000, true);
                                    return;
                                };
                                if pc_store.games.iter().any(|g| g.id.eq_ignore_ascii_case(&clean_id)) {
                                    native_host::toast("同じゲームID が既に登録されています", None, 5000, true);
                                } else {
                                    let inst_dir = Path::new(&exe_path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                                    let installed = !exe_path.is_empty() && Path::new(&exe_path).is_file();
                                    let mut ng = features::pc_games::PcGame::new_detected(clean_id, "CUSTOM".into(), inst_dir, exe_path, String::new(), installed);
                                    if !name.is_empty() { ng.name = name; }
                                    ng.launch_mode = launch_mode;
                                    ng.launch_args = launch_args;
                                    ng.external_args = external_args;
                                    ng.run_as_admin = run_as_admin;
                                    ng.priority_boost = priority_boost;
                                    ng.remember_window_pos = remember_window_pos;
                                    ng.tags = tags;
                                    ng.memo = memo;
                                    pc_store.games.push(ng);
                                    pc_store.save(&dir);
                                    native_host::toast("PC ゲームを追加しました", None, 4000, false);
                                }
                            } else if let Some(pg) = pc_store.games.iter_mut().find(|g| g.id == gid) {
                                if !name.is_empty() { pg.name = name; }
                                pg.exe_path = exe_path;
                                if pg.install_dir.is_empty() && !pg.exe_path.is_empty() {
                                    pg.install_dir = Path::new(&pg.exe_path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                                }
                                pg.installed = (!pg.exe_path.is_empty() && Path::new(&pg.exe_path).is_file())
                                    || (!pg.install_dir.is_empty() && Path::new(&pg.install_dir).is_dir());
                                pg.launch_mode = launch_mode;
                                pg.launch_args = launch_args;
                                pg.external_args = external_args;
                                pg.run_as_admin = run_as_admin;
                                pg.priority_boost = priority_boost;
                                pg.remember_window_pos = remember_window_pos;
                                pg.tags = tags;
                                pg.memo = memo;
                                let saved_name = pg.name.clone();
                                pc_store.save(&dir);
                                native_host::toast(&format!("「{saved_name}」の設定を保存しました"), None, 4000, false);
                            }
                            let (td, _, _) = watch::now_local_hm();
                            native_host::launcher_pc_data(pc_store.to_ui_json(&pc_running, pc_rec_id.as_deref(), pc_upscale_id.as_deref(), &td));
                        }
                        Some("pc_delete_game") => {
                            let gid = v["id"].as_str().unwrap_or("");
                            pc_store.remove_game(gid);
                            pc_store.save(&dir);
                            let (td, _, _) = watch::now_local_hm();
                            native_host::launcher_pc_data(pc_store.to_ui_json(&pc_running, pc_rec_id.as_deref(), pc_upscale_id.as_deref(), &td));
                            native_host::toast("PC ゲームを一覧から削除しました", None, 3500, false);
                        }
                        Some("pc_group_launch") => {
                            let gname = v["name"].as_str().unwrap_or("");
                            if let Some(gr) = pc_store.groups.iter().find(|g| g.name == gname).cloned() {
                                let targets: Vec<features::pc_games::PcGame> = gr
                                    .ids
                                    .iter()
                                    .filter_map(|id| pc_store.games.iter().find(|g| g.id == *id).cloned())
                                    .collect();
                                if targets.is_empty() {
                                    native_host::toast("グループ内に対象ゲームがありません", None, 4000, true);
                                } else {
                                    let ext = pc_store.external.clone();
                                    let delay_ms = gr.delay_ms;
                                    let n = targets.len();
                                    std::thread::spawn(move || {
                                        for (idx, pg) in targets.iter().enumerate() {
                                            let _ = features::pc_games::launch_game(pg, &ext);
                                            if idx + 1 < targets.len() {
                                                std::thread::sleep(Duration::from_millis(delay_ms as u64));
                                            }
                                        }
                                    });
                                    native_host::toast(&format!("📁 グループ「{}」（{} 本）を順次起動しています…", gr.name, n), None, 5000, false);
                                }
                            }
                        }
                        Some("pc_group_save") => {
                            let orig = v["orig_name"].as_str().unwrap_or("").trim();
                            let name = v["name"].as_str().unwrap_or("").trim().to_string();
                            let delay_ms = v["delay_ms"].as_u64().unwrap_or(2000).clamp(500, 15_000) as u32;
                            let ids: Vec<String> = v["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                            if !name.is_empty() && !ids.is_empty() {
                                pc_store.groups.retain(|g| g.name != orig && g.name != name);
                                pc_store.groups.push(features::pc_games::PcGroup { name, ids, delay_ms });
                                pc_store.save(&dir);
                                let (td, _, _) = watch::now_local_hm();
                                native_host::launcher_pc_data(pc_store.to_ui_json(&pc_running, pc_rec_id.as_deref(), pc_upscale_id.as_deref(), &td));
                                native_host::toast("PC 起動グループを保存しました", None, 3500, false);
                            }
                        }
                        Some("pc_group_delete") => {
                            let name = v["name"].as_str().unwrap_or("");
                            pc_store.groups.retain(|g| g.name != name);
                            pc_store.save(&dir);
                            let (td, _, _) = watch::now_local_hm();
                            native_host::launcher_pc_data(pc_store.to_ui_json(&pc_running, pc_rec_id.as_deref(), pc_upscale_id.as_deref(), &td));
                        }
                        Some("pc_pick_exe") => {
                            let px = proxy.clone();
                            std::thread::spawn(move || {
                                if let Some(p) = winutil::pick_file_dialog("実行ファイル (*.exe)", "*.exe") {
                                    let _ = px.send_event(UserEvent::BrowsePicked { kind: "pc_exe", path: p });
                                }
                            });
                        }
                        Some("pc_pick_ext_exe") => {
                            let px = proxy.clone();
                            std::thread::spawn(move || {
                                if let Some(p) = winutil::pick_file_dialog("ランチャー実行ファイル (*.exe)", "*.exe") {
                                    let _ = px.send_event(UserEvent::BrowsePicked { kind: "pc_ext_exe", path: p });
                                }
                            });
                        }
                        Some("pc_save_ext") => {
                            pc_store.external.exe_path = v["exe_path"].as_str().unwrap_or("").trim().to_string();
                            let tpl = v["args_template"].as_str().unwrap_or("").trim();
                            pc_store.external.args_template = if tpl.is_empty() { "{product_id}".into() } else { tpl.to_string() };
                            pc_store.save(&dir);
                            let (td, _, _) = watch::now_local_hm();
                            native_host::launcher_pc_data(pc_store.to_ui_json(&pc_running, pc_rec_id.as_deref(), pc_upscale_id.as_deref(), &td));
                            native_host::toast("外部ランチャー連携設定を保存しました", None, 4000, false);
                        }
                        _ => {}
                    }
                }
            },
            Event::WindowEvent { window_id, event, .. } if window_id != window.id() => {
                // v0.8 分離ウィンドウ（独立タブ窓）
                let Some(wid) = window_detach::win_by_window_id(window_id) else { return };
                match event {
                    WindowEvent::CloseRequested => {
                        if let Some(info) = window_detach::info(wid) {
                            if let (Some(b), Some(s)) = (
                                window_detach::outer_bounds(wid),
                                sessions.iter().find(|s| s.sid == info.active),
                            ) {
                                if settings.window_detach.remember_detached_bounds && !info.fullscreen && !info.minimized {
                                    settings.window_detach.last_bounds.insert(s.key(), b);
                                    settings.save(&dir);
                                }
                            }
                            let close_games = settings.window_detach.on_close_detached == "close_game";
                            for sid in info.tabs {
                                let body = if close_games {
                                    json!({ "t": "launcher_close_session", "sid": sid })
                                } else {
                                    json!({ "t": "detach_move", "sid": sid, "target": "main" })
                                };
                                let _ = proxy.send_event(UserEvent::Ipc { from: WebViewId::Launcher, body: body.to_string() });
                            }
                        }
                    }
                    WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                        layout_detached_windows(&sessions, &settings);
                        refresh_loading_hud(main_hwnd, view_mode, &sessions, &session_loads, &settings, boss_hidden || hidden_in_tray);
                        sync_display(
                            &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                            &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                        );
                    }
                    WindowEvent::Moved(_) => {
                        native_host::loading_hud_reposition();
                    }
                    WindowEvent::Focused(f) => {
                        is_focused = f;
                        // 全画面のアプリから戻ったら、見回りを待たずにすぐ元の速さへ戻す（待つと最大 4 秒ほど 15fps のまま）
                        let released = f && yield_state.release();
                        if released {
                            features::idle::set_yield(false, false);
                            let _ = watch_tx.send(WatchCmd::Write("fs_yield", json!({ "on": false, "by": "focus" })));
                            memory_opt::end_soft_eco(&sessions, window.inner_size());
                        }
                        if f {
                            window_detach::mark_foreground(wid);
                            refresh_loading_hud(main_hwnd, view_mode, &sessions, &session_loads, &settings, boss_hidden || hidden_in_tray);
                        }
                        apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                        if released || (f && settings.gpu_follow_detached) {
                            sync_display(
                                &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                                &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                            );
                        }
                    }
                    _ => {}
                }
            }
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::Resized(PhysicalSize { width, height }) => {
                    if width == 0 && height == 0 {
                        if settings.minimize_to_tray {
                            hidden_in_tray = true;
                            tray.show();
                            window.set_visible(false);
                        }
                        native_host::loading_hud_hide();
                        if !recorder.ui_state().is_recording && recorder.ui_state().replay_active {
                            recorder.set_paused(true);
                        }
                    }
                    if width > 0 && height > 0 {
                        if !boss_hidden && view_mode != ViewMode::Launcher && recorder.ui_state().replay_paused {
                            recorder.set_paused(false);
                        }
                        layout_views(
                            &window, &launcher_host, &launcher_wv, &sessions, &settings,
                            view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                        );
                        refresh_loading_hud(main_hwnd, view_mode, &sessions, &session_loads, &settings, boss_hidden || hidden_in_tray);
                        if view_mode == ViewMode::MultiView {
                            push_launcher(
                                &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                                focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                            );
                        }
                    }
                    sync_display(
                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                    );
                }
                WindowEvent::ScaleFactorChanged { .. } => {
                    layout_views(
                        &window, &launcher_host, &launcher_wv, &sessions, &settings,
                        view_mode, spotlight_sid, menu_open, help_open, is_fullscreen,
                    );
                    refresh_loading_hud(main_hwnd, view_mode, &sessions, &session_loads, &settings, boss_hidden || hidden_in_tray);
                    if view_mode == ViewMode::MultiView {
                        push_launcher(
                            &window, &launcher_wv, &games, &groups, &sessions, &settings, view_mode,
                            focused_sid, spotlight_sid, is_fullscreen, &session_stalls, &latest_release,
                        );
                    }
                    sync_display(
                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                    );
                }
                WindowEvent::Moved(_) => {
                    native_host::loading_hud_reposition();
                }
                WindowEvent::Focused(f) => {
                    is_focused = f;
                    // 隠している間に exe をもう一度起動すると、別のプロセスが窓だけを前へ出す。
                    // 隠した扱いのまま（消音・超解像の停止など）にならないよう、トレイから出したときと同じ後始末をする
                    if f && (boss_hidden || hidden_in_tray) && window.is_visible() {
                        let _ = proxy.send_event(UserEvent::Tray(winutil::TrayAction::Show));
                    }
                    // 全画面のアプリから戻ったら、見回りを待たずにすぐ元の速さへ戻す（待つと最大 4 秒ほど 15fps のまま）
                    if f && yield_state.release() {
                        features::idle::set_yield(false, false);
                        let _ = watch_tx.send(WatchCmd::Write("fs_yield", json!({ "on": false, "by": "focus" })));
                        memory_opt::end_soft_eco(&sessions, window.inner_size());
                    }
                    if f {
                        window_detach::clear_foreground();
                        refresh_loading_hud(main_hwnd, view_mode, &sessions, &session_loads, &settings, boss_hidden || hidden_in_tray);
                    }
                    apply_effective_mute(&sessions, &settings, is_focused, boss_hidden, view_mode, focused_sid);
                    sync_display(
                        &window, &launcher_wv, &sessions, view_mode, focused_sid, spotlight_sid,
                        &upscaler, &settings, menu_open, help_open, is_fullscreen, hidden_in_tray, is_focused, gpu_runtime_paused,
                    );
                }
                WindowEvent::CloseRequested => {
                    // v1.1.1 すぐ終わったように見せる：位置を読んでから全部の窓を隠し、保存は最小限、最後に 0.5 秒で打ち切る
                    let close_t0 = Instant::now();
                    let was_max = window.is_maximized();
                    let was_min = window.is_minimized();
                    let pos_now = window.outer_position().ok();
                    let size_now = window.inner_size().to_logical::<f64>(window.scale_factor());
                    window.set_visible(false);
                    winutil::hide_all_tops();
                    native_ui::overlay::set_memo(main_hwnd, "", false);
                    upscaler.shutdown();
                    if !is_child_window && !sessions.is_empty() {
                        let last_ws = build_workspace("last_session", &window, is_fullscreen, view_mode, &settings, &sessions);
                        features::workspace::save_last_session(&dir, &last_ws);
                    }
                    {
                        let phys = window.inner_size();
                        for s in sessions.iter_mut().filter(|s| s.detached_win.is_some()) {
                            let _ = window_detach::reparent::move_session(s, main_hwnd, phys.width, phys.height);
                            window_detach::remove_tab(s.sid);
                            s.detached_win = None;
                        }
                        window_detach::prune_empty();
                    }
                    if click_through {
                        winutil::apply_window_opacity_and_passthrough(main_hwnd, settings.win_opacity, false);
                    }
                    if playtime_dirty {
                        config::save_games(&dir, &games);
                    }
                    if pc_dirty {
                        pc_store.save(&dir);
                    }
                    play_stats.save_if_dirty(&dir);
                    if is_child_window {
                        if let Some(stem) = child_stem.as_deref() {
                            winutil::clear_child_hwnd(&dir, stem);
                        }
                        if !is_fullscreen && !was_max && !was_min {
                            if let Some(sess) = sessions.first().and_then(|s| s.entry.as_ref()) {
                                if let Some(saved) = games.iter_mut().find(|g| g.id == sess.id && g.host == sess.host) {
                                    if let Some(pos) = pos_now {
                                        saved.child_x = Some(pos.x);
                                        saved.child_y = Some(pos.y);
                                    }
                                    saved.child_w = Some(size_now.width.round() as u32);
                                    saved.child_h = Some(size_now.height.round() as u32);
                                    config::save_games(&dir, &games);
                                }
                            }
                        }
                    } else if !is_fullscreen {
                        settings.win_maximized = was_max;
                        if !was_max && !was_min {
                            if let Some(pos) = pos_now {
                                settings.win_x = Some(pos.x);
                                settings.win_y = Some(pos.y);
                            }
                            settings.win_w = Some(size_now.width.round() as u32);
                            settings.win_h = Some(size_now.height.round() as u32);
                        }
                        settings.save(&dir);
                    }
                    let u_json = last_usage
                        .as_ref()
                        .map(|u| json!({ "mb": u.private_mb, "procs": u.processes }))
                        .unwrap_or(Value::Null);
                    let mut u_json = u_json;
                    if let Some(o) = u_json.as_object_mut() {
                        o.insert("close_ms".into(), json!(close_t0.elapsed().as_millis() as u64));
                    }
                    let _ = watch_tx.send(WatchCmd::Exit(u_json));
                    for (_, r) in solo_recs.values_mut() {
                        r.stop_and_finalize(Duration::from_secs(3));
                    }
                    recorder.stop_and_finalize(Duration::from_secs(3));
                    tray.shutdown();
                    discord_rpc.shutdown();
                    if let Some(b) = native_host::side_panel_bounds() {
                        if settings.kit.panel_bounds != Some(b) {
                            settings.kit.panel_bounds = Some(b);
                            settings.save(&dir);
                        }
                    }
                    bg_worker::flush(Duration::from_millis(1500));
                    winutil::exit_after(500);
                    native_ui::shutdown();
                    bench_log::flush();
                    *control_flow = ControlFlow::Exit;
                }
                _ => {}
            },
            _ => {}
        }
    });
}

#[cfg(test)]
mod step2_tests {
    use super::*;

    #[test]
    fn spotlight_swap_reorders_sessions() {
        let mut order = vec![10usize, 20, 30];
        assert!(swap_spotlight_in_order(&mut order, 0, 2));
        assert_eq!(order, vec![30, 20, 10]);
        assert!(!swap_spotlight_in_order(&mut order, 1, 1));
        assert!(!swap_spotlight_in_order(&mut order, 0, 9));
    }
}
