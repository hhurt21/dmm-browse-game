//! 施策3：レンダラー PID ごとの EcoQoS（`SetProcessInformation(ProcessPowerThrottling)`）切り替え。
//!
//! 既存の優先度ブースト（mem::Sampler）は 8 秒ごとに全プロセスの EcoQoS を解除し直すため、
//! ここで EcoQoS を当てた PID は `is_eco` で見分けてブーストの対象から外す。

use std::collections::HashSet;
use std::mem::size_of;
use std::sync::Mutex;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{
    OpenProcess, ProcessPowerThrottling, SetProcessInformation, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION,
};

static ECO_PIDS: Mutex<Option<HashSet<u32>>> = Mutex::new(None);

pub fn is_eco(pid: u32) -> bool {
    ECO_PIDS
        .lock()
        .map(|g| g.as_ref().map(|s| s.contains(&pid)).unwrap_or(false))
        .unwrap_or(false)
}

fn mark(pid: u32, on: bool) {
    if let Ok(mut g) = ECO_PIDS.lock() {
        let set = g.get_or_insert_with(HashSet::new);
        if on {
            set.insert(pid);
        } else {
            set.remove(&pid);
        }
    }
}

/// `on = true` で効率モード（省電力コア優先）、`false` でフル性能へ戻す。自プロセスには当てない。
pub fn set_eco(pid: u32, on: bool) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    let ok = unsafe {
        match OpenProcess(PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => {
                let state = PROCESS_POWER_THROTTLING_STATE {
                    Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                    ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
                    StateMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
                };
                let r = SetProcessInformation(
                    h,
                    ProcessPowerThrottling,
                    &state as *const _ as *const core::ffi::c_void,
                    size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
                )
                .is_ok();
                let _ = CloseHandle(h);
                r
            }
            Err(_) => false,
        }
    };
    // 解除はプロセスが消えていても印を外す（PID 再利用で別プロセスを誤って除外しないように）
    if on {
        if ok {
            mark(pid, true);
        }
    } else {
        mark(pid, false);
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_throttles_self_or_pid_zero() {
        assert!(!set_eco(0, true));
        assert!(!set_eco(std::process::id(), true));
        assert!(!is_eco(std::process::id()));
    }
}
