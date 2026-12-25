//! v1.0 8章：4 タイトル同時起動の低負荷拡張（①〜⑤）。ゲームには触らず Win32 / WebView2 の公式 API だけを使う。
//!
//! ① 裏で周回しているゲームの専用レンダラーへ Job Object の CPU 上限（HARD_CAP・既定 20%）
//! ② 裏周回中の極小リサイズ（ゲーム別オプトイン・既定 OFF）：見えたまま 320×180 へ縮めて描画量を減らす
//! ③ 重いタイトルの WebView2 環境（ユーザーデータフォルダ）を分ける＝GPU プロセスを分ける（ゲーム別）
//! ④ エンジン側ミュート（put_IsMuted）をゲーム別音量 0・裏ミュートと連動。録画中のゲームは消音しない
//! ⑤ ゲーム別の ANGLE バックエンド（③の専用環境で起動・異常終了したら標準へ自動で戻す）

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use serde_json::Value;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectCpuRateControlInformation, SetInformationJobObject,
    JOBOBJECT_CPU_RATE_CONTROL_INFORMATION, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE, JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeOptConfig {
    pub background_cpu_cap_enabled: bool,
    pub background_cpu_cap_percent: u32,
    pub sync_webview_engine_mute: bool,
}

impl Default for RuntimeOptConfig {
    fn default() -> Self {
        RuntimeOptConfig { background_cpu_cap_enabled: false, background_cpu_cap_percent: 20, sync_webview_engine_mute: true }
    }
}

pub fn clamp_cap(n: u64) -> u32 {
    n.clamp(10, 50) as u32
}

impl RuntimeOptConfig {
    pub fn from_json(v: &Value) -> Self {
        let mut c = RuntimeOptConfig::default();
        if !v.is_object() {
            return c;
        }
        // v1.0.2 で既定を OFF に変更。それより前に保存された値（旧既定の ON）は引き継がない
        if v["cap_default_v102"].as_bool() == Some(true) {
            if let Some(b) = v["background_cpu_cap_enabled"].as_bool() { c.background_cpu_cap_enabled = b; }
        }
        if let Some(n) = v["background_cpu_cap_percent"].as_u64() { c.background_cpu_cap_percent = clamp_cap(n); }
        if let Some(b) = v["sync_webview_engine_mute"].as_bool() { c.sync_webview_engine_mute = b; }
        c
    }

    pub fn to_value(&self) -> Value {
        json!({
            "background_cpu_cap_enabled": self.background_cpu_cap_enabled,
            "cap_default_v102": true,
            "background_cpu_cap_percent": self.background_cpu_cap_percent,
            "sync_webview_engine_mute": self.sync_webview_engine_mute,
        })
    }
}

pub const ANGLE_BACKENDS: &[&str] = &["default", "d3d11_no_video_overlay", "d3d11on12", "gl", "warp"];

/// ゲーム別（games.json の `runtime_opt`）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameRuntimeOpt {
    pub background_mini_resize: bool,
    pub isolate_gpu_process: bool,
    pub angle_backend: String,
    /// v1.0.2 描画の細かさ：auto_os（OS の倍率）/ save_mem_1x / ssaa_1_5x / ssaa_2x
    pub render_scale_mode: String,
    /// 音量ミキサーにこのゲームだけ別の行で出す（専用の WebView2 環境で起動する。1 本あたりメモリ約 +0.5 GB）
    pub separate_audio: bool,
}

pub const RENDER_MODES: [&str; 4] = ["auto_os", "save_mem_1x", "ssaa_1_5x", "ssaa_2x"];

impl Default for GameRuntimeOpt {
    fn default() -> Self {
        GameRuntimeOpt { background_mini_resize: false, isolate_gpu_process: false, angle_backend: "default".into(), render_scale_mode: "auto_os".into(), separate_audio: false }
    }
}

/// VRAM の使用が予算の 80% を超えている（SSAA を自動で止める）
static VRAM_HIGH: AtomicBool = AtomicBool::new(false);

pub fn set_vram_usage(used_mb: u64, budget_mb: u64) {
    VRAM_HIGH.store(budget_mb > 0 && used_mb.saturating_mul(100) > budget_mb.saturating_mul(80), Ordering::Relaxed);
}

/// ゲームの描画倍率（OS の倍率に対する倍数）。0.0 = 1.0 固定（省メモリ）・1.0 = OS の倍率・1.5 / 2.0 = SSAA。
/// SSAA は全体管理ビューで 2 本以上並べているとき・VRAM が 80% を超えたときは OS の倍率に戻す
pub fn raster_factor(opt: Option<&GameRuntimeOpt>, force_mem_1x: bool, shown_tiles: usize) -> f64 {
    let mode = opt.map(|o| o.render_scale_mode.as_str()).unwrap_or("auto_os");
    let ssaa_ok = shown_tiles <= 1 && !VRAM_HIGH.load(Ordering::Relaxed);
    match mode {
        "save_mem_1x" => 0.0,
        "ssaa_1_5x" if ssaa_ok => 1.5,
        "ssaa_2x" if ssaa_ok => 2.0,
        _ if force_mem_1x => 0.0,
        _ => 1.0,
    }
}

impl GameRuntimeOpt {
    pub fn from_json(v: &Value) -> Self {
        let angle = v["angle_backend"].as_str().filter(|a| ANGLE_BACKENDS.contains(a)).unwrap_or("default");
        GameRuntimeOpt {
            background_mini_resize: v["background_mini_resize"].as_bool().unwrap_or(false),
            isolate_gpu_process: v["isolate_gpu_process"].as_bool().unwrap_or(false),
            angle_backend: angle.to_string(),
            render_scale_mode: v["render_scale_mode"].as_str().filter(|m| RENDER_MODES.contains(m)).unwrap_or("auto_os").to_string(),
            separate_audio: v["separate_audio"].as_bool().unwrap_or(false),
        }
    }

    pub fn to_value(&self) -> Value {
        json!({
            "background_mini_resize": self.background_mini_resize,
            "isolate_gpu_process": self.isolate_gpu_process,
            "angle_backend": self.angle_backend,
            "render_scale_mode": self.render_scale_mode,
            "separate_audio": self.separate_audio,
        })
    }

    /// ⑤ default 以外の ANGLE を選んだゲーム・音量ミキサーで別に出すゲームは自動で専用環境（③）を使う
    pub fn needs_isolated_env(&self) -> bool {
        self.isolate_gpu_process || self.separate_audio || self.angle_backend != "default"
    }
}

/// ③⑤ 専用ユーザーデータフォルダ（ゲーム ID はファイル名に使える文字だけ）
pub fn isolated_udf(app_dir: &Path, game_id: &str) -> PathBuf {
    let safe: String = game_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    app_dir.join("udf_isolated").join(safe)
}

/// ⑤ ANGLE の起動引数（既存の引数の後ろに足す）
pub fn angle_args(backend: &str) -> &'static str {
    match backend {
        "d3d11_no_video_overlay" => " --use-angle=d3d11 --disable-direct-composition-video-overlays",
        "d3d11on12" => " --use-angle=d3d11on12",
        "gl" => " --use-angle=gl",
        "warp" => " --use-angle=d3d11-warp",
        _ => "",
    }
}

/// 専用環境の起動引数：共通の引数から ANGLE 指定を外して、ゲームの指定を足す
pub fn isolated_args(base: &str, backend: &str) -> String {
    let mut out: String = base
        .split(' ')
        .filter(|a| !a.is_empty() && !a.starts_with("--use-angle=") && !a.starts_with("--remote-debugging-"))
        .collect::<Vec<_>>()
        .join(" ");
    out.push_str(angle_args(backend));
    // v1.4.0（F-08）専用環境はゲーム 1 本だけなので、描画プロセスは 1 つで足りる（予備を作らない）
    if !out.contains("--renderer-process-limit") {
        out.push_str(" --renderer-process-limit=1");
    }
    out
}

/// ⑤ 起動から 30 秒以内に GPU / ブラウザが落ちたら標準へ戻す
pub fn should_fallback_angle(backend: &str, secs_since_spawn: u64) -> bool {
    backend != "default" && secs_since_spawn <= 30
}

/// ④ エンジン側ミュートにするか。`user_muted`（F4・タイルの消音・ボスキー）は録画中でも必ず止める。
/// `auto_muted`（裏に回ったとき・選んでいないゲーム）と音量 0 は、録画対象には効かせない（無音録画の事故を防ぐ）
pub fn engine_mute(cfg: &RuntimeOptConfig, user_muted: bool, auto_muted: bool, volume: u8, is_recording_target: bool) -> bool {
    user_muted || (!is_recording_target && (auto_muted || (cfg.sync_webview_engine_mute && volume == 0)))
}

// ---- v1.5.0（F-11）PC に合わせた初期設定 ----

/// 初回起動のときの超解像のモード（専用 VRAM から）。（モード, 説明）
/// 内蔵 GPU・VRAM 1.5 GB 未満 → 文字くっきり（CAS・いちばん軽い）、4 GB 未満 → Anime4K Pro、それ以上 → AI 超解像（CNN）
pub fn initial_gpu_mode(vram_mb: Option<u64>) -> (&'static str, &'static str) {
    match vram_mb {
        None | Some(0..=1535) => ("cas", "軽い PC 向け（文字・UI くっきり）"),
        Some(1536..=4095) => ("anime4k", "ふつうの PC 向け（Anime4K Pro）"),
        _ => ("anime4k_cnn", "GPU に余裕のある PC 向け（AI 超解像）"),
    }
}

// ---- ① Job Object の CPU 上限 ----

static CAP_ENABLED: AtomicBool = AtomicBool::new(false);
static CAP_PERCENT: AtomicU32 = AtomicU32::new(20);

pub fn set_cap_config(cfg: &RuntimeOptConfig) {
    CAP_ENABLED.store(cfg.background_cpu_cap_enabled, Ordering::Relaxed);
    CAP_PERCENT.store(clamp_cap(cfg.background_cpu_cap_percent as u64), Ordering::Relaxed);
}

pub fn cap_enabled() -> bool {
    CAP_ENABLED.load(Ordering::Relaxed)
}

struct Job(HANDLE);
// ジョブのハンドルは UI スレッドの thread_local でだけ持つ
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

thread_local! {
    static JOBS: RefCell<HashMap<usize, (Job, HashSet<u32>, bool)>> = RefCell::new(HashMap::new());
    static MINI: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
}

fn set_rate(job: HANDLE, percent: Option<u32>) -> bool {
    let mut info = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION::default();
    match percent {
        Some(p) => {
            info.ControlFlags = JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
            info.Anonymous.CpuRate = p.clamp(1, 100) * 100;
        }
        None => {
            info.ControlFlags = Default::default();
        }
    }
    unsafe {
        SetInformationJobObject(
            job,
            JobObjectCpuRateControlInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
        )
        .is_ok()
    }
}

/// 裏へ回ったゲームの専用レンダラーへ CPU 上限を掛ける（プロセスはジョブから外せないので、解除はジョブの上限を外して行う）
pub fn cap_pids(sid: usize, pids: &[u32]) -> usize {
    if !cap_enabled() || pids.is_empty() {
        return 0;
    }
    let pct = CAP_PERCENT.load(Ordering::Relaxed);
    JOBS.with(|j| {
        let mut map = j.borrow_mut();
        if let std::collections::hash_map::Entry::Vacant(e) = map.entry(sid) {
            let Ok(h) = (unsafe { CreateJobObjectW(None, None) }) else { return 0 };
            e.insert((Job(h), HashSet::new(), false));
        }
        let (job, members, on) = map.get_mut(&sid).unwrap();
        let mut added = 0;
        for &pid in pids {
            if members.contains(&pid) {
                continue;
            }
            unsafe {
                if let Ok(ph) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid) {
                    if AssignProcessToJobObject(job.0, ph).is_ok() {
                        members.insert(pid);
                        added += 1;
                    }
                    let _ = CloseHandle(ph);
                }
            }
        }
        *on = set_rate(job.0, Some(pct));
        added
    })
}

/// 表示に戻った・録画を始めたときに CPU 上限を外す
pub fn uncap(sid: usize) {
    JOBS.with(|j| {
        if let Some((job, _, on)) = j.borrow_mut().get_mut(&sid) {
            if *on {
                set_rate(job.0, None);
                *on = false;
            }
        }
    });
}

pub fn is_capped(sid: usize) -> bool {
    JOBS.with(|j| j.borrow().get(&sid).map(|x| x.2).unwrap_or(false))
}

/// ゲームを止めたときにジョブを捨てる
pub fn forget(sid: usize) {
    JOBS.with(|j| {
        j.borrow_mut().remove(&sid);
    });
    MINI.with(|m| {
        m.borrow_mut().remove(&sid);
    });
}

// ---- ② 極小リサイズ ----

pub const MINI_W: u32 = 320;
pub const MINI_H: u32 = 180;

pub fn set_mini(sid: usize, on: bool) {
    MINI.with(|m| {
        let mut m = m.borrow_mut();
        if on {
            m.insert(sid);
        } else {
            m.remove(&sid);
        }
    });
}

pub fn is_mini(sid: usize) -> bool {
    MINI.with(|m| m.borrow().contains(&sid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_is_clamped() {
        assert_eq!(clamp_cap(1), 10);
        assert_eq!(clamp_cap(99), 50);
        assert_eq!(RuntimeOptConfig::from_json(&json!({"background_cpu_cap_percent": 5})).background_cpu_cap_percent, 10);
        let c = RuntimeOptConfig::default();
        assert_eq!(RuntimeOptConfig::from_json(&c.to_value()), c);
        assert_eq!(c.background_cpu_cap_percent, 20);
    }

    #[test]
    fn angle_selection_implies_isolated_env_and_args() {
        let mut g = GameRuntimeOpt::default();
        assert!(!g.needs_isolated_env());
        g.separate_audio = true;
        assert!(g.needs_isolated_env());
        assert_eq!(GameRuntimeOpt::from_json(&g.to_value()), g);
        g.separate_audio = false;
        g.angle_backend = "gl".into();
        assert!(g.needs_isolated_env());
        let args = isolated_args("--disable-features=X --use-angle=d3d11 --remote-debugging-port=9 --process-per-tab", "gl");
        assert!(args.contains("--use-angle=gl"));
        assert!(!args.contains("--use-angle=d3d11 "));
        assert!(!args.contains("remote-debugging"));
        assert!(args.contains("--process-per-tab"));
        assert_eq!(GameRuntimeOpt::from_json(&json!({"angle_backend": "vulkan"})).angle_backend, "default");
        let p = isolated_udf(Path::new("C:/x"), "aigis/../evil");
        assert!(p.ends_with("aigis____evil"));
    }

    #[test]
    fn angle_fallback_only_early_and_non_default() {
        assert!(should_fallback_angle("gl", 10));
        assert!(!should_fallback_angle("gl", 31));
        assert!(!should_fallback_angle("default", 1));
    }

    #[test]
    fn recording_target_is_muted_only_by_the_player() {
        let c = RuntimeOptConfig::default();
        assert!(engine_mute(&c, false, true, 100, false));
        assert!(engine_mute(&c, false, false, 0, false));
        // 自動の消音・音量 0 は録画中のゲームに効かせない
        assert!(!engine_mute(&c, false, true, 0, true));
        // F4・タイルの消音は録画中でも音が止まる
        assert!(engine_mute(&c, true, false, 100, true));
        let off = RuntimeOptConfig { sync_webview_engine_mute: false, ..c };
        assert!(!engine_mute(&off, false, false, 0, false));
    }

    #[test]
    fn job_cap_on_self_child_is_safe_noop_for_bad_pid() {
        assert_eq!(cap_pids(99, &[0]), 0);
        uncap(99);
        forget(99);
        set_mini(5, true);
        assert!(is_mini(5));
        forget(5);
        assert!(!is_mini(5));
    }

    #[test]
    fn initial_gpu_mode_by_vram() {
        assert_eq!(initial_gpu_mode(None).0, "cas");
        assert_eq!(initial_gpu_mode(Some(512)).0, "cas");
        assert_eq!(initial_gpu_mode(Some(2048)).0, "anime4k");
        assert_eq!(initial_gpu_mode(Some(12288)).0, "anime4k_cnn");
    }
}
