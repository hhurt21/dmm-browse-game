//! 施策2：ゲームごとのレンダラー PID 特定（WebView2 公式 API）と、
//! バックグラウンドスレッドでの `EmptyWorkingSet` / EcoQoS 実行（ガードレール4）。
//!
//! PID は `ICoreWebView2Environment13::GetProcessExtendedInfos` で取り、
//! そのレンダラーが受け持つフレームを親までたどった「最上位フレーム ID」が
//! 対象ゲームのメインフレーム ID（`ICoreWebView2_20::FrameId`）だけのものに限る。
//! 他のゲームと共有しているレンダラー・GPU プロセス・ブラウザ本体には触らない。

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::mem::size_of;
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use webview2_com::GetProcessExtendedInfosCompletedHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2Environment13, ICoreWebView2FrameInfo, ICoreWebView2FrameInfo2,
    ICoreWebView2ProcessExtendedInfoCollection, ICoreWebView2_20, COREWEBVIEW2_PROCESS_KIND,
    COREWEBVIEW2_PROCESS_KIND_RENDERER,
};
use windows::core::{Interface, BOOL};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows::Win32::System::Memory::{
    PrefetchVirtualMemory, VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_PRIVATE, PAGE_GUARD, PAGE_NOACCESS,
    WIN32_MEMORY_RANGE_ENTRY,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_VM_OPERATION,
};

use super::eco_qos;

enum Job {
    /// Stage 1：ワーキングセット解放＋EcoQoS
    Light { pids: Vec<u32>, trim: bool, eco: bool },
    /// 表に戻したゲームの、Windows へ返していたメモリをまとめて読み戻す
    Fetch { pids: Vec<u32> },
    /// EcoQoS だけ切り替える（Multi-View 非選択タイルのソフト EcoQoS・復帰）
    Eco { pids: Vec<u32>, on: bool },
}

fn worker() -> &'static Sender<Job> {
    static TX: OnceLock<Sender<Job>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let _ = std::thread::Builder::new()
            .name("memory-opt".into())
            .spawn(move || {
                for job in rx {
                    match job {
                        Job::Light { pids, trim, eco } => {
                            for pid in pids {
                                if eco {
                                    eco_qos::set_eco(pid, true);
                                }
                                if trim {
                                    empty_working_set(pid);
                                }
                            }
                        }
                        Job::Fetch { pids } => {
                            let until = Instant::now() + FETCH_AT_MOST;
                            for pid in pids {
                                fetch_back(pid, until);
                            }
                        }
                        Job::Eco { pids, on } => {
                            for pid in pids {
                                eco_qos::set_eco(pid, on);
                            }
                        }
                    }
                }
            });
        tx
    })
}

pub fn queue_light(pids: Vec<u32>, trim: bool, eco: bool) {
    if !pids.is_empty() && (trim || eco) {
        let _ = worker().send(Job::Light { pids, trim, eco });
    }
}

pub fn queue_eco(pids: Vec<u32>, on: bool) {
    if !pids.is_empty() {
        let _ = worker().send(Job::Eco { pids, on });
    }
}

pub fn queue_fetch(pids: Vec<u32>) {
    if !pids.is_empty() {
        let _ = worker().send(Job::Fetch { pids });
    }
}

/// 読み戻しにかける時間の上限。ディスクが混んでいるとき、使うか分からないメモリのために待たせない
const FETCH_AT_MOST: Duration = Duration::from_millis(700);
/// 1 回に頼む大きさ
const FETCH_PIECE: usize = 16 << 20;

/// (先頭, 長さ) の並びを、合わせて `piece` バイトまでの組に分ける
fn split_pieces(ranges: &[(usize, usize)], piece: usize) -> Vec<Vec<(usize, usize)>> {
    let mut out = Vec::new();
    let (mut cur, mut room) = (Vec::new(), piece);
    for &(mut at, mut left) in ranges {
        while left > 0 {
            let len = left.min(room);
            cur.push((at, len));
            at += len;
            left -= len;
            room -= len;
            if room == 0 {
                out.push(std::mem::take(&mut cur));
                room = piece;
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Windows へ返したメモリを、ページが 1 か所ずつ取りに行く前にまとめて読み戻す（Tsubu Browser の memory_guard.rs と同じやり方）。
/// 何もしないと、表に戻した直後のクリックが小さな読み込みの積み重ねで遅れる。
/// 読んだ分はページが使うまで「空き」に数えられるので、使用量は増えない。ただの頼みごとなので、失敗してもページは動く。
/// 戻り値は頼めた組の数
fn fetch_back(pid: u32, until: Instant) -> usize {
    if pid == 0 {
        return 0;
    }
    let mut done = 0;
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION, false, pid) else {
            return 0;
        };
        let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(4096);
        let mut at = 0usize;
        let mut info = MEMORY_BASIC_INFORMATION::default();
        while VirtualQueryEx(h, Some(at as *const _), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) != 0 {
            if info.State == MEM_COMMIT && info.Type == MEM_PRIVATE && (info.Protect & (PAGE_GUARD | PAGE_NOACCESS)).0 == 0 {
                ranges.push((info.BaseAddress as usize, info.RegionSize));
            }
            match (info.BaseAddress as usize).checked_add(info.RegionSize) {
                Some(next) if next > at => at = next,
                _ => break,
            }
        }
        for piece in split_pieces(&ranges, FETCH_PIECE) {
            if Instant::now() >= until {
                break;
            }
            let list: Vec<WIN32_MEMORY_RANGE_ENTRY> = piece
                .into_iter()
                .map(|(at, len)| WIN32_MEMORY_RANGE_ENTRY { VirtualAddress: at as *mut _, NumberOfBytes: len })
                .collect();
            if PrefetchVirtualMemory(h, &list, 0).is_ok() {
                done += 1;
            }
        }
        let _ = CloseHandle(h);
    }
    done
}

fn empty_working_set(pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let ok = K32EmptyWorkingSet(h).as_bool();
        let _ = CloseHandle(h);
        ok
    }
}

/// (PID, そのレンダラーが受け持つフレームの最上位 ID の一覧) から、`main_id` 専用のレンダラーだけ選ぶ
pub fn exclusive_renderer_pids(entries: &[(u32, Vec<u32>)], main_id: u32) -> Vec<u32> {
    let mut out: Vec<u32> = entries
        .iter()
        .filter(|(pid, roots)| *pid != 0 && !roots.is_empty() && roots.iter().all(|r| *r == main_id))
        .map(|(pid, _)| *pid)
        .collect();
    out.ssort();
    out.dedup();
    out
}

unsafe fn root_frame_id(frame: &ICoreWebView2FrameInfo) -> Option<u32> {
    let mut cur = frame.clone();
    for _ in 0..32 {
        let f2 = cur.cast::<ICoreWebView2FrameInfo2>().ok()?;
        match f2.ParentFrameInfo() {
            Ok(parent) => cur = parent,
            Err(_) => {
                let mut id = 0u32;
                f2.FrameId(&mut id).ok()?;
                return Some(id);
            }
        }
    }
    None
}

unsafe fn collect_entries(coll: &ICoreWebView2ProcessExtendedInfoCollection) -> Vec<(u32, Vec<u32>)> {
    let mut out = Vec::new();
    let mut count = 0u32;
    if coll.Count(&mut count).is_err() {
        return out;
    }
    for i in 0..count {
        let Ok(ext) = coll.GetValueAtIndex(i) else { continue };
        let Ok(info) = ext.ProcessInfo() else { continue };
        let mut kind = COREWEBVIEW2_PROCESS_KIND::default();
        if info.Kind(&mut kind).is_err() || kind != COREWEBVIEW2_PROCESS_KIND_RENDERER {
            continue;
        }
        let mut pid = 0i32;
        if info.ProcessId(&mut pid).is_err() || pid <= 0 {
            continue;
        }
        let mut roots = Vec::new();
        if let Ok(frames) = ext.AssociatedFrameInfos() {
            if let Ok(it) = frames.GetIterator() {
                let mut has = BOOL(0);
                let _ = it.HasCurrent(&mut has);
                while has.as_bool() {
                    if let Ok(f) = it.GetCurrent() {
                        if let Some(r) = root_frame_id(&f) {
                            roots.push(r);
                        }
                    }
                    let mut moved = BOOL(0);
                    if it.MoveNext(&mut moved).is_err() || !moved.as_bool() {
                        break;
                    }
                    has = BOOL(1);
                }
            }
        }
        out.push((pid as u32, roots));
    }
    out
}

/// UI スレッドから呼ぶ（WebView2 の API は UI スレッド専用）。結果は非同期に UI スレッドで返る。
/// 取れなかったときは空の一覧を返す（何もしない＝安全側）。
pub fn resolve_renderer_pids(core: &ICoreWebView2, on_done: Box<dyn FnOnce(Vec<u32>)>) {
    let started = unsafe {
        (|| -> Option<(ICoreWebView2Environment13, u32)> {
            let c20 = core.cast::<ICoreWebView2_20>().ok()?;
            let mut main_id = 0u32;
            c20.FrameId(&mut main_id).ok()?;
            let env = crate::session::extract_webview_env(core)?;
            Some((env.cast::<ICoreWebView2Environment13>().ok()?, main_id))
        })()
    };
    let Some((env13, main_id)) = started else {
        on_done(Vec::new());
        return;
    };
    let slot = std::rc::Rc::new(std::cell::RefCell::new(Some(on_done)));
    let slot_cb = slot.clone();
    let handler = GetProcessExtendedInfosCompletedHandler::create(Box::new(move |res, coll| {
        let pids = match (res, coll) {
            (Ok(()), Some(c)) => exclusive_renderer_pids(&unsafe { collect_entries(&c) }, main_id),
            _ => Vec::new(),
        };
        if let Some(f) = slot_cb.borrow_mut().take() {
            f(pids);
        }
        Ok(())
    }));
    if unsafe { env13.GetProcessExtendedInfos(&handler) }.is_err() {
        if let Some(f) = slot.borrow_mut().take() {
            f(Vec::new());
        }
    }
}

/// #57：Windows が「メモリが少ない」と知らせているか（CreateMemoryResourceNotification）。
/// 知らせの口は最初の呼び出しで 1 回だけ作り、アプリが閉じるまで使い回す
pub fn system_low_memory() -> bool {
    use windows::Win32::System::Memory::{CreateMemoryResourceNotification, LowMemoryResourceNotification, QueryMemoryResourceNotification};
    static HANDLE: OnceLock<isize> = OnceLock::new();
    let h = *HANDLE.get_or_init(|| unsafe {
        CreateMemoryResourceNotification(LowMemoryResourceNotification)
            .map(|h| h.0 as isize)
            .unwrap_or(0)
    });
    if h == 0 {
        return false;
    }
    let mut state = BOOL(0);
    unsafe { QueryMemoryResourceNotification(windows::Win32::Foundation::HANDLE(h as *mut _), &mut state) }.is_ok() && state.as_bool()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_keep_every_byte_and_the_limit() {
        let ranges = [(0usize, 10usize), (100, 5), (200, 33)];
        let p = split_pieces(&ranges, 16);
        assert!(p.iter().all(|x| x.iter().map(|r| r.1).sum::<usize>() <= 16));
        assert_eq!(p.iter().flatten().map(|r| r.1).sum::<usize>(), 48);
        assert_eq!(p[0], vec![(0, 10), (100, 5), (200, 1)]);
        assert!(split_pieces(&[], 16).is_empty());
    }

    /// 自分のプロセスで、範囲を集めて頼むところまで通ることを確かめる
    #[test]
    fn fetch_back_works_on_a_live_process() {
        let keep = vec![1u8; 4 << 20];
        assert!(fetch_back(std::process::id(), Instant::now() + Duration::from_secs(20)) > 0);
        assert_eq!(fetch_back(0, Instant::now() + Duration::from_secs(1)), 0);
        assert_eq!(keep[keep.len() - 1], 1);
    }

    #[test]
    fn only_renderers_owned_by_one_game_are_selected() {
        let entries = vec![
            (100, vec![7, 7]),  // ゲーム 7 の外枠＋同一サイトの子フレーム
            (101, vec![7]),     // ゲーム 7 のゲーム本体 iframe（サイト分離）
            (102, vec![7, 9]),  // 別ゲームと共有しているレンダラー → 触らない
            (103, vec![]),      // フレームなし（サービスワーカー等）→ 触らない
            (104, vec![9]),
            (0, vec![7]),
        ];
        assert_eq!(exclusive_renderer_pids(&entries, 7), vec![100, 101]);
        assert_eq!(exclusive_renderer_pids(&entries, 9), vec![104]);
        assert!(exclusive_renderer_pids(&entries, 42).is_empty());
    }
}
