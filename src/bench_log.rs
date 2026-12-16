//! #58 起動の速さを測る記録（3 つのリポジトリで同じファイル・標準ライブラリだけ）。
//!
//! `--bench` を付けて起動したときだけ動く。付けないときは `mark` は何もしない（AtomicBool を 1 回読むだけ）。
//! 書き出し先は `--bench-out=<ファイル>`（または `--bench-out <ファイル>`）、無ければ `<データフォルダ>\logs\bench.jsonl`。
//! 1 回の起動で 1 行の JSON を足す（JSON Lines）。各目印は起動からのミリ秒で、最初の 1 回だけ残す。
//!
//! 目印（3 つのアプリで同じ名前）：
//! - `s1_window_created`：メインの窓ができた
//! - `s2_env_ready`：最初の WebView2 が使えるようになった（ハンドラを付け始めるところ）
//! - `s3_webview_ready`：最初の WebView2 のハンドラを付け終えた
//! - `s4_dom_ready`：最初のゲーム画面のページから page_ready が届いた
//! - `s5_first_paint`：最初のゲーム画面の大きさが届いた（ゲームの枠が描かれた）。ここで書き出す
//! - `launcher_first_paint`：ネイティブの画面（ランチャーなど）を初めて描いた
//!
//! 起点はプロセスの開始ではなく `init` を呼んだ時刻（main の最初で呼ぶ）。
//! 数字は測った PC・ゲーム・回線で大きく変わるので、比べるときは同じ PC で何回か測る。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// 書き出しのきっかけになる目印
pub const LAST_MARK: &str = "s5_first_paint";

static ON: AtomicBool = AtomicBool::new(false);
static STATE: OnceLock<Mutex<State>> = OnceLock::new();

struct State {
    start: Instant,
    started_unix_ms: u64,
    app: &'static str,
    version: &'static str,
    out: PathBuf,
    marks: Vec<(&'static str, u64)>,
    written: bool,
}

/// 起動引数から書き出し先を決める。`--bench` が無ければ None
pub fn out_path_from_args(args: &[String], default_dir: &Path) -> Option<PathBuf> {
    if !args.iter().any(|a| a == "--bench" || a == "--bench-out" || a.starts_with("--bench-out=")) {
        return None;
    }
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if let Some(p) = a.strip_prefix("--bench-out=") {
            let p = p.trim().trim_matches('"');
            if !p.is_empty() {
                return Some(PathBuf::from(p));
            }
        } else if a == "--bench-out" {
            if let Some(p) = it.next().map(|s| s.trim().trim_matches('"')).filter(|s| !s.is_empty() && !s.starts_with("--")) {
                return Some(PathBuf::from(p));
            }
        }
    }
    Some(default_dir.join("logs").join("bench.jsonl"))
}

/// main の最初で 1 回呼ぶ。`default_dir` はデータフォルダ
pub fn init(app: &'static str, version: &'static str, args: &[String], default_dir: &Path) {
    let Some(out) = out_path_from_args(args, default_dir) else { return };
    let started_unix_ms =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let st = State { start: Instant::now(), started_unix_ms, app, version, out, marks: Vec::new(), written: false };
    if STATE.set(Mutex::new(st)).is_ok() {
        ON.store(true, Ordering::Release);
    }
}

pub fn enabled() -> bool {
    ON.load(Ordering::Acquire)
}

/// 目印を付ける（同じ名前は最初の 1 回だけ）。`LAST_MARK` で書き出す
pub fn mark(name: &'static str) {
    if !enabled() {
        return;
    }
    let Some(m) = STATE.get() else { return };
    let mut st = m.lock().unwrap_or_else(|e| e.into_inner());
    if st.written || st.marks.iter().any(|(n, _)| *n == name) {
        return;
    }
    let ms = st.start.elapsed().as_millis() as u64;
    st.marks.push((name, ms));
    if name == LAST_MARK {
        write_out(&mut st);
    }
}

/// 終わるときに呼ぶ（LAST_MARK まで届かなかった起動も残す）
pub fn flush() {
    if !enabled() {
        return;
    }
    if let Some(m) = STATE.get() {
        let mut st = m.lock().unwrap_or_else(|e| e.into_inner());
        write_out(&mut st);
    }
}

fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn line(st: &State) -> String {
    let marks: Vec<String> = st.marks.iter().map(|(n, ms)| format!("{}:{ms}", json_str(n))).collect();
    format!(
        "{{\"app\":{},\"version\":{},\"started_unix_ms\":{},\"pid\":{},\"complete\":{},\"marks_ms\":{{{}}}}}\n",
        json_str(st.app),
        json_str(st.version),
        st.started_unix_ms,
        std::process::id(),
        st.marks.iter().any(|(n, _)| *n == LAST_MARK),
        marks.join(",")
    )
}

fn write_out(st: &mut State) {
    if st.written {
        return;
    }
    st.written = true;
    if let Some(p) = st.out.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&st.out) {
        let _ = f.write_all(line(st).as_bytes());
        let _ = f.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn args_pick_output() {
        let d = Path::new("D:/data");
        assert_eq!(out_path_from_args(&a(&["x.exe"]), d), None);
        assert_eq!(out_path_from_args(&a(&["x.exe", "--bench"]), d), Some(d.join("logs").join("bench.jsonl")));
        assert_eq!(out_path_from_args(&a(&["x.exe", "--bench-out=C:/b.jsonl"]), d), Some(PathBuf::from("C:/b.jsonl")));
        assert_eq!(out_path_from_args(&a(&["x.exe", "--bench", "--bench-out", "\"C:/c.jsonl\""]), d), Some(PathBuf::from("C:/c.jsonl")));
        // 値の無い --bench-out は既定の場所
        assert_eq!(out_path_from_args(&a(&["x.exe", "--bench-out", "--mute"]), d), Some(d.join("logs").join("bench.jsonl")));
    }

    #[test]
    fn line_is_valid_json_shape() {
        let st = State {
            start: Instant::now(),
            started_unix_ms: 1,
            app: "a\"b",
            version: "1.0",
            out: PathBuf::new(),
            marks: vec![("s1_window_created", 12), (LAST_MARK, 900)],
            written: false,
        };
        let l = line(&st);
        assert!(l.ends_with("}}\n"));
        assert!(l.contains("\"app\":\"a\\\"b\""));
        assert!(l.contains("\"complete\":true"));
        assert!(l.contains("\"marks_ms\":{\"s1_window_created\":12,\"s5_first_paint\":900}"));
    }

    #[test]
    fn disabled_mark_is_noop() {
        // init を呼ばない限り何もしない（ほかのテストと同じプロセスでも状態を持たない）
        assert!(!enabled());
        mark("s1_window_created");
        flush();
    }
}
