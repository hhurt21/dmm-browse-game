//! ゲーム窓の並べ方・大きさ・分離ウィンドウ・ビューの切り替え（main.rs から移したもの。中身は変えていない）

#[allow(unused_imports)]
use crate::ssort::SSort;
#[allow(unused_imports)]
use super::*;

pub(crate) fn fit_zoom_area(avail_w: f64, avail_h: f64, integer_scale: bool, game_w: f64, game_h: f64) -> f64 {
    let z = (avail_w.max(120.0) / game_w.max(1.0))
        .min(avail_h.max(100.0) / game_h.max(1.0))
        .clamp(0.15, 4.0);
    if integer_scale && z >= 1.0 {
        z.floor().max(1.0)
    } else {
        z
    }
}

pub(crate) fn fit_zoom(window: &Window, game_only: bool, integer_scale: bool, bar_h: f64, game_w: f64, game_h: f64) -> f64 {
    if !game_only {
        return 1.0;
    }
    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    let avail_h = (size.height - bar_h).max(160.0);
    fit_zoom_area(size.width, avail_h, integer_scale, game_w, game_h)
}

pub(crate) fn max_game_work_area(window: &Window, bar_h: f64) -> Option<(u32, u32)> {
    let hwnd = window.hwnd();
    let dpi = window.scale_factor().max(0.5);
    let (ww, wh) = winutil::monitor_work_area_logical(hwnd, dpi)?;
    let max_w = ww.saturating_sub(24).max(640);
    let max_h = wh.saturating_sub(bar_h.round() as u32 + 44).max(360);
    Some((max_w, max_h))
}

pub(crate) fn apply_optimal_window_size(
    window: &Window,
    gw: u32,
    gh: u32,
    settings: &config::Settings,
    is_fullscreen: bool,
) -> Option<(u32, u32)> {
    if is_fullscreen || window.is_maximized() || window.is_minimized() {
        return None;
    }
    let bh = bar_height(settings.show_keybar);
    let work = max_game_work_area(window, bh);
    let (ow, oh) = config::optimal_game_resolution(gw, gh, &settings.res_target, work);
    window.set_inner_size(LogicalSize::new(ow as f64, oh as f64 + bh));
    Some((ow, oh))
}

pub(crate) fn gpu_capture_zoom(window: &Window, bar_h: f64, game_w: f64, game_h: f64) -> f64 {
    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    let avail_h = (size.height - bar_h).max(160.0);
    (size.width / game_w.max(1.0)).min(avail_h / game_h.max(1.0)).clamp(0.25, 1.0)
}

pub(crate) fn game_origin(
    window: &Window,
    game_only: bool,
    integer_scale: bool,
    gpu_capture: bool,
    bar_h: f64,
    game_w: f64,
    game_h: f64,
) -> (f64, f64) {
    if gpu_capture {
        return (0.0, 0.0);
    }
    let z = fit_zoom(window, game_only, integer_scale, bar_h, game_w, game_h);
    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    let avail_h = if game_only {
        (size.height - bar_h).max(160.0)
    } else {
        size.height
    };
    (((size.width / z) - game_w).max(0.0) / 2.0, ((avail_h / z) - game_h).max(0.0) / 2.0)
}

/// 撮影・GIF クリップで切り抜く範囲（ページの点）
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShotArea {
    pub origin: (f64, f64),
    pub css_w: f64,
    pub css_h: f64,
    pub crop: bool,
}

/// `w`×`h`（うちゲームの置き場の高さ `avail`）の画面の中のゲームの位置
fn centered_shot_area(w: f64, h: f64, avail: f64, z: f64, gw: f64, gh: f64, crop: bool) -> ShotArea {
    let z = z.max(0.1);
    ShotArea {
        origin: (((w / z) - gw).max(0.0) / 2.0, ((avail / z) - gh).max(0.0) / 2.0),
        css_w: w / z,
        css_h: h / z,
        crop,
    }
}

/// 今見えている置き方（分離ウィンドウ・全体管理ビュー・単体表示）での、このゲームの撮影範囲。
/// 全体管理ビューでタイルが無いとき（まだ並べていない）は None
pub(crate) fn shot_area(
    window: &Window,
    sessions: &[Session],
    settings: &config::Settings,
    vm: ViewMode,
    spotlight: Option<usize>,
    is_fullscreen: bool,
    s: &Session,
) -> Option<ShotArea> {
    let bh = bar_height(settings.show_keybar);
    let eff_int = settings.effective_integer_scale(s.entry.as_ref());
    let (gw, gh) = (s.cur_w.max(320) as f64, s.cur_h.max(240) as f64);
    let crop = s.on_game_host && s.game_only;
    if let Some(info) = s.detached_win.and_then(window_detach::info) {
        let lw = info.inner.width as f64 / info.dpi.max(0.5);
        let lh = info.inner.height as f64 / info.dpi.max(0.5);
        let avail = (lh - bh).max(160.0);
        let z = if crop { fit_zoom_area(lw, avail, eff_int, gw, gh) } else { 1.0 };
        return Some(centered_shot_area(lw, lh, avail, z, gw, gh, crop));
    }
    if vm == ViewMode::MultiView {
        let tiles = compute_tiles(window, sessions, settings, spotlight, is_fullscreen);
        let t = tiles.iter().find(|x| x.sid == s.sid)?;
        let (w, h) = (t.w as f64, t.game_h() as f64);
        let z = if crop { fit_zoom_area(w, h, eff_int, gw, gh) } else { 1.0 };
        return Some(centered_shot_area(w, h, h, z, gw, gh, crop));
    }
    let sz = window.inner_size().to_logical::<f64>(window.scale_factor());
    if crop && settings.stretch_fill && !eff_int {
        let sy = ((sz.height - bh).max(160.0) / gh.max(1.0)).clamp(0.4, 4.0);
        return Some(ShotArea { origin: (0.0, 0.0), css_w: gw, css_h: (sz.height / sy).max(gh), crop: true });
    }
    let z = if s.on_game_host { fit_zoom(window, s.game_only, eff_int, bh, gw, gh) } else { 1.0 }.max(0.1);
    let origin = game_origin(window, s.game_only, eff_int, false, bh, gw, gh);
    Some(ShotArea { origin, css_w: sz.width / z, css_h: sz.height / z, crop })
}

/// 設定のうち、ほかの部品が自分で覚えているもの（起動時と、バックアップの復元のときに配る）
pub(crate) fn apply_settings_everywhere(settings: &config::Settings, games: &[config::GameEntry]) {
    adblock::set_dmm_block(settings.strip_outer_iframes);
    shots::SHOT_BY_GAME.store(settings.shot_by_game, Ordering::Relaxed);
    window_detach::snap::set_enabled(settings.snap_detached);
    features::fast_cors::set_enabled(settings.any_fast_cors(games));
    features::hotkeys::set_active(&settings.hotkeys);
    features::padmap::set_active(&settings.padmap);
    sidekit::apply_cfg(&settings.kit);
    native_host::set_loading_hud_pos(settings.loading_hud_pos);
}

/// 並んでいるゲームを順に回るときの次のゲーム。今のゲームが並びに無いときは先頭から
pub(crate) fn cycle_sid(sids: &[usize], cur: Option<usize>, forward: bool) -> Option<usize> {
    let n = sids.len();
    if n == 0 {
        return None;
    }
    let next = match cur.and_then(|c| sids.iter().position(|s| *s == c)) {
        Some(i) if forward => (i + 1) % n,
        Some(i) => (i + n - 1) % n,
        None if forward => 0,
        None => n - 1,
    };
    Some(sids[next])
}

/// ゲームを閉じる・開き直すとき、どの録画を止めるか（本体の録画・リプレイを止めるか）。
/// ほかのゲームの録画と、ほかのゲームが残る全画面録画は続ける
fn main_recorder_uses(st: &recorder::RecorderUiState, sid: usize, others: bool) -> bool {
    match st.target_sid {
        Some(t) => t == sid && (st.is_recording || st.replay_active),
        None => st.is_recording && !others,
    }
}

/// このゲームを録っている録画だけを止めて保存する（個別録画も）。`others`＝ほかに動いているゲームがあるか
pub(crate) fn stop_recorders_of(
    recorder: &recorder::RecordingController,
    solo: &HashMap<usize, (Instant, recorder::RecordingController)>,
    sid: usize,
    others: bool,
    clear_replay: bool,
) {
    if let Some((_, r)) = solo.get(&sid) {
        r.stop_recording();
    }
    if main_recorder_uses(&recorder.ui_state(), sid, others) {
        recorder.stop_recording();
        recorder.stop_replay(clear_replay);
    }
}

/// 窓の × を押したのと同じ終わり方を頼む（隠れている窓にも届く）
pub(crate) fn request_close(main_hwnd: isize) {
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(windows::Win32::Foundation::HWND(main_hwnd as *mut _)),
            windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        );
    }
}

/// ボスキーで隠していた状態を、ボスキー以外（トレイ・タイマー・exe をもう一度起動）から解くときの後始末。
/// 分離ウィンドウを戻し、止めていたリプレイ待機を再開する（しないと窓が消えたまま・待機が止まったままになる）
pub(crate) fn end_boss_hide(was_hidden: bool, recorder: &recorder::RecordingController, vm: ViewMode) {
    if !was_hidden {
        return;
    }
    window_detach::set_all_visible(true);
    if vm != ViewMode::Launcher {
        recorder.set_paused(false);
    }
}

pub(crate) fn compute_tiles(
    window: &Window,
    sessions: &[Session],
    settings: &config::Settings,
    spotlight: Option<usize>,
    is_fullscreen: bool,
) -> Vec<TileRect> {
    let dpi = window.scale_factor().max(0.5);
    let phys = window.inner_size();
    let lw = (phys.width as f64 / dpi).round().max(320.0) as u32;
    let lh = (phys.height as f64 / dpi).round().max(240.0) as u32;
    let top_h = if is_fullscreen { session::MV_TOP_H_FULL } else { session::MV_TOP_H };
    let bh = if is_fullscreen { 0 } else { bar_height(settings.show_keybar).round() as u32 };
    // 分離ウィンドウへ移したゲームは全体管理ビューに並べない
    let sids: Vec<usize> = sessions.iter().filter(|s| s.detached_win.is_none()).map(|s| s.sid).collect();
    calc_multiview_tiles(lw, lh, top_h, bh, &sids, MultiViewLayout::parse(&settings.mv_layout), spotlight)
}

/// 目隠し（#3）の範囲を、起動中の全部のゲームの録画へ写す（録画は sid ごとに自分の分だけを読む）
pub(crate) fn sync_privacy_masks(sessions: &[Session], settings: &config::Settings) {
    for s in sessions {
        features::privacy::set_recording_masks(Some(s.sid), features::privacy::masks_for(&settings.v08.privacy_masks, &s.key()));
    }
}

/// ゲーム画面に対する割合の範囲を、`area`（x, y, 幅, 高さ）に置いたときの、録る範囲（cw×ch）に対する割合へ直す。はみ出した分は切る
pub(crate) fn place_masks(masks: &[[f32; 4]], area: (f64, f64, f64, f64), cw: f64, ch: f64) -> Vec<[f32; 4]> {
    let (x, y, w, h) = area;
    let fx = |v: f32| (((x + v as f64 * w) / cw.max(1.0)).clamp(0.0, 1.0)) as f32;
    let fy = |v: f32| (((y + v as f64 * h) / ch.max(1.0)).clamp(0.0, 1.0)) as f32;
    masks.iter().map(|m| [fx(m[0]), fy(m[1]), fx(m[2]), fy(m[3])]).filter(|r| r[2] > r[0] && r[3] > r[1]).collect()
}

/// 1 本の録画に掛けられる数（8）に収まるまで、まとめても広がりが小さい 2 つを 1 つにする。隠し漏れは出さない
pub(crate) fn merge_masks(mut rects: Vec<[f32; 4]>, max: usize) -> Vec<[f32; 4]> {
    let area = |r: &[f32; 4]| (r[2] - r[0]) * (r[3] - r[1]);
    while rects.len() > max.max(1) {
        let mut best = (f32::MAX, 0, 1, rects[0]);
        for i in 0..rects.len() {
            for j in i + 1..rects.len() {
                let (a, b) = (rects[i], rects[j]);
                let u = [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
                let grow = area(&u) - area(&a) - area(&b);
                if grow < best.0 {
                    best = (grow, i, j, u);
                }
            }
        }
        rects.remove(best.2);
        rects[best.1] = best.3;
    }
    rects
}

/// 全画面録画（メイン窓まるごと）に掛ける目隠し。今見えているゲームの範囲を、窓の中の位置へ写す。
/// `inset_px`：録るときに切り落とす下のキーバーの高さ（物理 px）。`spot_gpu`：超解像中のスポットライトのゲーム
#[allow(clippy::too_many_arguments)]
pub(crate) fn full_window_masks(
    window: &Window,
    sessions: &[Session],
    settings: &config::Settings,
    vm: ViewMode,
    tiles: &[TileRect],
    single_gpu: bool,
    spot_gpu: Option<usize>,
    inset_px: i32,
) -> Vec<[f32; 4]> {
    if settings.v08.privacy_masks.is_empty() {
        return Vec::new();
    }
    let dpi = window.scale_factor().max(0.5);
    let phys = window.inner_size();
    let cw = phys.width as f64 / dpi;
    let ch = (phys.height as f64 - inset_px as f64) / dpi;
    let mut out = Vec::new();
    for s in sessions.iter().filter(|s| s.detached_win.is_none()) {
        let masks = features::privacy::masks_for(&settings.v08.privacy_masks, &s.key());
        if masks.is_empty() {
            continue;
        }
        // ゲームを置ける枠（x, y, 幅, 高さ）と、左上に寄せて描くか（超解像中）
        let (bx, by, bw, bh, gpu) = match vm {
            ViewMode::Single(id) if id == s.sid => (0.0, 0.0, cw, (phys.height as f64 / dpi - bar_height(settings.show_keybar)).max(160.0), single_gpu),
            ViewMode::MultiView => match tiles.iter().find(|t| t.sid == s.sid) {
                Some(t) => (t.x as f64, t.game_y() as f64, t.w as f64, t.game_h() as f64, spot_gpu == Some(s.sid)),
                None => continue,
            },
            _ => continue,
        };
        let entry = s.entry.as_ref();
        let game_only = s.on_game_host && s.game_only && entry.map(|g| g.is_dmm()).unwrap_or(true);
        let area = if !game_only {
            (bx, by, bw, bh)
        } else {
            let (gw, gh) = (s.cur_w.max(320) as f64, s.cur_h.max(240) as f64);
            let eff_int = settings.effective_integer_scale(entry);
            let single = vm != ViewMode::MultiView;
            let (sx, sy) = if single && gpu {
                let z = gpu_capture_zoom(window, bar_height(settings.show_keybar), gw, gh);
                (z, z)
            } else if single && settings.stretch_fill && !eff_int {
                ((bw / gw).clamp(0.4, 4.0), (bh / gh).clamp(0.4, 4.0))
            } else {
                let z = fit_zoom_area(bw, bh, eff_int, gw, gh);
                (z, z)
            };
            let (dw, dh) = (gw * sx, gh * sy);
            if gpu {
                (bx, by, dw, dh)
            } else {
                (bx + (bw - dw) / 2.0, by + (bh - dh) / 2.0, dw, dh)
            }
        };
        out.extend(place_masks(&masks, area, cw, ch));
    }
    merge_masks(out, features::privacy::MAX_MASKS_PER_GAME)
}

pub(crate) fn apply_mv_tile_order(sessions: &mut [Session], order: &[String]) {
    if order.is_empty() || sessions.len() < 2 {
        return;
    }
    sessions.ssort_by_key(|s| {
        let k = s.key();
        order.iter().position(|x| x == &k).unwrap_or(usize::MAX)
    });
}

pub(crate) fn swap_spotlight_in_order<T>(items: &mut [T], cur_spot_idx: usize, target_idx: usize) -> bool {
    if cur_spot_idx < items.len() && target_idx < items.len() && cur_spot_idx != target_idx {
        items.swap(cur_spot_idx, target_idx);
        return true;
    }
    false
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_workspace(
    name: &str,
    window: &Window,
    is_fullscreen: bool,
    view_mode: ViewMode,
    settings: &config::Settings,
    sessions: &[Session],
) -> features::workspace::Workspace {
    let key_of = |sid: usize| sessions.iter().find(|s| s.sid == sid).map(|s| s.key());
    let main_bounds = if window.is_maximized() || is_fullscreen {
        None
    } else {
        window.outer_position().ok().map(|p| {
            let sz = window.inner_size();
            [p.x, p.y, sz.width as i32, sz.height as i32]
        })
    };
    let mut volumes = std::collections::BTreeMap::new();
    for s in sessions {
        let k = s.key();
        if !k.is_empty() {
            volumes.insert(k, s.volume);
        }
    }
    features::workspace::Workspace {
        name: name.to_string(),
        main_bounds,
        main_maximized: window.is_maximized(),
        view: match view_mode {
            ViewMode::Launcher => "launcher",
            ViewMode::Single(_) => "single",
            ViewMode::MultiView => "multi",
        }
        .to_string(),
        mv_layout: settings.mv_layout.clone(),
        main_games: sessions.iter().filter(|s| s.detached_win.is_none() && s.entry.is_some()).map(|s| s.key()).collect(),
        single_game: match view_mode {
            ViewMode::Single(id) => key_of(id),
            _ => None,
        },
        detached: window_detach::snapshot()
            .iter()
            .map(|w| features::workspace::DetachedLayout {
                bounds: window_detach::outer_bounds(w.id).unwrap_or([100, 100, 960, 676]),
                tabs: w.tabs.iter().filter_map(|sid| key_of(*sid)).collect(),
                active: key_of(w.active),
            })
            .filter(|d| !d.tabs.is_empty())
            .collect(),
        volumes,
    }
}

pub(crate) fn sync_memo_overlay(main_hwnd: isize, sessions: &[Session], vm: ViewMode, fsid: Option<usize>, kit: &sidekit::KitData, hidden: bool) {
    let text = if hidden || vm == ViewMode::Launcher {
        None
    } else {
        focus_target(vm, fsid, sessions)
            .and_then(|id| sessions.iter().find(|s| s.sid == id))
            .and_then(|s| kit.overlay_text(&s.key()))
    };
    match text {
        Some(t) => native_ui::overlay::set_memo(main_hwnd, &t, true),
        None => native_ui::overlay::set_memo(main_hwnd, "", false),
    }
}

pub(crate) fn hide_or_keep_behind(s: &Session, phys: PhysicalSize<u32>, rect: wry::Rect, sleep_bg: bool) {
    // 録画・リプレイ対象は非表示化しない（Stage 0 保護）。Stage 2 で一時停止中のゲームは隠したまま
    let protected = memory_opt::is_protected(s.sid);
    if memory_opt::is_suspended(s.sid) || (sleep_bg && !protected) {
        s.host.park_hidden(phys.width, phys.height);
        let _ = s.webview.set_visible(false);
        if let Some(c) = s.core.as_ref() {
            set_webview_memory_low(c, true);
        }
    } else {
        // SetIsVisible(false) や SW_HIDE を呼ぶと Chromium が requestAnimationFrame を 0fps に停止させ
        // Unity WebGL 等が進行停止するため、透明漏れしない HWND_BOTTOM へ重ねて裏進行を維持する
        s.host.set_rect(0, 0, phys.width, phys.height, false);
        if runtime_opt::is_mini(s.sid) {
            let _ = s.webview.set_bounds(rect_size(runtime_opt::MINI_W, runtime_opt::MINI_H));
        } else {
            let _ = s.webview.set_bounds(rect);
        }
        let _ = s.webview.set_visible(true);
        if let Some(c) = s.core.as_ref() {
            set_webview_memory_low(c, !protected && memory_opt::wants_low_memory(s.sid));
        }
    }
}

/// 省メモリ制御（memory_opt）へ渡す各セッションの状態
pub(crate) fn memopt_views(
    sessions: &[Session],
    vm: ViewMode,
    focused_sid: Option<usize>,
    window_hidden: bool,
    settings: &config::Settings,
) -> Vec<memory_opt::SessionView> {
    let focus = match vm {
        ViewMode::Single(id) => Some(id),
        ViewMode::MultiView => focused_sid
            .filter(|id| sessions.iter().any(|s| s.sid == *id))
            .or_else(|| sessions.first().map(|s| s.sid)),
        ViewMode::Launcher => None,
    };
    sessions
        .iter()
        .map(|s| {
            let shown = if s.detached_win.is_some() {
                window_detach::is_shown(s.sid)
            } else {
                !window_hidden
                    && match vm {
                        ViewMode::Single(id) => id == s.sid,
                        ViewMode::MultiView => true,
                        ViewMode::Launcher => false,
                    }
            };
            let is_focused_tile = focus == Some(s.sid);
            let tile_fps = settings.effective_session_fps(s.entry.as_ref(), true, is_focused_tile);
            memory_opt::SessionView {
                sid: s.sid,
                shown,
                protected: memory_opt::is_protected(s.sid),
                allow_suspend: settings.effective_allow_bg_suspend(s.entry.as_ref()),
                // FPS を 15 以下に落としている非選択タイルだけ（動画を滑らかに見せたいタイルには当てない）
                soft_eco: vm == ViewMode::MultiView && !is_focused_tile && (1..=15).contains(&tile_fps),
                // 放置省電力中：音が鳴っているゲーム（動画再生中の目安）は外す
                mini_resize: vm != ViewMode::MultiView && s.entry.as_ref().map(|g| g.runtime_opt.background_mini_resize).unwrap_or(false),
                idle_soft: features::idle::is_active()
                    && settings.v08.idle.apply_soft_eco_qos
                    && !s.core.as_ref().and_then(features::alerts::is_playing_audio).unwrap_or(false),
            }
        })
        .collect()
}

/// 操作の対象のゲーム：分離ウィンドウが前面ならその窓の前面タブ、単体表示ならそのゲーム、全体管理ビューなら選んでいるタイル
pub(crate) fn focus_target(vm: ViewMode, fsid: Option<usize>, sess: &[Session]) -> Option<usize> {
    if let Some(d) = window_detach::foreground_active_sid().filter(|id| sess.iter().any(|s| s.sid == *id)) {
        return Some(d);
    }
    match vm {
        ViewMode::Single(id) => Some(id),
        ViewMode::MultiView => fsid.filter(|id| sess.iter().any(|s| s.sid == *id)).or_else(|| sess.first().map(|s| s.sid)),
        ViewMode::Launcher => None,
    }
}

// ---- v1.3.0 専ブラ機能のつなぎ ----

/// #10：縦横比の固定（単体表示のメインと、分離ウィンドウ）
pub(crate) fn apply_aspect(window: &Window, sessions: &[Session], settings: &config::Settings, vm: ViewMode, is_fullscreen: bool) {
    let lock = settings.kit.aspect_lock;
    let bar = |dpi: f64| native_host::bar_px(bar_height(settings.show_keybar), dpi);
    let main = match vm {
        ViewMode::Single(sid) if lock && !is_fullscreen && !window.is_maximized() => sessions
            .iter()
            .find(|s| s.sid == sid && s.detached_win.is_none() && s.on_game_host)
            .map(|s| (s.cur_w, s.cur_h, bar(window.scale_factor()))),
        _ => None,
    };
    aspect::set(window.hwnd(), main);
    for w in window_detach::snapshot() {
        let r = if lock && !w.fullscreen { sessions.iter().find(|s| s.sid == w.active && s.on_game_host).map(|s| (s.cur_w, s.cur_h, bar(w.dpi))) } else { None };
        aspect::set(w.hwnd, r);
    }
}

/// 分離ウィンドウの中のゲームを配置する（前面タブは全面、他のタブは裏で動かし続けるか休ませる）
pub(crate) fn layout_detached_windows(sessions: &[Session], settings: &config::Settings) {
    for w in window_detach::snapshot() {
        let phys = w.inner;
        if phys.width == 0 || phys.height == 0 {
            continue;
        }
        let rect = rect_size(phys.width, phys.height);
        for sid in &w.tabs {
            let Some(s) = sessions.iter().find(|s| s.sid == *sid) else { continue };
            if *sid == w.active && !w.minimized {
                memory_opt::on_session_shown(s, phys);
                s.host.show_active(phys.width, phys.height);
                let _ = s.webview.set_bounds(rect);
                let _ = s.webview.set_visible(true);
                if let Some(c) = s.core.as_ref() {
                    set_webview_memory_low(c, false);
                }
            } else {
                hide_or_keep_behind(s, phys, rect, settings.bg_low_memory);
            }
        }
        let name = sessions.iter().find(|s| s.sid == w.active).map(|s| s.label()).unwrap_or_default();
        let extra = if w.tabs.len() >= 2 { format!("（タブ {} 件）", w.tabs.len()) } else { String::new() };
        window_detach::set_title(w.id, &format!("{name}{extra} - ブラゲランチャー 分離ウィンドウ"));
    }
}

pub(crate) fn tabs_compact(settings: &config::Settings, n: usize) -> bool {
    n <= 1 && !settings.window_detach.show_tab_bar_single
}

/// 分離ウィンドウの前面タブへ、拡大率・キーバー（タブ）などの表示設定を送る
#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_detached_views(
    sessions: &[Session],
    settings: &config::Settings,
    rec: &recorder::RecorderUiState,
    rec_min_fps: u32,
    color_json: &Value,
    clip_rec_on: bool,
    menu_open: bool,
    help_open: bool,
) {
    let bh = bar_height(settings.show_keybar);
    native_host::prune_detached(&window_detach::snapshot().iter().map(|w| w.hwnd).collect::<Vec<_>>());
    for w in window_detach::snapshot() {
        let Some(s) = sessions.iter().find(|s| s.sid == w.active) else { continue };
        let entry = s.entry.as_ref();
        let is_dmm = entry.map(|g| g.is_dmm()).unwrap_or(true);
        let dpi = w.dpi.max(0.5);
        let f = if is_dmm && s.on_game_host && s.game_only {
            runtime_opt::raster_factor(entry.map(|g| &g.runtime_opt), settings.effective_force_dpi_1x(entry), 1)
        } else {
            1.0
        };
        let ratio = s.sync_rasterization(f, dpi).max(0.25);
        let lw = w.inner.width as f64 / dpi;
        let lh = w.inner.height as f64 / dpi;
        let gw = s.cur_w.max(320) as f64;
        let gh = s.cur_h.max(240) as f64;
        let eff_int = settings.effective_integer_scale(entry);
        let z = if is_dmm && s.on_game_host && s.game_only { fit_zoom_area(lw, (lh - bh).max(160.0), eff_int, gw, gh) } else { 1.0 };
        let (cfg_gw, cfg_gh) = match entry {
            Some(g) if g.width >= 320 && g.height >= 240 => (g.width, g.height),
            _ => (0, 0),
        };
        let rec_here = rec.target_sid == Some(s.sid);
        let base_fps = settings.effective_session_fps_with_recording(entry, false, true, if rec_here { rec_min_fps } else { 0 });
        let tabs: Vec<Value> = w
            .tabs
            .iter()
            .filter_map(|sid| sessions.iter().find(|x| x.sid == *sid))
            .map(|x| json!({ "sid": x.sid, "name": x.label() }))
            .collect();
        let payload = json!({
            "hide_outer_dom": settings.hide_outer_dom,
            "no_clip_path": settings.no_clip_path,
            "strip_outer_iframes": settings.strip_outer_iframes,
            "keep_bg_active": settings.effective_keep_bg_active(entry),
            "gpu_vram_offload": settings.gpu_vram_offload,
            "fps_limit": page_fps(settings, Some(s), base_fps, rec.target_sid, rec.is_recording || rec.replay_active),
            "session_vol": page_vol(settings, s),
            "css_filter": settings.effective_css_filter(entry),
            "bar_color": settings.bar_color,
            "gpu_capture": false,
            "fps_report": settings.freeze_guard.draw_hang_detect_enabled,
            "multi_view": false,
            "mv_fullscreen": false,
            "zoom": 1.0 / ratio,
            "scale": z * ratio,
            "scale_x": z * ratio,
            "scale_y": z * ratio,
            "bar_h": bh,
            "game_w": cfg_gw,
            "game_h": cfg_gh,
            "offset_x": s.cur_ox,
            "offset_y": s.cur_oy,
            "external_game": !is_dmm,
            "ext_id": entry.map(|g| g.id.as_str()).unwrap_or(""),
            "ext_host": entry.map(|g| g.host.as_str()).unwrap_or(""),
            "unregistered_game": s.unregistered_game,
            "disabled_fkeys": settings.disabled_fkeys,
            "color": color_json,
            "bar_state": {
                "show_keybar": settings.show_keybar,
                "help": help_open,
                "full_dmm": s.on_game_host && !s.game_only,
                "pin": settings.always_on_top,
                "muted": settings.muted || features::idle::start_muted(),
                "quality": settings.effective_quality_modified(entry),
                "launcher": false,
                "multi_view": false,
                "mv_fullscreen": false,
                "clip_rec": clip_rec_on,
                "rec_active": rec.is_recording && rec_here,
                "rec_elapsed": rec.elapsed_secs,
                "rec_limit": rec.limit_secs,
                "rec_codec": rec.codec_badge,
                "rec_fps": rec.fps,
                "replay_active": rec.replay_active && rec_here,
                "replay_paused": rec.replay_paused,
                "replay_secs": rec.replay_buffered_secs,
                "replay_mb": rec.replay_memory_mb,
                "replay_target_secs": settings.recording.replay_buffer.effective_secs(),
                "running_count": tabs.len(),
                "sessions": tabs,
                "active_sid": s.sid,
                "menu": menu_open,
                "fullscreen": w.fullscreen,
                "pip": w.pip.is_some(),
                "gpu_follow": settings.gpu_follow_detached,
                "pip_opacity": w.pip.map(|p| p.opacity).unwrap_or(100),
                "pip_through": w.pip.map(|p| p.click_through).unwrap_or(false),
                "detached": true,
                "detached_compact": tabs_compact(settings, w.tabs.len()),
            },
        })
        .to_string();
        if let Ok(pv) = serde_json::from_str::<Value>(&payload) {
            native_host::detached_bar(w.hwnd, s.sid, &pv["bar_state"], settings.disabled_fkeys, native_host::bar_px(bh, dpi));
        }
        let mut last = s.last_applied_perf.borrow_mut();
        if *last != payload {
            crate::session::push_perf(&s.webview, &payload);
            *last = payload;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_views(
    window: &Window,
    launcher_host: &Option<winutil::ChildHost>,
    launcher_wv: &Option<native_host::LauncherUi>,
    sessions: &[Session],
    settings: &config::Settings,
    vm: ViewMode,
    spotlight: Option<usize>,
    menu_open: bool,
    help_open: bool,
    is_fullscreen: bool,
) {
    let phys = window.inner_size();
    let rect = full_bounds(window);
    let dpi = window.scale_factor().max(0.5);
    // 分離ウィンドウのゲームはその窓の中で配置する（layout_detached_windows）

    match vm {
        ViewMode::Launcher => {
            for s in sessions.iter().filter(|s| s.detached_win.is_none()) {
                hide_or_keep_behind(s, phys, rect, settings.bg_low_memory);
            }
            if let Some(lh) = launcher_host.as_ref() {
                lh.show_active(phys.width, phys.height);
            }
            if let Some(lwv) = launcher_wv.as_ref() {
                let _ = lwv.set_bounds(rect);
                let _ = lwv.set_visible(true);
                let _ = lwv.focus();
            }
            session::GAME_ONLY.store(true, Ordering::Relaxed);
        }
        ViewMode::Single(sid) => {
            if let Some(lh) = launcher_host.as_ref() {
                lh.park_hidden(phys.width, phys.height);
            }
            if let Some(lwv) = launcher_wv.as_ref() {
                let _ = lwv.set_visible(false);
            }
            for s in sessions.iter().filter(|s| s.detached_win.is_none()) {
                if s.sid != sid {
                    hide_or_keep_behind(s, phys, rect, settings.bg_low_memory);
                }
            }
            if let Some(s) = sessions.iter().find(|s| s.sid == sid && s.detached_win.is_none()) {
                memory_opt::on_session_shown(s, phys);
                s.host.show_active(phys.width, phys.height);
                let _ = s.webview.set_bounds(rect);
                let _ = s.webview.set_visible(true);
                let _ = s.webview.focus();
                if let Some(c) = s.core.as_ref() {
                    set_webview_memory_low(c, false);
                }
                session::GAME_ONLY.store(s.game_only, Ordering::Relaxed);
            }
        }
        ViewMode::MultiView => {
            let overlay_modal = false;
            let _ = (menu_open, help_open);
            if overlay_modal || sessions.is_empty() {
                for s in sessions.iter().filter(|s| s.detached_win.is_none()) {
                    hide_or_keep_behind(s, phys, rect, settings.bg_low_memory);
                }
                if let Some(lh) = launcher_host.as_ref() {
                    lh.show_active(phys.width, phys.height);
                }
                if let Some(lwv) = launcher_wv.as_ref() {
                    let _ = lwv.set_bounds(rect);
                    let _ = lwv.set_visible(true);
                }
            } else {
                if let Some(lh) = launcher_host.as_ref() {
                    lh.set_rect(0, 0, phys.width, phys.height, false);
                }
                if let Some(lwv) = launcher_wv.as_ref() {
                    let _ = lwv.set_bounds(rect);
                    let _ = lwv.set_visible(true);
                }
                let tiles = compute_tiles(window, sessions, settings, spotlight, is_fullscreen);
                for s in sessions.iter().filter(|s| s.detached_win.is_none()) {
                    if let Some(t) = tiles.iter().find(|t| t.sid == s.sid) {
                        memory_opt::on_session_shown(s, phys);
                        let px = (t.x as f64 * dpi).round() as i32;
                        let py = (t.game_y() as f64 * dpi).round() as i32;
                        let pw = ((t.w as f64) * dpi).round().max(64.0) as u32;
                        let ph = ((t.game_h() as f64) * dpi).round().max(64.0) as u32;
                        s.host.set_rect(px, py, pw, ph, true);
                        let _ = s.webview.set_bounds(rect_size(pw, ph));
                        let _ = s.webview.set_visible(true);
                        if let Some(c) = s.core.as_ref() {
                            set_webview_memory_low(c, false);
                        }
                    }
                }
            }
            session::GAME_ONLY.store(true, Ordering::Relaxed);
        }
    }
    native_host::layout_main();
}

pub(crate) fn close_modals(
    _launcher_wv: &Option<native_host::LauncherUi>,
    sessions: &[Session],
    vm: ViewMode,
    menu_open: &mut bool,
    help_open: &mut bool,
) {
    if *menu_open || *help_open {
        let prev_wv = match vm {
            ViewMode::Single(id) => sessions.iter().find(|s| s.sid == id).map(|s| &s.webview),
            ViewMode::Launcher | ViewMode::MultiView => None,
        };
        if let Some(_wv) = prev_wv {
            { native_host::help(false); native_host::menu(&json!({ "open": false })); };
        }
        *menu_open = false;
        *help_open = false;
    }
}

/// #60：1 本表示したゲームの新しい順
static MRU: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

fn mru_note(sid: usize) {
    if let Ok(mut m) = MRU.lock() {
        m.retain(|&x| x != sid);
        m.insert(0, sid);
        m.truncate(16);
    }
}

/// #60：今表示しているゲーム `cur` から見た「直前のゲーム」。もう閉じたゲームは選ばない
pub(crate) fn mru_previous(cur: Option<usize>, alive: impl Fn(usize) -> bool) -> Option<usize> {
    let list = MRU.lock().map(|m| m.clone()).unwrap_or_default();
    pick_previous_in(&list, cur, alive)
}

fn pick_previous_in(history: &[usize], cur: Option<usize>, alive: impl Fn(usize) -> bool) -> Option<usize> {
    history.iter().copied().find(|&s| Some(s) != cur && alive(s))
}

/// #33：`sids` の並びで `cur` の次から一周して、`waiting` が真の最初のゲーム。`cur` 自身は選ばない
pub(crate) fn next_waiting(sids: &[usize], cur: Option<usize>, waiting: impl Fn(usize) -> bool) -> Option<usize> {
    let start = cur.and_then(|c| sids.iter().position(|&s| s == c)).map(|i| i + 1).unwrap_or(0);
    (0..sids.len()).map(|k| sids[(start + k) % sids.len()]).find(|&s| Some(s) != cur && waiting(s))
}

#[cfg(test)]
    fn pick_previous(cur: Option<usize>, newest: Option<usize>, older: Option<usize>) -> Option<usize> {
        let mut h = Vec::new();
        if let Some(n) = newest {
            h.push(n);
        }
        if let Some(o) = older {
            if !h.contains(&o) {
                h.push(o);
            }
        }
        pick_previous_in(&h, cur, |_| true)
    }

#[allow(clippy::too_many_arguments)]
/// 分離ウィンドウにあるゲームなら、その窓を前に出してタブを切り替える（分離していなければ false）
pub(crate) fn show_detached(sessions: &[Session], settings: &config::Settings, sid: usize) -> bool {
    let Some(wid) = sessions.iter().find(|s| s.sid == sid).and_then(|s| s.detached_win) else { return false };
    window_detach::set_active(wid, sid);
    window_detach::focus(wid);
    window_detach::mark_foreground(wid);
    layout_detached_windows(sessions, settings);
    true
}

pub(crate) fn switch_view(
    window: &Window,
    launcher_host: &Option<winutil::ChildHost>,
    launcher_wv: &Option<native_host::LauncherUi>,
    sessions: &[Session],
    settings: &config::Settings,
    view_mode: &mut ViewMode,
    focused_sid: &mut Option<usize>,
    last_single_sid: &mut Option<usize>,
    spotlight_sid: Option<usize>,
    menu_open: &mut bool,
    help_open: &mut bool,
    is_fullscreen: bool,
    next_mode: ViewMode,
) {
    close_modals(launcher_wv, sessions, *view_mode, menu_open, help_open);
    // 分離ウィンドウのゲームは本体には無い。本体を 1 本表示にすると真っ黒になるので、その窓を前へ出す
    if let ViewMode::Single(id) = next_mode {
        if show_detached(sessions, settings, id) {
            mru_note(id);
            return;
        }
    }
    *view_mode = next_mode;
    if let ViewMode::Single(id) = next_mode {
        mru_note(id);
        *last_single_sid = Some(id);
        *focused_sid = Some(id);
    } else if next_mode == ViewMode::MultiView
        && focused_sid.map(|id| !sessions.iter().any(|s| s.sid == id)).unwrap_or(true) {
            *focused_sid = sessions.first().map(|s| s.sid);
        }
    layout_views(
        window,
        launcher_host,
        launcher_wv,
        sessions,
        settings,
        *view_mode,
        spotlight_sid,
        *menu_open,
        *help_open,
        is_fullscreen,
    );
    if *view_mode == ViewMode::Launcher && window_detach::foreground_win().is_none() {
        native_host::loading_hud_hide();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shot_area_leaves_out_the_bar_and_centers() {
        // 1280x756 の窓（下 36px はキーバー）に 960x640 のゲーム：高さで決まり、左右に余白
        let a = centered_shot_area(1280.0, 756.0, 720.0, 720.0 / 640.0, 960.0, 640.0, true);
        assert!((a.origin.0 - (1280.0 / 1.125 - 960.0) / 2.0).abs() < 1e-6);
        assert!(a.origin.1.abs() < 1e-6);
        assert!((a.css_h - 756.0 / 1.125).abs() < 1e-6);
    }

    #[test]
    fn cycle_stays_among_the_games_in_the_main_window() {
        assert_eq!(cycle_sid(&[1, 3, 4], Some(1), true), Some(3));
        assert_eq!(cycle_sid(&[1, 3, 4], Some(1), false), Some(4));
        // 今のゲーム（2）が分離ウィンドウへ移っていて並びに無い
        assert_eq!(cycle_sid(&[1, 3], Some(2), true), Some(1));
        assert_eq!(cycle_sid(&[1, 3], None, false), Some(3));
        assert_eq!(cycle_sid(&[], Some(1), true), None);
    }

    #[test]
    fn closing_a_game_stops_only_its_own_recording() {
        let mut st = recorder::RecorderUiState { is_recording: true, target_sid: Some(1), ..Default::default() };
        assert!(main_recorder_uses(&st, 1, true));
        assert!(!main_recorder_uses(&st, 2, true), "別のゲームの録画は止めない");
        // 全画面録画は、ほかのゲームが残っていれば続ける
        st.target_sid = None;
        assert!(!main_recorder_uses(&st, 1, true));
        assert!(main_recorder_uses(&st, 1, false));
        let st = recorder::RecorderUiState { replay_active: true, target_sid: Some(2), ..Default::default() };
        assert!(main_recorder_uses(&st, 2, true));
        assert!(!main_recorder_uses(&st, 1, true));
    }

    #[test]
    fn next_waiting_goes_round_and_skips_current() {
        let sids = [3, 5, 8, 9];
        let w = |s: usize| s == 3 || s == 8;
        assert_eq!(next_waiting(&sids, Some(5), w), Some(8));
        assert_eq!(next_waiting(&sids, Some(8), w), Some(3));
        assert_eq!(next_waiting(&sids, None, w), Some(3));
        assert_eq!(next_waiting(&sids, Some(3), |s| s == 3), None);
        assert_eq!(next_waiting(&[], None, w), None);
    }

    #[test]
    fn previous_game_toggles_between_two() {
        assert_eq!(pick_previous(Some(2), Some(2), Some(1)), Some(1));
        // ランチャーや全体管理ビューにいるときは最後に遊んだゲームへ
        assert_eq!(pick_previous(None, Some(2), Some(1)), Some(2));
        assert_eq!(pick_previous(Some(1), Some(2), Some(1)), Some(2));
        assert_eq!(pick_previous(Some(2), Some(2), None), None);
        assert_eq!(pick_previous(None, None, None), None);
        // 2 番目のタブが閉じていても、その前の生きているタブへ戻れる
        assert_eq!(pick_previous_in(&[3, 2, 1], Some(3), |s| s != 2), Some(1));
    }
}

#[cfg(test)]
mod full_mask_tests {
    use super::{merge_masks, place_masks};

    #[test]
    fn masks_follow_the_game_inside_the_window() {
        // 1000x500 の窓の右半分（500x500）に置いたゲームの、左上 1/4
        let r = place_masks(&[[0.0, 0.0, 0.5, 0.5]], (500.0, 0.0, 500.0, 500.0), 1000.0, 500.0);
        assert_eq!(r, vec![[0.5, 0.0, 0.75, 0.5]]);
        // 録る範囲の外（切り落とすキーバーの下など）に出た分は無くす
        assert!(place_masks(&[[0.0, 0.5, 1.0, 1.0]], (0.0, 250.0, 500.0, 600.0), 1000.0, 500.0).is_empty());
    }

    #[test]
    fn merging_never_uncovers_a_mask() {
        let all: Vec<[f32; 4]> = (0..20).map(|i| { let (x, y) = ((i % 5) as f32 * 0.2, (i / 5) as f32 * 0.25); [x, y, x + 0.05, y + 0.05] }).collect();
        let m = merge_masks(all.clone(), 8);
        assert_eq!(m.len(), 8);
        for a in &all {
            assert!(m.iter().any(|r| r[0] <= a[0] && r[1] <= a[1] && r[2] >= a[2] && r[3] >= a[3]), "{a:?}");
        }
    }
}
