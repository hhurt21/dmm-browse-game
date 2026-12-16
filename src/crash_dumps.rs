//! #56：WebView2 が落ちたときの記録（Crashpad\reports の .dmp）が溜まり続けないように、
//! 7 日より古いものを起動のときに裏で消す。新しいものは原因を調べるのに使うので残す

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const KEEP_DAYS: u64 = 7;

/// ユーザーデータフォルダ（UDF）の中の記録フォルダ
fn reports_dir(udf: &Path) -> PathBuf {
    udf.join("EBWebView").join("Crashpad").join("reports")
}

/// `udf` の Crashpad\reports から `max_age` より古い .dmp を消し、消した数を返す
fn prune_reports(udf: &Path, max_age: Duration, now: SystemTime) -> usize {
    let Ok(rd) = std::fs::read_dir(reports_dir(udf)) else {
        return 0;
    };
    let mut removed = 0;
    for e in rd.flatten() {
        let p = e.path();
        let is_dump = p
            .extension()
            .and_then(|x| x.to_str())
            .map(|x| x.eq_ignore_ascii_case("dmp"))
            .unwrap_or(false);
        if !is_dump {
            continue;
        }
        let Ok(md) = e.metadata() else { continue };
        if !md.is_file() {
            continue;
        }
        let old = md
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .map(|age| age > max_age)
            .unwrap_or(false);
        if old && std::fs::remove_file(&p).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 起動のときに呼ぶ。共通の UDF と、ゲームごとに分けた UDF（`iso_root` の下）を裏で掃除する
pub fn prune_async(webview_dir: PathBuf, iso_root: PathBuf) {
    let _ = std::thread::Builder::new().name("crash-dump-prune".into()).spawn(move || {
        let max_age = Duration::from_secs(KEEP_DAYS * 24 * 60 * 60);
        let now = SystemTime::now();
        prune_reports(&webview_dir, max_age, now);
        if let Ok(rd) = std::fs::read_dir(&iso_root) {
            for e in rd.flatten() {
                if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    prune_reports(&e.path(), max_age, now);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_only_old_dumps() {
        let base = std::env::temp_dir().join(format!("crash_dumps_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = reports_dir(&base);
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("old.dmp");
        let new = dir.join("new.dmp");
        let other = dir.join("old.txt");
        for p in [&old, &new, &other] {
            std::fs::write(p, b"x").unwrap();
        }
        let ten_days_ago = SystemTime::now() - Duration::from_secs(10 * 24 * 3600);
        for p in [&old, &other] {
            std::fs::File::options().write(true).open(p).unwrap().set_modified(ten_days_ago).unwrap();
        }
        let n = prune_reports(&base, Duration::from_secs(KEEP_DAYS * 24 * 3600), SystemTime::now());
        assert_eq!(n, 1);
        assert!(!old.exists());
        assert!(new.exists());
        assert!(other.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn missing_folder_is_fine() {
        let base = std::env::temp_dir().join("crash_dumps_none_here");
        assert_eq!(prune_reports(&base, Duration::from_secs(1), SystemTime::now()), 0);
    }
}
