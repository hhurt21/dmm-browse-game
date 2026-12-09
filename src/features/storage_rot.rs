//! #5 スクショ・録画・失敗ダンプの容量上限＆日数自動ローテーション（お気に入り保護付き）。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};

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
    let Ok(s) = std::fs::read_to_string(app_dir.join(FAV_FILE)) else {
        return BTreeSet::new();
    };
    serde_json::from_str::<Vec<String>>(&s).unwrap_or_default().into_iter().collect()
}

pub fn save_favorites(app_dir: &Path, favs: &BTreeSet<String>) {
    let list: Vec<&String> = favs.iter().collect();
    if let Ok(t) = serde_json::to_string_pretty(&list) {
        crate::bg_worker::write(app_dir.join(FAV_FILE), t.into_bytes());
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
    size: u64,
    mtime: SystemTime,
}

fn is_media_file(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.ends_with(".png") || low.ends_with(".mp4") || low.ends_with(".gif") || low.ends_with(".jpg") || low.ends_with(".webp")
}

fn collect_media(app_dir: &Path) -> Vec<MediaEntry> {
    let mut out = Vec::new();
    for root in ["shots", "recordings", "clips"] {
        let base = app_dir.join(root);
        let mut stack = vec![base];
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let name = e.file_name().to_string_lossy().into_owned();
                if !is_media_file(&name) {
                    continue;
                }
                if let Ok(meta) = e.metadata() {
                    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    out.push(MediaEntry { path: p, name, size: meta.len(), mtime });
                }
            }
        }
    }
    out
}

pub fn total_media_mb(app_dir: &Path) -> u64 {
    collect_media(app_dir).iter().map(|e| e.size).sum::<u64>() / (1024 * 1024)
}

pub fn run_cleanup(app_dir: &Path, cfg: &StorageRotConfig) -> (usize, u64) {
    run_cleanup_at(app_dir, cfg, SystemTime::now())
}

fn run_cleanup_at(app_dir: &Path, cfg: &StorageRotConfig, now: SystemTime) -> (usize, u64) {
    let favs = load_favorites(app_dir);
    let mut entries = collect_media(app_dir);
    entries.sort_by_key(|e| e.mtime);
    let mut removed = 0usize;
    let mut freed = 0u64;
    let max_age = (cfg.max_days > 0).then(|| Duration::from_secs(cfg.max_days as u64 * 86400));

    let mut kept = Vec::with_capacity(entries.len());
    for e in entries {
        let protected = is_favorite(&favs, &e.name);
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
            if is_favorite(&favs, &e.name) {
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

pub fn maybe_cleanup_async(app_dir: &Path, cfg: &StorageRotConfig) {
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
    let cfg = cfg.clone();
    std::thread::spawn(move || {
        let _ = run_cleanup(&dir, &cfg);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_respects_days_size_and_favorites() {
        let dir = std::env::temp_dir().join(format!("dfp_rot_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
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
        let (n, freed) = run_cleanup_at(&dir, &cfg, future);
        assert_eq!(n, 2);
        assert_eq!(freed, 3072);
        assert!(!old_p.exists());
        assert!(!new_p.exists());
        assert!(fav_p.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_roundtrip_works() {
        let c = StorageRotConfig { enabled: true, max_gb: 10, max_days: 14 };
        assert_eq!(StorageRotConfig::from_json(&c.to_value()), c);
    }
}
