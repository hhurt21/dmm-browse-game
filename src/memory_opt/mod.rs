//! v0.7.0 省メモリ＆マルチ起動低負荷チューニング。
//!
//! ゲームの JavaScript・DOM・通信には触らず、WebView2 公式 API と Win32 API だけを使う。
//! セッションごとに次の 3 段階を持つ状態機械：
//!
//! - Stage 0 Active：単一表示中・Multi-View 表示中・録画中・リプレイ待機中（保護）
//! - Stage 1 HiddenLight：非表示が `background_trim_delay_sec`（2 分）以上続いた裏ゲーム。
//!   省メモリ指定＋専用レンダラーの `EmptyWorkingSet`＋EcoQoS（バックグラウンドスレッド）
//! - Stage 2 HiddenSuspend：ゲーム別に許可した裏ゲームだけ、非表示 30 秒で `TrySuspend`
//!
//! 表示に戻した瞬間（`on_session_shown`）に Stage 0 へ戻す。表示中のタイルには何もしない（ガードレール1）。

pub mod config;
pub mod eco_qos;
pub mod webview_flags;
pub mod working_set;

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use tao::dpi::PhysicalSize;
use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2_3};
use webview2_com::TrySuspendCompletedHandler;
use windows::core::Interface;

use crate::session::{set_webview_memory_low, Session};
pub use config::{GameMemoryOpt, MemoryOptConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Active,
    HiddenLight,
    HiddenSuspend,
}

fn stage_name(s: Stage) -> &'static str {
    match s {
        Stage::Active => "Active",
        Stage::HiddenLight => "HiddenLight",
        Stage::HiddenSuspend => "HiddenSuspend",
    }
}

/// 見回りのたびに main から渡す、各セッションの今の状態
#[derive(Debug, Clone, Copy)]
pub struct SessionView {
    pub sid: usize,
    /// 画面に出ている（単一表示中、または Multi-View のタイル）
    pub shown: bool,
    /// 録画中・リプレイ待機中など、絶対に省メモリ制御しない
    pub protected: bool,
    /// ゲーム別設定で Stage 2（完全一時停止）を許可
    pub allow_suspend: bool,
    /// Multi-View 非選択タイルのソフト EcoQoS（上級者向け・既定 OFF）を当てる条件を満たす
    pub soft_eco: bool,
    /// v0.8.5 放置省電力モード中のソフト EcoQoS（録画中・音が鳴っているゲームは main 側で外す）
    pub idle_soft: bool,
    /// v1.0 8章②：裏周回中の極小リサイズをゲーム別に許可
    pub mini_resize: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Light { sid: usize, gen: u64, mini: bool },
    Suspend { sid: usize },
    Restore { sid: usize, was: Stage, eco_pids: Vec<u32> },
    SoftEco { sid: usize, on: bool, gen: u64, eco_pids: Vec<u32> },
    Forget { eco_pids: Vec<u32> },
}

#[derive(Debug)]
struct Track {
    stage: Stage,
    hidden_since: Option<Instant>,
    /// 復帰・設定変更のたびに進め、遅れて届いた PID 照会の結果を捨てる
    gen: u64,
    soft_eco: bool,
    eco_pids: Vec<u32>,
}

impl Track {
    fn new() -> Self {
        Track { stage: Stage::Active, hidden_since: None, gen: 0, soft_eco: false, eco_pids: Vec::new() }
    }

    fn restore(&mut self, sid: usize) -> Option<Action> {
        self.hidden_since = None;
        let was = self.stage;
        self.stage = Stage::Active;
        self.gen += 1;
        self.soft_eco = false;
        Some(Action::Restore { sid, was, eco_pids: std::mem::take(&mut self.eco_pids) })
    }
}

#[derive(Debug, Default)]
pub struct Planner {
    tracks: HashMap<usize, Track>,
}

impl Planner {
    /// `low_mem`：#57 で Windows がメモリ不足を知らせている（設定が ON のときだけ true で来る）
    pub fn plan(&mut self, now: Instant, views: &[SessionView], cfg: &MemoryOptConfig, low_mem: bool) -> Vec<Action> {
        let mut out = Vec::new();
        let live: Vec<usize> = views.iter().map(|v| v.sid).collect();
        let gone: Vec<usize> = self.tracks.keys().copied().filter(|sid| !live.contains(sid)).collect();
        for sid in gone {
            if let Some(t) = self.tracks.remove(&sid) {
                if !t.eco_pids.is_empty() {
                    out.push(Action::Forget { eco_pids: t.eco_pids });
                }
            }
        }
        let delay = Duration::from_secs(cfg.background_trim_delay_sec.max(3));
        let suspend_after = Duration::from_secs(config::SUSPEND_AFTER_SECS);
        for v in views {
            let t = self.tracks.entry(v.sid).or_insert_with(Track::new);
            if v.shown || v.protected {
                if t.stage != Stage::Active {
                    if let Some(a) = t.restore(v.sid) {
                        out.push(a);
                    }
                }
                t.hidden_since = None;
                let want_soft = v.shown && !v.protected && ((v.soft_eco && cfg.multiview_inactive_eco_qos) || v.idle_soft);
                if want_soft != t.soft_eco {
                    t.soft_eco = want_soft;
                    t.gen += 1;
                    let eco_pids = if want_soft { Vec::new() } else { std::mem::take(&mut t.eco_pids) };
                    out.push(Action::SoftEco { sid: v.sid, on: want_soft, gen: t.gen, eco_pids });
                } else if !want_soft && !t.eco_pids.is_empty() {
                    t.gen += 1;
                    out.push(Action::SoftEco { sid: v.sid, on: false, gen: t.gen, eco_pids: std::mem::take(&mut t.eco_pids) });
                }
                continue;
            }
            if t.soft_eco {
                // 非表示へ移ったらソフト EcoQoS の印だけ外す（Stage 1 に入らなければ後で戻す）
                t.soft_eco = false;
                if v.allow_suspend && !t.eco_pids.is_empty() {
                    t.gen += 1;
                    out.push(Action::SoftEco { sid: v.sid, on: false, gen: t.gen, eco_pids: std::mem::take(&mut t.eco_pids) });
                }
            }
            let since = *t.hidden_since.get_or_insert(now);
            let hidden_for = now.duration_since(since);
            // #03：一時停止を許したゲームは省メモリ指定（Low）を挟まず、そのまま TrySuspend へ（両方を混ぜない）
            // #57：メモリ不足のときは待ち時間を飛ばす
            let light_due = (cfg.background_light_enabled() && hidden_for >= delay) || low_mem;
            if t.stage == Stage::Active && !v.allow_suspend && light_due {
                t.stage = Stage::HiddenLight;
                t.gen += 1;
                out.push(Action::Light { sid: v.sid, gen: t.gen, mini: v.mini_resize });
            }
            if t.stage != Stage::HiddenSuspend && v.allow_suspend && (hidden_for >= suspend_after || low_mem) {
                t.stage = Stage::HiddenSuspend;
                out.push(Action::Suspend { sid: v.sid });
            }
        }
        out
    }

    /// 表示した瞬間に呼ぶ。Stage 1/2 にいたら即 Stage 0 へ戻す
    pub fn mark_shown(&mut self, sid: usize) -> Option<Action> {
        let t = self.tracks.get_mut(&sid)?;
        if t.stage == Stage::Active {
            t.hidden_since = None;
            t.soft_eco = false;
            if !t.eco_pids.is_empty() {
                t.gen += 1;
                return Some(Action::SoftEco { sid, on: false, gen: t.gen, eco_pids: std::mem::take(&mut t.eco_pids) });
            }
            return None;
        }
        t.restore(sid)
    }

    pub fn soft_eco(&self, sid: usize) -> bool {
        self.tracks.get(&sid).map(|t| t.soft_eco).unwrap_or(false)
    }

    pub fn stage(&self, sid: usize) -> Stage {
        self.tracks.get(&sid).map(|t| t.stage).unwrap_or(Stage::Active)
    }

    fn accept_pids(&mut self, sid: usize, gen: u64, pids: &[u32], want: Stage) -> bool {
        let Some(t) = self.tracks.get_mut(&sid) else { return false };
        if t.gen != gen || t.stage != want {
            return false;
        }
        for p in pids {
            if !t.eco_pids.contains(p) {
                t.eco_pids.push(*p);
            }
        }
        true
    }

    fn accept_soft_pids(&mut self, sid: usize, gen: u64, pids: &[u32]) -> bool {
        let Some(t) = self.tracks.get_mut(&sid) else { return false };
        if t.gen != gen || !t.soft_eco {
            return false;
        }
        for p in pids {
            if !t.eco_pids.contains(p) {
                t.eco_pids.push(*p);
            }
        }
        true
    }

    pub fn counts(&self) -> (usize, usize) {
        let light = self.tracks.values().filter(|t| t.stage == Stage::HiddenLight).count();
        let susp = self.tracks.values().filter(|t| t.stage == Stage::HiddenSuspend).count();
        (light, susp)
    }
}

struct Runtime {
    planner: Planner,
    protected: Vec<usize>,
    cfg: MemoryOptConfig,
    /// 見回りのたびに main がログ（logs\日付.jsonl の "memopt"）へ書き出す
    log: Vec<serde_json::Value>,
    /// #57：前回の見回りでメモリ不足だったか（変わったときだけログに書く）
    low_mem: bool,
}

fn log_event(v: serde_json::Value) {
    RT.with(|rt| {
        let mut rt = rt.borrow_mut();
        if rt.log.len() < 64 {
            rt.log.push(v);
        }
    });
}

pub fn drain_log() -> Vec<serde_json::Value> {
    RT.with(|rt| std::mem::take(&mut rt.borrow_mut().log))
}

thread_local! {
    static RT: RefCell<Runtime> = RefCell::new(Runtime {
        planner: Planner::default(),
        protected: Vec::new(),
        cfg: MemoryOptConfig::default(),
        log: Vec::new(),
        low_mem: false,
    });
}

/// 録画・リプレイの対象を Stage 0 に固定する（hide_or_keep_behind が非表示化しないためにも使う）
pub fn set_protected(sids: Vec<usize>) {
    RT.with(|rt| rt.borrow_mut().protected = sids);
}

pub fn is_protected(sid: usize) -> bool {
    RT.with(|rt| rt.borrow().protected.contains(&sid))
}

/// HUD の状態バッジ用（段階, ソフト EcoQoS 中か）
pub fn stage_of(sid: usize) -> (Stage, bool) {
    RT.with(|rt| {
        let rt = rt.borrow();
        (rt.planner.stage(sid), rt.planner.soft_eco(sid))
    })
}

pub fn is_suspended(sid: usize) -> bool {
    RT.with(|rt| rt.borrow().planner.stage(sid) == Stage::HiddenSuspend)
}

/// 裏で走らせ続けるゲーム（Stage 1）だけ省メモリ指定（LOW）を保つ。
/// #03：一時停止中（Stage 2）には Low を当てない（Low と TrySuspend を混ぜない）
pub fn wants_low_memory(sid: usize) -> bool {
    RT.with(|rt| rt.borrow().planner.stage(sid) == Stage::HiddenLight)
}

/// 裏に回っている（Stage 1 か 2）
pub fn is_backgrounded(sid: usize) -> bool {
    RT.with(|rt| rt.borrow().planner.stage(sid) != Stage::Active)
}

pub fn status_json() -> serde_json::Value {
    RT.with(|rt| {
        let rt = rt.borrow();
        let (light, susp) = rt.planner.counts();
        json!({
            "bg_light": light,
            "bg_suspended": susp,
        })
    })
}

fn resume_core(core: &ICoreWebView2) {
    unsafe {
        if let Ok(c3) = core.cast::<ICoreWebView2_3>() {
            let _ = c3.Resume();
        }
    }
}

fn try_suspend_core(core: &ICoreWebView2) {
    unsafe {
        if let Ok(c3) = core.cast::<ICoreWebView2_3>() {
            let h = TrySuspendCompletedHandler::create(Box::new(|_res, _ok| Ok(())));
            let _ = c3.TrySuspend(&h);
        }
    }
}

fn run_actions(actions: Vec<Action>, sessions: &[Session], phys: PhysicalSize<u32>) -> bool {
    let mut relayout = false;
    for a in actions {
        match a {
            Action::Light { sid, gen, mini } => {
                crate::features::perf_diag::note_mem_event();
                let Some(s) = sessions.iter().find(|s| s.sid == sid) else { continue };
                let Some(core) = s.core.clone() else { continue };
                set_webview_memory_low(&core, true);
                if mini {
                    // v1.0 8章②：見えたまま（周回は止めず）描画範囲だけ小さくする
                    let _ = s.webview.set_bounds(crate::session::rect_size(crate::runtime_opt::MINI_W, crate::runtime_opt::MINI_H));
                    crate::runtime_opt::set_mini(sid, true);
                }
                working_set::resolve_renderer_pids(
                    &core,
                    Box::new(move |pids| {
                        // 照会中に表示へ戻っていたら（世代が進んでいたら）何もしない＝デバウンス
                        let (ok, trim, eco) = RT.with(|rt| {
                            let mut rt = rt.borrow_mut();
                            let trim = rt.cfg.background_trim_working_set;
                            let eco = rt.cfg.background_eco_qos;
                            let ok = rt.planner.accept_pids(sid, gen, &pids, Stage::HiddenLight);
                            (ok, trim, eco)
                        });
                        log_event(json!({ "act": "stage1", "sid": sid, "pids": pids, "applied": ok, "trim": trim, "eco": eco }));
                        if ok {
                            // v1.0 8章①：裏のゲームの専用レンダラーへ CPU 上限
                            let capped = crate::runtime_opt::cap_pids(sid, &pids);
                            log_event(json!({ "act": "cpu_cap", "sid": sid, "added": capped, "on": crate::runtime_opt::is_capped(sid) }));
                            working_set::queue_light(pids, trim, eco);
                        }
                    }),
                );
            }
            Action::Suspend { sid } => {
                let Some(s) = sessions.iter().find(|s| s.sid == sid) else { continue };
                s.host.park_hidden(phys.width, phys.height);
                let _ = s.webview.set_visible(false);
                if let Some(c) = s.core.as_ref() {
                    // #03：Low と TrySuspend は混ぜない（公式の注意）。Light から来たときは Low を戻してから止める
                    set_webview_memory_low(c, false);
                    try_suspend_core(c);
                }
                log_event(json!({ "act": "stage2_suspend", "sid": sid }));
                crate::features::perf_diag::note_mem_event();
            }
            Action::Restore { sid, was, eco_pids } => {
                crate::runtime_opt::uncap(sid);
                crate::runtime_opt::set_mini(sid, false);
                log_event(json!({ "act": "stage0_restore", "sid": sid, "from": stage_name(was), "eco_off": eco_pids.len() }));
                let trimmed = was == Stage::HiddenLight && RT.with(|rt| rt.borrow().cfg.background_trim_working_set);
                working_set::queue_eco(eco_pids.clone(), false);
                if trimmed {
                    // 省メモリ中に Windows へ返したメモリを、最初のクリックより前に読み戻しておく
                    working_set::queue_fetch(eco_pids);
                }
                if let Some(s) = sessions.iter().find(|s| s.sid == sid) {
                    if let Some(c) = s.core.as_ref() {
                        if was == Stage::HiddenSuspend {
                            resume_core(c);
                        }
                        set_webview_memory_low(c, false);
                    }
                }
                relayout = true;
            }
            Action::SoftEco { sid, on, gen, eco_pids } => {
                if !on {
                    working_set::queue_eco(eco_pids, false);
                    continue;
                }
                let Some(core) = sessions.iter().find(|s| s.sid == sid).and_then(|s| s.core.clone()) else {
                    continue;
                };
                working_set::resolve_renderer_pids(
                    &core,
                    Box::new(move |pids| {
                        let ok = RT.with(|rt| rt.borrow_mut().planner.accept_soft_pids(sid, gen, &pids));
                        log_event(json!({ "act": "mv_soft_eco", "sid": sid, "pids": pids, "applied": ok }));
                        if ok {
                            working_set::queue_eco(pids, true);
                        }
                    }),
                );
            }
            Action::Forget { eco_pids } => working_set::queue_eco(eco_pids, false),
        }
    }
    relayout
}

/// 2 秒ごとの見回り。戻り値が true のときは呼び出し側で画面配置をやり直す（保護対象を表に戻すため）
pub fn tick(
    sessions: &[Session],
    views: &[SessionView],
    cfg: &MemoryOptConfig,
    phys: PhysicalSize<u32>,
) -> bool {
    let now = Instant::now();
    let actions = RT.with(|rt| {
        let mut rt = rt.borrow_mut();
        rt.cfg = cfg.clone();
        let low_mem = cfg.low_memory_watchdog && working_set::system_low_memory();
        if low_mem != rt.low_mem {
            rt.low_mem = low_mem;
            if rt.log.len() < 64 {
                rt.log.push(json!({ "act": "low_memory", "on": low_mem }));
            }
        }
        rt.planner.plan(now, views, cfg, low_mem)
    });
    run_actions(actions, sessions, phys)
}

/// layout_views でセッションを表示した瞬間に呼ぶ
pub fn on_session_shown(s: &Session, phys: PhysicalSize<u32>) {
    let act = RT.with(|rt| rt.borrow_mut().planner.mark_shown(s.sid));
    if let Some(a) = act {
        run_actions(vec![a], std::slice::from_ref(s), phys);
    }
}

/// 省電力（ソフト EcoQoS）を当てている表示中のゲームを、2 秒ごとの見回りを待たずにフル性能へ戻す
pub fn end_soft_eco(sessions: &[Session], phys: PhysicalSize<u32>) {
    for s in sessions {
        if RT.with(|rt| rt.borrow().planner.tracks.get(&s.sid).is_some_and(|t| t.soft_eco)) {
            on_session_shown(s, phys);
        }
    }
}

/// 定期メモリ解放を待つ「手を止めてからの秒数」
pub const PERIODIC_GC_IDLE_SECS: u64 = 180;

/// 定期メモリ解放を送ってよいか。遊んでいる画面のゲームへ送ると、描いた絵などの覚えが捨てられて
/// 次のクリックが重くなる。裏のゲーム、または手を止めて 3 分たったときだけ送る
pub fn periodic_gc_ok(hidden: bool, idle_secs: u64) -> bool {
    hidden || idle_secs >= PERIODIC_GC_IDLE_SECS
}

/// RAM 上限監視で使う「ゲーム本体の RAM」（リプレイバッファの分は除く）
pub fn game_ram_mb(total_ram_mb: u64, replay_buffer_current_mb: u64) -> u64 {
    total_ram_mb.saturating_sub(replay_buffer_current_mb)
}

/// Multi-View で 2 タイル以上表示中にリプレイバッファを始めるとき、VCN 等の飽和を避けて FPS を抑える。
/// 通常録画をリプレイと同時に始めるときは、走っているリプレイの FPS に合わせる（同一パイプラインのため）。
pub fn recording_cfg_for(
    base: &crate::recorder::RecordingConfig,
    cfg: &MemoryOptConfig,
    multiview_tiles: usize,
    for_replay: bool,
    running_replay_fps: Option<u32>,
) -> crate::recorder::RecordingConfig {
    let mut out = base.clone();
    if !for_replay {
        if let Some(f) = running_replay_fps.filter(|f| *f > 0) {
            out.fps = f;
        }
        return out;
    }
    if cfg.multiview_replay_fps_cap > 0 && multiview_tiles >= 2 {
        out.fps = out.effective_fps().min(cfg.multiview_replay_fps_cap.max(30));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 段階の移り方は 3 秒の設定で確かめる（既定の 2 分は config 側のテスト）
    fn cfg3() -> MemoryOptConfig {
        MemoryOptConfig { background_trim_delay_sec: 3, ..MemoryOptConfig::default() }
    }

    fn view(sid: usize, shown: bool) -> SessionView {
        SessionView { sid, shown, protected: false, allow_suspend: false, soft_eco: false, idle_soft: false, mini_resize: false }
    }

    #[test]
    fn hidden_less_than_delay_never_trims() {
        let cfg = cfg3();
        let mut p = Planner::default();
        let t0 = Instant::now();
        assert!(p.plan(t0, &[view(1, false)], &cfg, false).is_empty());
        assert!(p.plan(t0 + Duration::from_millis(2900), &[view(1, false)], &cfg, false).is_empty());
        // 3 秒未満で表示へ戻した → タイマーは消え、次に隠しても 0 から数え直す
        assert!(p.plan(t0 + Duration::from_millis(2950), &[view(1, true)], &cfg, false).is_empty());
        assert!(p.plan(t0 + Duration::from_secs(4), &[view(1, false)], &cfg, false).is_empty());
        assert!(p.plan(t0 + Duration::from_millis(6900), &[view(1, false)], &cfg, false).is_empty());
        let a = p.plan(t0 + Duration::from_secs(7), &[view(1, false)], &cfg, false);
        assert!(matches!(a.as_slice(), [Action::Light { sid: 1, .. }]));
    }

    #[test]
    fn shown_and_protected_sessions_never_leave_stage0() {
        let cfg = cfg3();
        let mut p = Planner::default();
        let t0 = Instant::now();
        let protected = SessionView { sid: 2, shown: false, protected: true, allow_suspend: true, soft_eco: false, idle_soft: false, mini_resize: false };
        for s in 0..120u64 {
            let acts = p.plan(t0 + Duration::from_secs(s), &[view(1, true), protected], &cfg, false);
            assert!(acts.is_empty(), "表示中・録画中に省メモリ操作が出た: {acts:?}");
        }
        assert_eq!(p.stage(1), Stage::Active);
        assert_eq!(p.stage(2), Stage::Active);
    }

    #[test]
    fn recording_start_on_hidden_light_session_restores_it() {
        let cfg = cfg3();
        let mut p = Planner::default();
        let t0 = Instant::now();
        p.plan(t0, &[view(1, false)], &cfg, false);
        p.plan(t0 + Duration::from_secs(4), &[view(1, false)], &cfg, false);
        assert_eq!(p.stage(1), Stage::HiddenLight);
        let prot = SessionView { sid: 1, shown: false, protected: true, allow_suspend: false, soft_eco: false, idle_soft: false, mini_resize: false };
        let a = p.plan(t0 + Duration::from_secs(6), &[prot], &cfg, false);
        assert!(matches!(a.as_slice(), [Action::Restore { sid: 1, was: Stage::HiddenLight, .. }]));
        assert_eq!(p.stage(1), Stage::Active);
    }

    #[test]
    fn low_memory_skips_the_wait_but_not_shown_or_protected() {
        let cfg = cfg3();
        let mut p = Planner::default();
        let t0 = Instant::now();
        let allowed = SessionView { sid: 3, shown: false, protected: false, allow_suspend: true, soft_eco: false, idle_soft: false, mini_resize: false };
        let mut prot = view(5, false);
        prot.protected = true;
        let a = p.plan(t0, &[allowed, view(4, false), view(6, true), prot], &cfg, true);
        assert!(a.contains(&Action::Suspend { sid: 3 }));
        assert!(a.iter().any(|x| matches!(x, Action::Light { sid: 4, mini: false, .. })));
        assert_eq!(p.stage(6), Stage::Active);
        assert_eq!(p.stage(5), Stage::Active);
    }

    #[test]
    fn suspend_only_when_allowed_and_after_30s() {
        let cfg = cfg3();
        let mut p = Planner::default();
        let t0 = Instant::now();
        let allowed = SessionView { sid: 3, shown: false, protected: false, allow_suspend: true, soft_eco: false, idle_soft: false, mini_resize: false };
        p.plan(t0, &[allowed, view(4, false)], &cfg, false);
        p.plan(t0 + Duration::from_secs(29), &[allowed, view(4, false)], &cfg, false);
        // #03：一時停止を許したゲームは Low（Stage 1）を挟まない
        assert_eq!(p.stage(3), Stage::Active);
        let a = p.plan(t0 + Duration::from_secs(30), &[allowed, view(4, false)], &cfg, false);
        assert_eq!(a, vec![Action::Suspend { sid: 3 }]);
        assert_eq!(p.stage(4), Stage::HiddenLight);
        let back = p.mark_shown(3);
        assert!(matches!(back, Some(Action::Restore { sid: 3, was: Stage::HiddenSuspend, .. })));
        assert_eq!(p.stage(3), Stage::Active);
    }

    #[test]
    fn late_pid_answer_after_return_is_discarded() {
        let cfg = cfg3();
        let mut p = Planner::default();
        let t0 = Instant::now();
        p.plan(t0, &[view(1, false)], &cfg, false);
        let a = p.plan(t0 + Duration::from_secs(3), &[view(1, false)], &cfg, false);
        let Action::Light { gen, .. } = a[0] else { panic!() };
        p.mark_shown(1);
        assert!(!p.accept_pids(1, gen, &[1234], Stage::HiddenLight));
    }

    #[test]
    fn idle_soft_eco_applies_without_opt_in_but_never_to_protected() {
        let cfg = cfg3();
        let mut p = Planner::default();
        let t0 = Instant::now();
        let tile = SessionView { sid: 6, shown: true, protected: false, allow_suspend: false, soft_eco: false, idle_soft: true, mini_resize: false };
        let a = p.plan(t0, &[tile], &cfg, false);
        assert!(matches!(a.as_slice(), [Action::SoftEco { sid: 6, on: true, .. }]));
        let rec = SessionView { sid: 7, protected: true, ..tile };
        assert!(p.plan(t0, &[tile, rec], &cfg, false).is_empty());
    }

    #[test]
    fn ultra_light_preset_disables_stage1() {
        let mut cfg = MemoryOptConfig::default();
        cfg.apply_preset("ultra_light");
        let mut p = Planner::default();
        let t0 = Instant::now();
        p.plan(t0, &[view(1, false)], &cfg, false);
        assert!(p.plan(t0 + Duration::from_secs(60), &[view(1, false)], &cfg, false).is_empty());
    }

    #[test]
    fn soft_eco_needs_opt_in_and_turns_off_when_focused() {
        let mut cfg = cfg3();
        let mut p = Planner::default();
        let t0 = Instant::now();
        let tile = SessionView { sid: 5, shown: true, protected: false, allow_suspend: false, soft_eco: true, idle_soft: false, mini_resize: false };
        assert!(p.plan(t0, &[tile], &cfg, false).is_empty(), "既定 OFF のときは表示中タイルに EcoQoS を当てない");
        cfg.multiview_inactive_eco_qos = true;
        let a = p.plan(t0, &[tile], &cfg, false);
        assert!(matches!(a.as_slice(), [Action::SoftEco { sid: 5, on: true, .. }]));
        let focused = SessionView { soft_eco: false, ..tile };
        let _ = &focused;
        let a = p.plan(t0, &[focused], &cfg, false);
        assert!(matches!(a.as_slice(), [Action::SoftEco { sid: 5, on: false, .. }]));
    }

    #[test]
    fn periodic_gc_waits_for_hidden_or_idle() {
        assert!(!periodic_gc_ok(false, 0));
        assert!(!periodic_gc_ok(false, 179));
        assert!(periodic_gc_ok(false, 180));
        assert!(periodic_gc_ok(true, 0));
    }

    #[test]
    fn replay_buffer_ram_is_not_counted_as_game_leak() {
        // 上限 4000 MB・合計 4300 MB のうち 512 MB がリプレイ → ゲームは 3788 MB で上限未満
        assert!(game_ram_mb(4300, 512) < 4000);
        assert_eq!(game_ram_mb(4300, 0), 4300);
        assert_eq!(game_ram_mb(100, 512), 0);
    }

    #[test]
    fn replay_fps_cap_applies_only_to_multi_tile_replay() {
        let mut base = crate::recorder::RecordingConfig::default();
        base.fps = 60;
        let cfg = cfg3();
        assert_eq!(recording_cfg_for(&base, &cfg, 3, true, None).fps, 30);
        assert_eq!(recording_cfg_for(&base, &cfg, 1, true, None).fps, 60);
        assert_eq!(recording_cfg_for(&base, &cfg, 3, false, None).fps, 60);
        assert_eq!(recording_cfg_for(&base, &cfg, 3, false, Some(30)).fps, 30);
        let mut off = cfg.clone();
        off.multiview_replay_fps_cap = 0;
        assert_eq!(recording_cfg_for(&base, &off, 3, true, None).fps, 60);
    }
}
