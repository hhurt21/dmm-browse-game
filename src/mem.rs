//! 自分と子孫プロセス（WebView2 の各役）の専用メモリと CPU 使用率を数え、
//! 優先度ブースト＆Windows 省電力スロットリング（EcoQoS）解除を行う。

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, K32EmptyWorkingSet, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
    ABOVE_NORMAL_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, PROCESS_SET_QUOTA,
};

const STARTUP_SCAN_WINDOW: Duration = Duration::from_secs(15);
const RESCAN_INTERVAL: Duration = Duration::from_secs(8);

pub struct Usage {
    pub private_mb: u64,
    pub processes: usize,
    pub cpu_percent: f32,
    pub top_core_percent: f32,
    pub boosted: usize,
    pub boost_failed: usize,
    pub vram_used_mb: u64,
    pub vram_budget_mb: u64,
}

/// v1.1.1 音量を触ってよいプロセス：自分と、自分の子孫で起動時刻の確かめが取れた msedgewebview2.exe だけ
/// （他のアプリの WebView2 の音量を変えない）
pub fn process_tree_pids() -> Vec<u32> {
    let me = std::process::id();
    let mut names = HashMap::new();
    let tree = discover_tree_ex(me, Some(&mut names));
    volume_targets(me, tree, &names)
}

/// v1.3.1（F-05）音量を触る相手を決める（試験できるよう OS から切り離した部分）：自分と、子孫の msedgewebview2.exe だけ
fn volume_targets(me: u32, tree: Vec<u32>, names: &HashMap<u32, String>) -> Vec<u32> {
    tree.into_iter()
        .filter(|p| *p == me || names.get(p).map(|n| n.eq_ignore_ascii_case("msedgewebview2.exe")).unwrap_or(false))
        .collect()
}

/// 指定の WebView2 ブラウザープロセスとその子孫（音声プロセスを含む）。
/// 根が msedgewebview2.exe でなければ空（PID が再利用されて別のアプリになったときに名前を当てないため）
pub fn webview_tree_of(root: u32) -> Vec<u32> {
    let mut names = HashMap::new();
    let tree = discover_tree_ex(root, Some(&mut names));
    let is_wv = |p: &u32| names.get(p).map(|n: &String| n.eq_ignore_ascii_case("msedgewebview2.exe")).unwrap_or(false);
    if !is_wv(&root) {
        return Vec::new();
    }
    tree.into_iter().filter(is_wv).collect()
}

/// v1.4.0（F-08）指定したプロセスの使っていないメモリ（ワーキングセット）を Windows へ返す。返せた数
pub fn trim_pids(pids: &[u32]) -> usize {
    let mut n = 0;
    for &pid in pids {
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                if K32EmptyWorkingSet(h).as_bool() {
                    n += 1;
                }
                let _ = CloseHandle(h);
            }
        }
    }
    n
}

/// 自分と WebView2 子プロセス群の未使用ワーキングセット（物理 RAM ページ）を安全に解放する。
pub fn trim_process_tree_memory() -> usize {
    let mut trimmed = 0usize;
    for pid in discover_tree(std::process::id()) {
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                if K32EmptyWorkingSet(h).as_bool() {
                    trimmed += 1;
                }
                let _ = CloseHandle(h);
            }
        }
    }
    trimmed
}

fn discover_tree(root: u32) -> Vec<u32> {
    discover_tree_ex(root, None)
}

fn discover_tree_ex(root: u32, mut names: Option<&mut HashMap<u32, String>>) -> Vec<u32> {
    let mut map: HashMap<u32, Vec<u32>> = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return vec![root];
        };
        let mut e = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                if e.th32ProcessID != e.th32ParentProcessID {
                    map.entry(e.th32ParentProcessID).or_default().push(e.th32ProcessID);
                }
                if let Some(n) = names.as_deref_mut() {
                    let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
                    n.insert(e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..len]));
                }
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    walk_tree(root, &map, creation_time)
}

/// 親子の表から根の子孫を集める。親が先に終わって PID が再利用されると、無関係なプロセス（他アプリの WebView2 など）の
/// 「親 PID」が自分と一致してしまう。子は親より後に起動しているはずなので、起動時刻で確かめる。
/// どちらかの起動時刻が読めないときは子孫に数えない（確かめられたものだけ）
fn walk_tree(root: u32, map: &HashMap<u32, Vec<u32>>, ctime: impl Fn(u32) -> Option<u64>) -> Vec<u32> {
    let mut stack = vec![root];
    let mut visited = HashSet::with_capacity(16);
    let mut pids = Vec::with_capacity(16);
    while let Some(pid) = stack.pop() {
        if !visited.insert(pid) {
            continue;
        }
        pids.push(pid);
        if let Some(kids) = map.get(&pid) {
            let parent_at = ctime(pid);
            for &k in kids {
                if let (Some(p), Some(c)) = (parent_at, ctime(k)) {
                    if c >= p {
                        stack.push(k);
                    }
                }
            }
        }
    }
    pids
}

/// プロセスの起動時刻（FILETIME の 100ns 単位）。開けなければ None
fn creation_time(pid: u32) -> Option<u64> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut c, mut e, mut k, mut u) = Default::default();
        let r = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).is_ok().then(|| ft(c));
        let _ = CloseHandle(h);
        r
    }
}

fn ft(t: FILETIME) -> u64 {
    ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64
}

unsafe fn read(h: HANDLE) -> (u64, u64) {
    let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
    let mem = if GetProcessMemoryInfo(
        h,
        &mut c as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
        size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
    )
    .is_ok()
    {
        c.PrivateUsage as u64
    } else {
        0
    };
    let (mut a, mut b, mut k, mut u) = Default::default();
    let cpu = if GetProcessTimes(h, &mut a, &mut b, &mut k, &mut u).is_ok() {
        ft(k).saturating_add(ft(u))
    } else {
        0
    };
    (mem, cpu)
}

fn boost(pid: u32) -> bool {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let a = SetPriorityClass(h, ABOVE_NORMAL_PRIORITY_CLASS).is_ok();
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        let b = SetProcessInformation(
            h,
            ProcessPowerThrottling,
            &state as *const _ as *const core::ffi::c_void,
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .is_ok();
        let _ = CloseHandle(h);
        a && b
    }
}

pub struct Sampler {
    last: Option<(Instant, HashMap<u32, u64>)>,
    cores: f32,
    boost: bool,
    tuned: HashMap<u32, bool>,
    pids: Vec<u32>,
    started_at: Instant,
    last_scan: Option<Instant>,
}

impl Sampler {
    pub fn new(boost: bool) -> Self {
        Sampler {
            last: None,
            cores: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f32,
            boost,
            tuned: HashMap::new(),
            pids: Vec::new(),
            started_at: Instant::now(),
            last_scan: None,
        }
    }

    fn read_pids(&self) -> (u64, HashMap<u32, u64>, bool) {
        let mut total = 0u64;
        let mut cpu_now: HashMap<u32, u64> = HashMap::with_capacity(self.pids.len());
        let mut missing = false;
        for &pid in &self.pids {
            unsafe {
                if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                    let (m, c) = read(h);
                    total = total.saturating_add(m);
                    cpu_now.insert(pid, c);
                    let _ = CloseHandle(h);
                } else {
                    missing = true;
                }
            }
        }
        (total, cpu_now, missing)
    }

    pub fn measure(&mut self) -> Usage {
        let now = Instant::now();
        let need_scan = self.pids.is_empty()
            || self.started_at.elapsed() < STARTUP_SCAN_WINDOW
            || self.last_scan.map(|t| t.elapsed() >= RESCAN_INTERVAL).unwrap_or(true);
        if need_scan {
            self.pids = discover_tree(std::process::id());
            self.last_scan = Some(now);
        }
        let (mut total, mut cpu_now, missing) = self.read_pids();
        if missing && !need_scan {
            self.pids = discover_tree(std::process::id());
            self.last_scan = Some(now);
            let res = self.read_pids();
            total = res.0;
            cpu_now = res.1;
        }
        let mut cpu_percent = 0.0;
        let mut top_core_percent = 0.0;
        if let Some((t0, prev)) = &self.last {
            let wall = now.saturating_duration_since(*t0).as_secs_f32();
            if wall > 0.0 {
                let mut sum_delta = 0u64;
                let mut max_delta = 0u64;
                for (pid, c) in &cpu_now {
                    if let Some(p) = prev.get(pid) {
                        let d = c.saturating_sub(*p);
                        sum_delta = sum_delta.saturating_add(d);
                        if d > max_delta {
                            max_delta = d;
                        }
                    }
                }
                let core = |d: u64| (d as f32 / 1e7) / wall * 100.0;
                cpu_percent = core(sum_delta) / self.cores.max(1.0);
                top_core_percent = core(max_delta);
            }
        }
        let processes = cpu_now.len();
        if self.boost {
            self.tuned.retain(|pid, _| cpu_now.contains_key(pid));
            // Edge / Windows がフォーカス喪失やバックグラウンド遷移時に EcoQoS を再適用することがあるため、
            // 再スキャン周期（および未調整プロセス検出時）ごとに優先度と EcoQoS 解除を掛け直す
            for pid in cpu_now.keys() {
                // 省メモリ制御（memory_opt）で裏ゲームに EcoQoS を当てた PID はブースト（EcoQoS 解除）しない
                if crate::memory_opt::eco_qos::is_eco(*pid) {
                    self.tuned.remove(pid);
                    continue;
                }
                if need_scan || !self.tuned.contains_key(pid) {
                    self.tuned.insert(*pid, boost(*pid));
                }
            }
        }
        let boosted = self.tuned.values().filter(|ok| **ok).count();
        let boost_failed = self.tuned.len() - boosted;
        let (vram_used_mb, vram_budget_mb) = crate::upscale::query_vram_usage_mb().unwrap_or((0, 0));
        self.last = Some((now, cpu_now));
        Usage {
            private_mb: total / (1024 * 1024),
            processes,
            cpu_percent,
            top_core_percent,
            boosted,
            boost_failed,
            vram_used_mb,
            vram_budget_mb,
        }
    }
}

#[cfg(test)]
mod tree_tests {
    use super::*;

    /// v1.3.1（F-05）他のアプリ（Discord・ブラウザ・他アプリの WebView2）の音量を動かさないことの確かめ
    #[test]
    fn volume_only_touches_own_webview2() {
        // 100 = 自分（起動 10）。101・102 = 自分の WebView2（起動 20・30）。103 = 自分が起動した ffmpeg（起動 40）
        // 200 = 再利用された PID で親が 100 に見える他アプリの WebView2（起動 5＝自分より前）
        // 300 = Discord（親 1）、301 = その子
        let mut map: HashMap<u32, Vec<u32>> = HashMap::new();
        map.insert(100, vec![101, 103, 200]);
        map.insert(101, vec![102]);
        map.insert(1, vec![300]);
        map.insert(300, vec![301]);
        let ct = |p: u32| match p {
            100 => Some(10),
            101 => Some(20),
            102 => Some(30),
            103 => Some(40),
            200 => Some(5),
            300 => Some(1),
            301 => Some(2),
            _ => None,
        };
        let tree = walk_tree(100, &map, ct);
        assert!(!tree.contains(&200), "自分より前に起動した他アプリの WebView2 は子孫にしない");
        assert!(!tree.contains(&300) && !tree.contains(&301));
        let names: HashMap<u32, String> = [(100, "browser-game-launcher.exe"), (101, "msedgewebview2.exe"), (102, "msedgewebview2.exe"), (103, "ffmpeg.exe"), (200, "msedgewebview2.exe")]
            .into_iter()
            .map(|(p, n)| (p, n.to_string()))
            .collect();
        let mut v = volume_targets(100, tree, &names);
        v.ssort();
        assert_eq!(v, vec![100, 101, 102]);
    }

    #[test]
    fn unknown_start_time_is_not_a_child() {
        let mut map: HashMap<u32, Vec<u32>> = HashMap::new();
        map.insert(100, vec![101]);
        let tree = walk_tree(100, &map, |p| if p == 100 { Some(10) } else { None });
        assert_eq!(tree, vec![100]);
    }
}
