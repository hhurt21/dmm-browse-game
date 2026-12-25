//! #5 スクショ・録画・失敗ダンプの容量上限＆日数自動ローテーション（お気に入り保護付き）。

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageRotConfig {
    pub enabled: bool,
    pub max_gb: u32,
    pub max_days: u32,
}

impl Default for StorageRotConfig {
    fn default() -> Self {
        Self { enabled: false, max_gb: 5, max_days: 30 }
    }
}

impl StorageRotConfig {
    pub fn from_json(v: &Value) -> Self {
        let d = Self::default();
        Self {
            enabled: v["enabled"].as_bool().unwrap_or(d.enabled),
            max_gb: v["max_gb"].as_u64().map(|n| n.min(200) as u32).unwrap_or(d.max_gb),
            max_days: v["max_days"].as_u64().map(|n| n.min(3650) as u32).unwrap_or(d.max_days),
        }
    }

    pub fn to_value(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "max_gb": self.max_gb,
            "max_days": self.max_days,
        })
    }
}

const FAV_FILE: &str = "media_favorites.json";

pub fn load_favorites(app_dir: &Path) -> BTreeSet<String> {
    let Some(v) = crate::config::read_json(&app_dir.join(FAV_FILE)) else {
        return BTreeSet::new();
    };
    v.as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

pub fn save_favorites(app_dir: &Path, favs: &BTreeSet<String>) {
    let val = serde_json::Value::Array(favs.iter().map(|s| serde_json::Value::String(s.clone())).collect());
    if let Ok(t) = serde_json::to_string_pretty(&val) {
        // すぐ後でギャラリーがこのファイルを読み直すので、裏方に回さずその場で書く
        let _ = crate::config::atomic_write(&app_dir.join(FAV_FILE), t.as_bytes());
    }
}

pub fn toggle_favorite(app_dir: &Path, name: &str) -> bool {
    let mut favs = load_favorites(app_dir);
    let now_on = if favs.contains(name) {
        favs.remove(name);
        false
    } else {
        favs.insert(name.to_string());
        true
    };
    save_favorites(app_dir, &favs);
    now_on
}

pub fn is_favorite(favs: &BTreeSet<String>, name: &str) -> bool {
    favs.contains(name) || name.contains("_fav") || name.contains("fav_")
}

struct MediaEntry {
    path: PathBuf,
    name: String,
    /// ギャラリーと同じ「ゲーム/年-月/ファイル」の形。お気に入りはこの名前で覚えている
    rel: String,
    size: u64,
    mtime: SystemTime,
}

impl MediaEntry {
    fn protected(&self, favs: &BTreeSet<String>) -> bool {
        is_favorite(favs, &self.name) || favs.contains(&self.rel)
    }
}

fn rel_name(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

fn is_media_file(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.ends_with(".png") || low.ends_with(".mp4") || low.ends_with(".gif") || low.ends_with(".jpg") || low.ends_with(".webp")
}

/// アプリが付けた録画の名前か（{id}_{YYYYMMDD}_{HHMMSS}_…fps.mp4）
fn is_app_recording(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    if !low.ends_with("fps.mp4") {
        return false;
    }
    let parts: Vec<&str> = low.split('_').collect();
    parts.windows(2).any(|w| {
        w[0].len() == 8 && w[0].bytes().all(|c| c.is_ascii_digit()) && w[1].len() == 6 && w[1].bytes().all(|c| c.is_ascii_digit())
    })
}

fn collect_media(app_dir: &Path, rec_dir: &Path) -> Vec<MediaEntry> {
    let mut out = Vec::new();
    for root in ["shots", "recordings", "clips"] {
        let base = app_dir.join(root);
        let mut stack = vec![base.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                // 一覧に付いてくる種類で見分ける（1 つずつファイルを開いて確かめない）。リンクだけは先を見る
                if e.file_type().is_ok_and(|t| t.is_dir() || (t.is_symlink() && p.is_dir())) {
                    stack.push(p);
                    continue;
                }
                let name = e.file_name().to_string_lossy().into_owned();
                if !is_media_file(&name) {
                    continue;
                }
                if let Ok(meta) = e.metadata() {
                    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    let rel = rel_name(&base, &p);
                    out.push(MediaEntry { path: p, name, rel, size: meta.len(), mtime });
                }
            }
        }
    }
    // 録画の保存先をアプリのフォルダの外に変えているときは、そこも数える。
    // ほかのファイルを消さないよう、アプリが付けた名前の録画（.mp4）だけ・下のフォルダは replays だけ
    if !rec_dir.starts_with(app_dir) {
        for dir in [rec_dir.to_path_buf(), rec_dir.join("replays")] {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !is_app_recording(&name) {
                    continue;
                }
                if let Ok(meta) = e.metadata() {
                    if !meta.is_file() {
                        continue;
                    }
                    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    let path = e.path();
                    let rel = rel_name(rec_dir, &path);
                    out.push(MediaEntry { path, name, rel, size: meta.len(), mtime });
                }
            }
        }
    }
    out
}

pub fn total_media_mb(app_dir: &Path, rec_dir: &Path) -> u64 {
    collect_media(app_dir, rec_dir).iter().map(|e| e.size).sum::<u64>() / (1024 * 1024)
}

/// 数え終わった合計（数えたフォルダ, 時刻, MB）
type Counted = ((PathBuf, PathBuf), std::time::Instant, u64);
static COUNTED: std::sync::Mutex<Option<Counted>> = std::sync::Mutex::new(None);
static COUNTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const RECOUNT_AFTER: Duration = Duration::from_secs(5);

fn count_and_keep(app_dir: &Path, rec_dir: &Path) -> u64 {
    let mb = total_media_mb(app_dir, rec_dir);
    if let Ok(mut g) = COUNTED.lock() {
        *g = Some(((app_dir.to_path_buf(), rec_dir.to_path_buf()), std::time::Instant::now(), mb));
    }
    mb
}

/// 設定画面に出す合計。前に数えた値をすぐ返し、古ければ裏で数え直す（設定を動かすたびに全部のファイルを数えない）
pub fn media_mb_now(app_dir: &Path, rec_dir: &Path) -> u64 {
    use std::sync::atomic::Ordering;
    let last = COUNTED.lock().ok().and_then(|g| g.as_ref().filter(|(k, _, _)| k.0 == app_dir && k.1 == rec_dir).map(|(_, at, mb)| (at.elapsed(), *mb)));
    let Some((age, mb)) = last else { return count_and_keep(app_dir, rec_dir) };
    if age >= RECOUNT_AFTER && !COUNTING.swap(true, Ordering::AcqRel) {
        let (a, r) = (app_dir.to_path_buf(), rec_dir.to_path_buf());
        std::thread::spawn(move || {
            count_and_keep(&a, &r);
            COUNTING.store(false, Ordering::Release);
        });
    }
    mb
}

pub fn run_cleanup(app_dir: &Path, rec_dir: &Path, cfg: &StorageRotConfig) -> (usize, u64) {
    let done = run_cleanup_at(app_dir, rec_dir, cfg, SystemTime::now());
    count_and_keep(app_dir, rec_dir);
    done
}

/// 起動が落ち着いてから一度数えておく（F9 を最初に開いたときも待たせない）
pub fn count_later(app_dir: &Path, rec_dir: &Path) {
    let (a, r) = (app_dir.to_path_buf(), rec_dir.to_path_buf());
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(8));
        media_mb_now(&a, &r);
    });
}

fn run_cleanup_at(app_dir: &Path, rec_dir: &Path, cfg: &StorageRotConfig, now: SystemTime) -> (usize, u64) {
    let favs = load_favorites(app_dir);
    let mut entries = collect_media(app_dir, rec_dir);
    entries.ssort_by_key(|e| e.mtime);
    let mut removed = 0usize;
    let mut freed = 0u64;
    let max_age = (cfg.max_days > 0).then(|| Duration::from_secs(cfg.max_days as u64 * 86400));

    let mut kept = Vec::with_capacity(entries.len());
    for e in entries {
        let protected = e.protected(&favs);
        let expired = !protected
            && max_age
                .and_then(|lim| now.duration_since(e.mtime).ok().map(|age| age > lim))
                .unwrap_or(false);
        if expired && std::fs::remove_file(&e.path).is_ok() {
            removed += 1;
            freed += e.size;
        } else {
            kept.push(e);
        }
    }

    if cfg.max_gb > 0 {
        let limit_bytes = (cfg.max_gb as u64) * 1024 * 1024 * 1024;
        let mut total: u64 = kept.iter().map(|e| e.size).sum();
        for e in kept {
            if total <= limit_bytes {
                break;
            }
            if e.protected(&favs) {
                continue;
            }
            if std::fs::remove_file(&e.path).is_ok() {
                total = total.saturating_sub(e.size);
                removed += 1;
                freed += e.size;
            }
        }
    }
    (removed, freed)
}

static LAST_AUTO: Mutex<Option<Instant>> = Mutex::new(None);

pub fn maybe_cleanup_async(app_dir: &Path, rec_dir: &Path, cfg: &StorageRotConfig) {
    if !cfg.enabled || (cfg.max_gb == 0 && cfg.max_days == 0) {
        return;
    }
    if let Ok(mut g) = LAST_AUTO.lock() {
        if g.map(|t| t.elapsed() < Duration::from_secs(300)).unwrap_or(false) {
            return;
        }
        *g = Some(Instant::now());
    }
    let dir = app_dir.to_path_buf();
    let rec = rec_dir.to_path_buf();
    let cfg = cfg.clone();
    std::thread::spawn(move || {
        let _ = run_cleanup(&dir, &rec, &cfg);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 設定画面の合計：2 回目からは控えを返し、整理のあとは新しい値になる
    #[test]
    fn total_is_kept_and_refreshed_after_cleanup() {
        let app = crate::test_util::TestTempDir::new("rot_total");
        let shots = app.join("shots").join("aigis").join("2026-12");
        std::fs::create_dir_all(&shots).unwrap();
        std::fs::write(shots.join("a.png"), vec![0u8; 2 * 1024 * 1024]).unwrap();
        let rec = app.join("recordings");
        assert_eq!(media_mb_now(&app, &rec), 2);
        std::fs::write(shots.join("b.png"), vec![0u8; 3 * 1024 * 1024]).unwrap();
        assert_eq!(media_mb_now(&app, &rec), 2, "数えた直後は控えのまま");
        run_cleanup(&app, &rec, &StorageRotConfig { enabled: true, max_gb: 0, max_days: 0 });
        assert_eq!(media_mb_now(&app, &rec), 5);
    }

    #[test]
    fn custom_recording_dir_counts_only_app_recordings() {
        let base = crate::test_util::TestTempDir::new("rot_rec");
        let app = base.join("app");
        let rec = base.join("videos");
        std::fs::create_dir_all(app.join("shots")).unwrap();
        std::fs::create_dir_all(rec.join("replays")).unwrap();
        std::fs::create_dir_all(rec.join("other")).unwrap();
        std::fs::write(rec.join("aigis_20261127_233015_av1_60fps.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(rec.join("replays").join("aigis_20261127_233520_replay30s_h264_45fps.mp4"), vec![0u8; 10]).unwrap();
        // 利用者のほかの動画・下のフォルダは数えない
        std::fs::write(rec.join("family.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(rec.join("other").join("x_20261127_233015_av1_60fps.mp4"), vec![0u8; 10]).unwrap();
        let names: Vec<String> = collect_media(&app, &rec).into_iter().map(|e| e.name).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(is_app_recording("aigis_20261127_233015_av1_60fps.mp4"));
        assert!(!is_app_recording("aigis_20261127_233015_av1_60fps.mp4.part"));
        assert!(!is_app_recording("family.mp4"));
    }

    #[test]
    fn rotation_respects_days_size_and_favorites() {
        let dir = crate::test_util::TestTempDir::new("dfp_rot_test");
        let shots = dir.join("shots");
        std::fs::create_dir_all(&shots).unwrap();
        let old_p = shots.join("old.png");
        let fav_p = shots.join("keep_fav.png");
        let new_p = shots.join("new.png");
        std::fs::write(&old_p, vec![1u8; 2048]).unwrap();
        std::fs::write(&fav_p, vec![2u8; 2048]).unwrap();
        std::fs::write(&new_p, vec![3u8; 1024]).unwrap();

        let cfg = StorageRotConfig { enabled: true, max_gb: 0, max_days: 7 };
        let future = SystemTime::now() + Duration::from_secs(10 * 86400);
        let (n, freed) = run_cleanup_at(&dir, &dir.join("recordings"), &cfg, future);
        assert_eq!(n, 2);
        assert_eq!(freed, 3072);
        assert!(!old_p.exists());
        assert!(!new_p.exists());
        assert!(fav_p.exists());
    }

    /// ギャラリーの ★ は「ゲーム/年-月/ファイル」で覚える
    #[test]
    fn favorite_in_game_folder_is_kept() {
        let dir = crate::test_util::TestTempDir::new("dfp_rot_fav");
        let month = dir.join("shots").join("aigis").join("2026-12");
        std::fs::create_dir_all(&month).unwrap();
        for n in ["star.png", "plain.png"] {
            std::fs::write(month.join(n), vec![0u8; 8]).unwrap();
        }
        std::fs::write(dir.join(FAV_FILE), br#"["aigis/2026-12/star.png"]"#).unwrap();
        let cfg = StorageRotConfig { enabled: true, max_gb: 0, max_days: 7 };
        let future = SystemTime::now() + Duration::from_secs(10 * 86400);
        assert_eq!(run_cleanup_at(&dir, &dir.join("recordings"), &cfg, future).0, 1);
        assert!(month.join("star.png").exists());
        assert!(!month.join("plain.png").exists());
    }

    #[test]
    fn config_roundtrip_works() {
        let c = StorageRotConfig { enabled: true, max_gb: 10, max_days: 14 };
        assert_eq!(StorageRotConfig::from_json(&c.to_value()), c);
    }
}
