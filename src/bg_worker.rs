//! v1.3.0 #6：ファイルの書き込み・集計・同期フォルダへの写しを UI スレッドから外す裏方（1 本のスレッド）。
//!
//! - 書き込みは出した順に 1 本のスレッドで行う（同じファイルへの書き込みが前後しない）
//! - `start()` 前（テストなど）は呼んだその場で書く
//! - 終了時は `flush()` で残りを書き切る（待つのは最大でも指定の時間まで）

use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

enum Job {
    Write(PathBuf, Vec<u8>),
    Append(PathBuf, Vec<u8>),
    Run(Box<dyn FnOnce() + Send>),
    Flush(Sender<()>),
}

static TX: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();

fn append_now(path: &std::path::Path, bytes: &[u8]) {
    use std::io::Write;
    if let Some(p) = path.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(bytes);
    }
}

fn exec(job: Job) {
    match job {
        Job::Write(p, b) => {
            let _ = crate::config::atomic_write(&p, &b);
        }
        Job::Append(p, b) => append_now(&p, &b),
        Job::Run(f) => f(),
        Job::Flush(done) => {
            let _ = done.send(());
        }
    }
}

/// 裏方を始める（何度呼んでも 1 回だけ）
pub fn start() {
    if TX.get().is_some() {
        return;
    }
    let (tx, rx) = channel::<Job>();
    if TX.set(Mutex::new(tx)).is_err() {
        return;
    }
    let _ = std::thread::Builder::new().name("bg-worker".into()).spawn(move || {
        while let Ok(job) = rx.recv() {
            exec(job);
        }
    });
}

fn send(job: Job) {
    match TX.get().and_then(|m| m.lock().ok()) {
        Some(tx) => {
            if let Err(e) = tx.send(job) {
                exec(e.0);
            }
        }
        None => exec(job),
    }
}

/// 置き換え書き（一時ファイルに書いてから付け替える）
pub fn write(path: PathBuf, bytes: Vec<u8>) {
    send(Job::Write(path, bytes));
}

/// 追記（CSV など）
pub fn append(path: PathBuf, bytes: Vec<u8>) {
    send(Job::Append(path, bytes));
}

/// 重い処理（集計・同期フォルダへの写し）
pub fn run(f: impl FnOnce() + Send + 'static) {
    send(Job::Run(Box::new(f)));
}

/// ここまでに出した仕事が終わるのを待つ（最大 `wait`）
pub fn flush(wait: Duration) {
    let (tx, rx) = channel();
    send(Job::Flush(tx));
    let _ = rx.recv_timeout(wait);
}

#[cfg(test)]
mod tests {
    #[test]
    fn writes_in_order_without_worker() {
        let d = std::env::temp_dir().join(format!("dfp_bg_{}", std::process::id()));
        let p = d.join("a.txt");
        super::write(p.clone(), b"1".to_vec());
        super::append(p.clone(), b"2".to_vec());
        super::flush(std::time::Duration::from_millis(100));
        assert_eq!(std::fs::read(&p).unwrap(), b"12");
        let _ = std::fs::remove_dir_all(&d);
    }
}
