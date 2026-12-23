//! 本体と別ウィンドウ（`--child`・別プロセス）が同じ保存ファイルを使うときの行き違いを防ぐ。
//!
//! - `track` ＋ `save`：この窓が変えた所だけを、今のファイルの中身に重ねて書く。
//!   ほかの窓が書いていなければ（ファイルが最後に書いた中身のままなら）、そのまま全部を書く
//! - `Watch`：ほかの窓が書き換えたかを、ファイルの更新時刻で見る
//! - `Duty`：通知は、開いている窓のうち 1 つだけが出す
//!
//! 読んで重ねて書くまでを裏方（bg_worker）の 1 つの仕事にするので、この窓の書き込みどうしは前後しない。

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::Value;

/// （前にこの窓が書いた中身, 今のこの窓の中身, 今のファイルの中身）→ 書く中身
pub type Merge = fn(&Value, &Value, Value) -> Value;

struct Entry {
    base: Value,
    text: Vec<u8>,
    /// ほかの窓が書いたことがある。以後は必ず重ねる（この窓のメモリには、その分が入っていないため）
    diverged: bool,
    merge: Merge,
    watch: Watch,
}

static FILES: Mutex<BTreeMap<PathBuf, Entry>> = Mutex::new(BTreeMap::new());

fn files() -> MutexGuard<'static, BTreeMap<PathBuf, Entry>> {
    FILES.lock().unwrap_or_else(|e| e.into_inner())
}

/// 起動時に 1 回呼ぶ。`ours` は読み込んだ中身
pub fn track(path: PathBuf, ours: Value, merge: Merge) {
    let watch = Watch::default();
    watch.seen(&path);
    let text = std::fs::read(&path).unwrap_or_default();
    files().insert(path, Entry { base: ours, text, diverged: false, merge, watch });
}

pub fn save(path: PathBuf, ours: Value) {
    let watch = files().get(&path).map(|e| e.watch.clone()).unwrap_or_default();
    watch.run(path, move |p| write_now(p, ours));
}

fn write_now(path: &Path, ours: Value) {
    let mut m = files();
    let Some(e) = m.get_mut(path) else {
        if let Ok(t) = serde_json::to_vec_pretty(&ours) {
            crate::config::atomic_write(path, &t);
        }
        return;
    };
    let disk = std::fs::read(path).unwrap_or_default();
    e.diverged |= disk != e.text;
    let merged = if e.diverged { crate::config::parse_json(&disk).map(|d| (e.merge)(&e.base, &ours, d)) } else { None };
    let Ok(t) = serde_json::to_vec_pretty(merged.as_ref().unwrap_or(&ours)) else { return };
    if crate::config::atomic_write(path, &t) {
        e.base = ours;
        e.text = t;
    }
}

/// ほかの窓が書き換えていたら（前にこの窓が書いた中身, 今のファイルの中身）を返す。
/// 呼んだ側は、その差をメモリへ取り込むこと（以後は取り込んだものとして扱う）
pub fn take_changes(path: &Path, norm: fn(Value) -> Value) -> Option<(Value, Value)> {
    let mut m = files();
    let e = m.get_mut(path)?;
    if !e.watch.changed(path) {
        return None;
    }
    let text = std::fs::read(path).ok()?;
    let disk = norm(crate::config::parse_json(&text)?);
    e.watch.seen(path);
    e.diverged = false;
    e.text = text;
    Some((std::mem::replace(&mut e.base, disk.clone()), disk))
}

/// 設定（入れ子のオブジェクト）の重ね合わせ
pub fn merge_object(base: &Value, ours: &Value, disk: Value) -> Value {
    merge_level(base, ours, disk, true)
}

fn merge_level(base: &Value, ours: &Value, disk: Value, top: bool) -> Value {
    let (Some(o), Value::Object(mut d)) = (ours.as_object(), disk) else {
        return ours.clone();
    };
    let mut out = serde_json::Map::new();
    for (k, x) in o {
        let b = base.get(k);
        let v = match d.remove(k) {
            Some(dv) if b == Some(x) => dv,
            Some(dv) if x.is_object() && dv.is_object() => merge_level(b.unwrap_or(&Value::Null), x, dv, false),
            // ほかの窓が消した
            None if !top && b == Some(x) => continue,
            _ => x.clone(),
        };
        out.insert(k.clone(), v);
    }
    // 一番上の段の知らない項目は、古い版の残り
    if !top {
        out.extend(d.into_iter().filter(|(k, _)| base.get(k).is_none()));
    }
    Value::Object(out)
}

/// 保存ファイルを、ほかの窓が書き換えたか
#[derive(Clone, Debug, Default)]
pub struct Watch {
    stamp: Arc<AtomicU64>,
    pending: Arc<AtomicU32>,
}

fn stamp_of(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

impl Watch {
    /// 今のファイルを「もう見た」ことにする
    pub fn seen(&self, path: &Path) {
        self.stamp.store(stamp_of(path), Ordering::Relaxed);
    }

    /// この窓の書き込みが残っている間は、いつも false
    pub fn changed(&self, path: &Path) -> bool {
        if self.pending.load(Ordering::Acquire) > 0 {
            return false;
        }
        let now = stamp_of(path);
        now != 0 && now != self.stamp.load(Ordering::Relaxed)
    }

    /// 裏方で書く。終わったら「もう見た」ことにする
    pub fn run(&self, path: PathBuf, f: impl FnOnce(&Path) + Send + 'static) {
        self.pending.fetch_add(1, Ordering::AcqRel);
        let me = self.clone();
        crate::bg_worker::run(move || {
            f(&path);
            me.seen(&path);
            me.pending.fetch_sub(1, Ordering::AcqRel);
        });
    }

    pub fn write(&self, path: PathBuf, bytes: Vec<u8>) {
        self.run(path, move |p| {
            crate::config::atomic_write(p, &bytes);
        });
    }
}

/// 通知の係。ファイルを 1 つ占有した窓だけがなる（窓が落ちても、Windows が占有を外す）
#[derive(Default)]
pub struct Duty(Option<File>);

impl Duty {
    pub fn hold(&mut self, dir: &Path) -> bool {
        if self.0.is_some() {
            return true;
        }
        let mut o = OpenOptions::new();
        o.write(true).create(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            o.share_mode(0);
        }
        match o.open(dir.join("notify.lock")) {
            Ok(f) => {
                self.0 = Some(f);
                true
            }
            // 32 = ほかの窓が占有している。それ以外で作れないときは、通知を止めない
            Err(e) => e.raw_os_error() != Some(32),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_keep_what_the_other_window_changed() {
        let base = json!({ "vol": 50, "fps": 60, "kit": { "a": 1, "b": 2 }, "per": { "x": 1, "y": 2 } });
        let ours = json!({ "vol": 30, "fps": 60, "kit": { "a": 1, "b": 9 }, "per": { "y": 2, "z": 3 } });
        let disk = json!({ "vol": 80, "fps": 30, "kit": { "a": 7, "b": 2 }, "per": { "x": 1, "y": 2, "w": 4 }, "old": 1 });
        assert_eq!(
            merge_object(&base, &ours, disk),
            json!({ "vol": 30, "fps": 30, "kit": { "a": 7, "b": 9 }, "per": { "y": 2, "z": 3, "w": 4 } })
        );
    }

    #[test]
    fn two_windows_share_one_file() {
        let d = crate::test_util::TestTempDir::new("shared_save");
        let p = d.join("s.json");
        let read = || crate::config::read_json(&p).unwrap();
        std::fs::write(&p, r#"{"a":1,"b":1}"#).unwrap();
        track(p.clone(), json!({ "a": 1, "b": 1 }), merge_object);
        save(p.clone(), json!({ "a": 2, "b": 1 }));
        assert_eq!(read(), json!({ "a": 2, "b": 1 }));
        // ほかの窓が b を変えた。この窓が a だけを変えても、b は残る（次の保存でも残る）
        std::fs::write(&p, r#"{"a":2,"b":5}"#).unwrap();
        save(p.clone(), json!({ "a": 3, "b": 1 }));
        assert_eq!(read(), json!({ "a": 3, "b": 5 }));
        save(p.clone(), json!({ "a": 4, "b": 1 }));
        assert_eq!(read(), json!({ "a": 4, "b": 5 }));
        // 自分の書き込みは「ほかの窓の変更」に数えない
        assert!(take_changes(&p, |v| v).is_none());
    }

    #[test]
    fn only_one_window_notifies() {
        let d = crate::test_util::TestTempDir::new("duty");
        let (mut a, mut b) = (Duty::default(), Duty::default());
        assert!(a.hold(&d));
        assert!(a.hold(&d));
        assert!(!b.hold(&d));
        drop(a);
        assert!(b.hold(&d));
    }
}
