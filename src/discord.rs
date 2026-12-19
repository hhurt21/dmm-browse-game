//! Discord Rich Presence（Windows Named Pipe `\\.\pipe\discord-ipc-0..9` 直接通信・外部クレート不要）。
//! 遊んでいる PC / ブラウザゲーム名を Discord ステータスへ表示する。

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;
const OP_CLOSE: u32 = 2;
const OP_PING: u32 = 3;

#[derive(Clone, PartialEq, Eq)]
struct Desired {
    enabled: bool,
    app_id: String,
    details: String,
    state_text: String,
}

pub struct DiscordRpc {
    desired: Arc<Mutex<Desired>>,
    wake: Arc<Condvar>,
    status: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
}

impl DiscordRpc {
    pub fn spawn(enabled: bool, app_id: String) -> Self {
        let desired = Arc::new(Mutex::new(Desired {
            enabled,
            app_id,
            details: "ブラゲランチャー".to_string(),
            state_text: "ランチャー待機中".to_string(),
        }));
        let wake = Arc::new(Condvar::new());
        let status = Arc::new(Mutex::new(if enabled { "接続待機中".into() } else { "オフ".into() }));
        let stop = Arc::new(AtomicBool::new(false));
        let d = desired.clone();
        let w = wake.clone();
        let st = status.clone();
        let fl = stop.clone();
        std::thread::spawn(move || run_worker(d, w, st, fl));
        DiscordRpc { desired, wake, status, stop }
    }

    pub fn configure(&self, enabled: bool, app_id: &str, details: &str, state_text: &str) {
        if let Ok(mut d) = self.desired.lock() {
            let trimmed = app_id.trim();
            if d.enabled == enabled && d.app_id == trimmed && d.details == details && d.state_text == state_text {
                return;
            }
            d.enabled = enabled;
            d.app_id = trimmed.to_string();
            d.details = details.to_string();
            d.state_text = state_text.to_string();
        }
        self.wake.notify_all();
    }

    pub fn status_text(&self) -> String {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn shutdown(&self) {
        // 見張り側が「止めるか」を見てから眠るまでの間に合図を出すと取りこぼすので、同じ鍵を持って立てる
        {
            let _g = self.desired.lock();
            self.stop.store(true, Ordering::Relaxed);
        }
        self.wake.notify_all();
    }
}

fn encode_frame(op: u32, payload: &Value) -> Vec<u8> {
    let body = payload.to_string();
    let len = body.len() as u32;
    let mut buf = Vec::with_capacity(8 + body.len());
    buf.extend_from_slice(&op.to_le_bytes());
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(body.as_bytes());
    buf
}

fn build_set_activity(
    pid: u32,
    start_epoch: u64,
    details: Option<&str>,
    state_text: Option<&str>,
    nonce: u64,
) -> Value {
    let activity = match details {
        Some(det) => json!({
            "details": det,
            "state": state_text.unwrap_or("プレイ中"),
            "timestamps": { "start": start_epoch },
        }),
        None => Value::Null,
    };
    json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": pid,
            "activity": activity,
        },
        "nonce": format!("playcockpit-{nonce}"),
    })
}

fn send_frame(pipe: &mut File, op: u32, payload: &Value) -> std::io::Result<()> {
    let bytes = encode_frame(op, payload);
    pipe.write_all(&bytes)?;
    pipe.flush()
}

fn read_frame(pipe: &mut File) -> std::io::Result<(u32, Vec<u8>)> {
    let mut hdr = [0u8; 8];
    pipe.read_exact(&mut hdr)?;
    let op = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
    if len > 1024 * 1024 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut body = vec![0u8; len];
    if len > 0 {
        pipe.read_exact(&mut body)?;
    }
    Ok((op, body))
}

fn connect_discord(app_id: &str) -> Option<File> {
    for i in 0..10 {
        let path = format!(r"\\.\pipe\discord-ipc-{i}");
        let Ok(mut f) = OpenOptions::new().read(true).write(true).open(&path) else {
            continue;
        };
        let hs = json!({ "v": 1, "client_id": app_id });
        if send_frame(&mut f, OP_HANDSHAKE, &hs).is_err() {
            continue;
        }
        if let Ok((op, _)) = read_frame(&mut f) {
            if op == OP_FRAME {
                return Some(f);
            }
        }
    }
    None
}

fn set_status(slot: &Arc<Mutex<String>>, msg: &str) {
    if let Ok(mut s) = slot.lock() {
        if *s != msg {
            *s = msg.to_string();
        }
    }
}

fn wait_wake(desired: &Mutex<Desired>, wake: &Condvar, stop: &AtomicBool, cur: &Desired, timeout: Option<Duration>) {
    let Ok(g) = desired.lock() else { return };
    if stop.load(Ordering::Relaxed) || *g != *cur {
        return;
    }
    match timeout {
        Some(dur) => drop(wake.wait_timeout(g, dur)),
        None => drop(wake.wait(g)),
    }
}

fn run_worker(desired: Arc<Mutex<Desired>>, wake: Arc<Condvar>, status: Arc<Mutex<String>>, stop: Arc<AtomicBool>) {
    let pid = std::process::id();
    let start_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut pipe: Option<File> = None;
    let mut connected_id = String::new();
    let mut last_key = (String::new(), String::new());
    let mut last_try: Option<Instant> = None;
    let mut last_ping = Instant::now();
    let mut nonce = 1u64;

    while !stop.load(Ordering::Relaxed) {
        let cur = desired.lock().map(|d| d.clone()).unwrap_or(Desired {
            enabled: false,
            app_id: String::new(),
            details: String::new(),
            state_text: String::new(),
        });
        let app_id = cur.app_id.trim();

        if !cur.enabled {
            if let Some(mut f) = pipe.take() {
                nonce += 1;
                let _ = send_frame(&mut f, OP_FRAME, &build_set_activity(pid, start_epoch, None, None, nonce));
                let _ = send_frame(&mut f, OP_CLOSE, &json!({}));
            }
            connected_id.clear();
            last_key = (String::new(), String::new());
            set_status(&status, "オフ");
            wait_wake(&desired, &wake, &stop, &cur, None);
            continue;
        }

        if app_id.is_empty() || !app_id.bytes().all(|b| b.is_ascii_digit()) {
            if let Some(mut f) = pipe.take() {
                let _ = send_frame(&mut f, OP_CLOSE, &json!({}));
            }
            connected_id.clear();
            set_status(&status, "Discord Application ID を入力してください");
            wait_wake(&desired, &wake, &stop, &cur, None);
            continue;
        }

        if connected_id != app_id {
            if let Some(mut f) = pipe.take() {
                let _ = send_frame(&mut f, OP_CLOSE, &json!({}));
            }
            connected_id.clear();
            last_key = (String::new(), String::new());
        }

        if pipe.is_none() {
            if let Some(t) = last_try {
                let elapsed = t.elapsed();
                if elapsed < Duration::from_secs(10) {
                    wait_wake(&desired, &wake, &stop, &cur, Some(Duration::from_secs(10) - elapsed));
                    continue;
                }
            }
            last_try = Some(Instant::now());
            match connect_discord(app_id) {
                Some(f) => {
                    pipe = Some(f);
                    connected_id = app_id.to_string();
                    last_key = (String::new(), String::new());
                    set_status(&status, "Discord に表示中");
                }
                None => {
                    set_status(&status, "Discord 未起動（起動すると自動で表示します）");
                    wait_wake(&desired, &wake, &stop, &cur, Some(Duration::from_secs(10)));
                    continue;
                }
            }
        }

        if let Some(f) = pipe.as_mut() {
            if last_key.0 != cur.details || last_key.1 != cur.state_text {
                nonce += 1;
                let payload = build_set_activity(pid, start_epoch, Some(&cur.details), Some(&cur.state_text), nonce);
                if send_frame(f, OP_FRAME, &payload).is_ok() && read_frame(f).is_ok() {
                    last_key = (cur.details.clone(), cur.state_text.clone());
                    last_ping = Instant::now();
                    set_status(&status, "Discord に表示中");
                } else {
                    pipe = None;
                    connected_id.clear();
                    last_key = (String::new(), String::new());
                    set_status(&status, "Discord 再接続待ち");
                    continue;
                }
            } else if last_ping.elapsed() >= Duration::from_secs(25) {
                last_ping = Instant::now();
                if send_frame(f, OP_PING, &json!({})).is_err() || read_frame(f).is_err() {
                    pipe = None;
                    connected_id.clear();
                    last_key = (String::new(), String::new());
                    set_status(&status, "Discord 再接続待ち");
                    continue;
                }
            }
        }

        let next_ping = Duration::from_secs(25).saturating_sub(last_ping.elapsed()).max(Duration::from_millis(500));
        wait_wake(&desired, &wake, &stop, &cur, Some(next_ping));
    }

    if let Some(mut f) = pipe.take() {
        nonce += 1;
        let _ = send_frame(&mut f, OP_FRAME, &build_set_activity(pid, start_epoch, None, None, nonce));
        let _ = send_frame(&mut f, OP_CLOSE, &json!({}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_encoding_matches_discord_ipc_v1() {
        let p = json!({ "v": 1, "client_id": "123456" });
        let f = encode_frame(OP_HANDSHAKE, &p);
        assert_eq!(u32::from_le_bytes([f[0], f[1], f[2], f[3]]), OP_HANDSHAKE);
        let len = u32::from_le_bytes([f[4], f[5], f[6], f[7]]) as usize;
        assert_eq!(len, f.len() - 8);
    }

    #[test]
    fn activity_payload_includes_game_details() {
        let p = build_set_activity(42, 1700000000, Some("艦隊これくしょん"), Some("プレイ中"), 7);
        assert_eq!(p["args"]["activity"]["details"], "艦隊これくしょん");
        assert_eq!(p["args"]["activity"]["state"], "プレイ中");
    }
}
