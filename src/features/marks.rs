//! v1.6.0（⑦）録画・リプレイの「しおり」
//! Ctrl+Shift+J を押した時刻（UNIX 秒）を覚えておくだけ。録画の中身には触れない。
//! ギャラリーの切り出しで「動画の終わりの時刻（更新日時）− 長さ」から動画の中の秒に直し、前後 10 秒を選べるようにする

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static MARKS: Mutex<Vec<i64>> = Mutex::new(Vec::new());
static FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// 覚えておく長さ（30 日）と数
const KEEP_SECS: i64 = 30 * 86400;
const KEEP_N: usize = 500;

pub fn load(dir: &Path) {
    let p = dir.join("marks.json");
    if let Ok(mut g) = MARKS.lock() {
        *g = read(&p);
    }
    if let Ok(mut f) = FILE.lock() {
        *f = Some(p);
    }
}

fn read(p: &Path) -> Vec<i64> {
    crate::config::read_json(p)
        .and_then(|val| val.as_array().map(|a| a.iter().filter_map(|x| x.as_i64()).collect()))
        .unwrap_or_default()
}

/// ファイルにある分（別の窓が打ったしおり）を足して、時刻の順に並べる
fn merge(v: &mut Vec<i64>, disk: Vec<i64>) {
    v.extend(disk);
    v.sort_unstable();
    v.dedup();
}

fn prune(v: &mut Vec<i64>, now: i64) {
    v.retain(|t| now - *t <= KEEP_SECS);
    if v.len() > KEEP_N {
        let cut = v.len() - KEEP_N;
        v.drain(..cut);
    }
}

/// しおりを打つ（今の時刻）
pub fn add(now: i64) {
    let Ok(mut g) = MARKS.lock() else { return };
    let file = FILE.lock().ok().and_then(|f| f.clone());
    g.push(now);
    merge(&mut g, file.as_deref().map(read).unwrap_or_default());
    prune(&mut g, now);
    if let Some(p) = file {
        let val = crate::jsonm::ToJsonVal::to_json_val(&*g);
        if let Ok(t) = serde_json::to_string(&val) {
            crate::bg_worker::write(p, t.into_bytes());
        }
    }
}

/// 別の窓が打ったしおりを取り込む（ギャラリーを開くとき。描くたびには読まない）
pub fn refresh() {
    let disk = FILE.lock().ok().and_then(|f| f.clone()).map(|p| read(&p)).unwrap_or_default();
    if let Ok(mut g) = MARKS.lock() {
        merge(&mut g, disk);
    }
}

/// 動画（終わりの時刻 end_unix・長さ dur 秒）の中に入るしおりの、動画の中での秒
pub fn offsets_in(marks: &[i64], end_unix: i64, dur: f64) -> Vec<f64> {
    let start = end_unix as f64 - dur;
    let mut v: Vec<f64> = marks.iter().map(|m| *m as f64 - start).filter(|o| *o >= 0.0 && *o <= dur + 1.0).map(|o| o.min(dur)).collect();
    v.ssort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    v.dedup_by(|a, b| (*a - *b).abs() < 1.0);
    v
}

pub fn for_video(end_unix: i64, dur: f64) -> Vec<f64> {
    MARKS.lock().map(|g| offsets_in(&g, end_unix, dur)).unwrap_or_default()
}

/// しおりの前後 10 秒（動画の端で切る）
pub fn around(t: f64, dur: f64) -> (f64, f64) {
    ((t - 10.0).max(0.0), (t + 10.0).min(dur))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_inside_video_only() {
        // 1000 秒に終わった 60 秒の動画 = 940〜1000
        let m = [900, 950, 950, 999, 1003, 1200];
        assert_eq!(offsets_in(&m, 1000, 60.0), vec![10.0, 59.0]);
        assert_eq!(offsets_in(&[1001], 1000, 60.0), vec![60.0]);
        assert_eq!(around(5.0, 60.0), (0.0, 15.0));
        assert_eq!(around(55.0, 60.0), (45.0, 60.0));
    }

    #[test]
    fn keeps_marks_from_the_other_window() {
        let mut mine = vec![10, 30];
        merge(&mut mine, vec![10, 20]);
        assert_eq!(mine, vec![10, 20, 30]);
    }

    #[test]
    fn prune_old_and_many() {
        let mut v: Vec<i64> = (0..600).collect();
        prune(&mut v, 600);
        assert_eq!(v.len(), KEEP_N);
        let mut w = vec![0, KEEP_SECS + 10];
        prune(&mut w, KEEP_SECS + 10);
        assert_eq!(w, vec![KEEP_SECS + 10]);
    }
}
