//! #26 テスト用の一時フォルダ（3 つのリポジトリで同じファイル・テストのときだけ組み込む）。
//!
//! 名前は `<接頭辞>-<pid>-<ナノ秒>-<連番>` で、同じテストを並べて走らせてもぶつからない。
//! 作った時に中身は空で、テストが終わる（失敗して panic しても）と Drop で消す。
//! 消すときにウイルス対策ソフトがファイルを握っていることがあるので、10ms おきに 3 回まで試し、
//! それでも消えなければあきらめる（Drop の中では panic しない）。
//!
//! 使い方：ほかの値より先に宣言する（Drop は宣言と逆の順なので、開いたファイルより後に消える）。
//! ```ignore
//! let dir = TestTempDir::new("config_roundtrip");
//! let p = dir.join("settings.json");
//! ```

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

pub struct TestTempDir {
    path: PathBuf,
}

impl TestTempDir {
    pub fn new(prefix: &str) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("テスト用の一時フォルダを作れませんでした");
        TestTempDir { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl std::ops::Deref for TestTempDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TestTempDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        for _ in 0..3 {
            if std::fs::remove_dir_all(&self.path).is_ok() || !self.path.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_and_removed_on_drop() {
        let a = TestTempDir::new("ttd");
        let b = TestTempDir::new("ttd");
        assert_ne!(a.path(), b.path());
        std::fs::write(a.join("x.txt"), b"1").unwrap();
        let kept = a.path().to_path_buf();
        drop(a);
        assert!(!kept.exists());
    }

    #[test]
    fn removed_even_when_test_panics() {
        let kept = std::sync::Mutex::new(PathBuf::new());
        let r = std::panic::catch_unwind(|| {
            let d = TestTempDir::new("ttd-panic");
            *kept.lock().unwrap() = d.path().to_path_buf();
            panic!("わざと");
        });
        assert!(r.is_err());
        assert!(!kept.lock().unwrap().exists());
    }
}
