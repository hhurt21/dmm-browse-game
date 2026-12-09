//! #1 Multi-View パフォーマンス HUD。
//!
//! 各タイル（＝ゲーム）専用のレンダラーの RAM を別スレッドで数え、状態バッジ
//! （⚡高速 / 🍃EcoQoS / 💤休止）と合計 RAM・VRAM・録画のドロップ数を上部バーに出す。
//! PID の特定は memory_opt と同じ WebView2 公式 API（他のゲームと共有するプロセスは数えない）。

use std::mem::size_of;

use tao::event_loop::EventLoopProxy;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

use crate::session::UserEvent;

#[derive(Debug, Clone, PartialEq)]
pub struct TileStat {
    pub sid: usize,
    /// 専用レンダラーの確保メモリ（Private Bytes）
    pub private_mb: u64,
    /// 専用レンダラーの実メモリ（Working Set）。省メモリ中はここが下がる
    pub ws_mb: u64,
    pub procs: usize,
}

fn read_mem(pid: u32) -> Option<(u64, u64)> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
        let ok = GetProcessMemoryInfo(
            h,
            &mut c as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
        .is_ok();
        let _ = CloseHandle(h);
        ok.then_some((c.PrivateUsage as u64, c.WorkingSetSize as u64))
    }
}

/// UI スレッドで集めた (sid, PID 一覧) を別スレッドで計測し、結果を `FeatureEvent::HudStats` で返す（ガードレール4）
pub fn measure_async(pids_by_sid: Vec<(usize, Vec<u32>)>, proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        let stats: Vec<TileStat> = pids_by_sid
            .into_iter()
            .map(|(sid, pids)| {
                let mut p = 0u64;
                let mut w = 0u64;
                let mut n = 0usize;
                for pid in pids {
                    if let Some((pr, ws)) = read_mem(pid) {
                        p += pr;
                        w += ws;
                        n += 1;
                    }
                }
                TileStat { sid, private_mb: p / (1024 * 1024), ws_mb: w / (1024 * 1024), procs: n }
            })
            .collect();
        let _ = proxy.send_event(UserEvent::Feature(super::FeatureEvent::HudStats(stats)));
    });
}

/// 各ゲームの専用レンダラーの PID を WebView2 公式 API で集め（UI スレッド・非同期）、
/// そろったら別スレッドで RAM を数える
pub fn collect_and_measure(
    targets: Vec<(usize, webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2)>,
    proxy: EventLoopProxy<UserEvent>,
) {
    use std::cell::RefCell;
    use std::rc::Rc;
    if targets.is_empty() {
        return;
    }
    let total = targets.len();
    let acc: Rc<RefCell<Vec<(usize, Vec<u32>)>>> = Rc::new(RefCell::new(Vec::with_capacity(total)));
    for (sid, core) in targets {
        let acc2 = acc.clone();
        let px = proxy.clone();
        crate::memory_opt::working_set::resolve_renderer_pids(
            &core,
            Box::new(move |pids| {
                let done = {
                    let mut a = acc2.borrow_mut();
                    a.push((sid, pids));
                    (a.len() == total).then(|| a.clone())
                };
                if let Some(all) = done {
                    measure_async(all, px);
                }
            }),
        );
    }
}

/// タイルの状態バッジ（文字付き。記号だけにしない）
pub fn badge_for(stage: crate::memory_opt::Stage, soft_eco: bool, idle_saver: bool) -> &'static str {
    use crate::memory_opt::Stage;
    match stage {
        Stage::HiddenSuspend => "💤休止",
        Stage::HiddenLight => "🍃EcoQoS",
        Stage::Active if soft_eco || idle_saver => "🍃EcoQoS",
        Stage::Active => "⚡高速",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory_opt::Stage;

    #[test]
    fn badges_have_text_labels() {
        assert_eq!(badge_for(Stage::Active, false, false), "⚡高速");
        assert_eq!(badge_for(Stage::Active, true, false), "🍃EcoQoS");
        assert_eq!(badge_for(Stage::Active, false, true), "🍃EcoQoS");
        assert_eq!(badge_for(Stage::HiddenLight, false, false), "🍃EcoQoS");
        assert_eq!(badge_for(Stage::HiddenSuspend, false, false), "💤休止");
    }

    #[test]
    fn reads_own_process_memory() {
        let (p, w) = read_mem(std::process::id()).expect("自プロセスは読める");
        assert!(p > 0 && w > 0);
    }
}
