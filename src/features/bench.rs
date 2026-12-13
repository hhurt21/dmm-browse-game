//! #10 4 タイトル負荷ベンチマーク（`--benchmark` / `--benchmark=秒`）。
//!
//! お気に入り（無ければ登録順）から最大 4 本を起動して全体管理ビューに並べ、
//! 慣らし 30 秒のあと 1 秒ごとに「各ゲームの実測 FPS」「全体の RAM」を記録して
//! `%LOCALAPPDATA%\BrowserGameLauncher\logs\benchmark-日時.csv` に書き、終わったらアプリを閉じる。
//! 1% Low FPS は 1 秒ごとの FPS の下位 1%（1 秒単位なので、フレーム単位の 1% Low より粗い）。

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

pub const WARMUP_SECS: u64 = 30;
pub const MAX_GAMES: usize = 4;

pub fn parse_arg(args: &[String]) -> Option<u64> {
    args.iter().find_map(|a| {
        if a == "--benchmark" {
            Some(60)
        } else {
            a.strip_prefix("--benchmark=").and_then(|s| s.parse::<u64>().ok()).map(|n| n.clamp(10, 3600))
        }
    })
}

#[derive(Debug, Clone)]
pub struct Sample {
    pub t: u64,
    pub sid: usize,
    pub game: String,
    pub fps: u32,
    pub total_ram_mb: u64,
    pub game_ram_mb: u64,
}

#[derive(Debug)]
pub struct BenchRun {
    pub measure_secs: u64,
    pub started: std::time::Instant,
    pub samples: Vec<Sample>,
    pub launched: bool,
    pub finished: bool,
}

impl BenchRun {
    pub fn new(measure_secs: u64) -> Self {
        BenchRun { measure_secs, started: std::time::Instant::now(), samples: Vec::new(), launched: false, finished: false }
    }

    pub fn elapsed(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    pub fn in_measure(&self) -> bool {
        let e = self.elapsed();
        e >= WARMUP_SECS && e < WARMUP_SECS + self.measure_secs
    }

    pub fn done(&self) -> bool {
        self.elapsed() >= WARMUP_SECS + self.measure_secs
    }
}

/// 下位 p%（p=1.0 で 1% Low）の値
pub fn percentile_low(values: &[u32], p: f64) -> u32 {
    if values.is_empty() {
        return 0;
    }
    let mut v = values.to_vec();
    v.ssort();
    let idx = (((v.len() as f64) * p / 100.0).ceil() as usize).saturating_sub(1).min(v.len() - 1);
    v[idx]
}

pub fn average(values: &[u32]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().map(|v| *v as f64).sum::<f64>() / values.len() as f64
    }
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// 明細（1 秒ごと）と集計（ゲームごとの平均 FPS・1% Low・平均 RAM）を 1 つの CSV にする
pub fn to_csv(samples: &[Sample]) -> String {
    let mut out = String::from("t_sec,sid,game,fps,game_ram_mb,total_ram_mb\n");
    for s in samples {
        let _ = writeln!(out, "{},{},{},{},{},{}", s.t, s.sid, csv_field(&s.game), s.fps, s.game_ram_mb, s.total_ram_mb);
    }
    out.push_str("\nsummary_game,avg_fps,low1pct_fps,min_fps,avg_game_ram_mb,samples\n");
    let mut sids: Vec<usize> = samples.iter().map(|s| s.sid).collect();
    sids.ssort();
    sids.dedup();
    for sid in sids {
        let rows: Vec<&Sample> = samples.iter().filter(|s| s.sid == sid).collect();
        let fps: Vec<u32> = rows.iter().map(|s| s.fps).collect();
        let ram: Vec<u32> = rows.iter().map(|s| s.game_ram_mb as u32).collect();
        let _ = writeln!(
            out,
            "{},{:.1},{},{},{:.0},{}",
            csv_field(&rows[0].game),
            average(&fps),
            percentile_low(&fps, 1.0),
            fps.iter().min().copied().unwrap_or(0),
            average(&ram),
            rows.len()
        );
    }
    let totals: Vec<u32> = {
        let mut seen = std::collections::BTreeMap::new();
        for s in samples {
            seen.insert(s.t, s.total_ram_mb as u32);
        }
        seen.into_values().collect()
    };
    let _ = writeln!(out, "ALL,,,,{:.0},{}", average(&totals), totals.len());
    out
}

pub fn write_csv(log_dir: &Path, samples: &[Sample], stamp: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(log_dir)?;
    let p = log_dir.join(format!("benchmark-{stamp}.csv"));
    // Excel で文字化けしないよう UTF-8 BOM を付ける
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(to_csv(samples).as_bytes());
    std::fs::write(&p, bytes)?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arg_parsing() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(parse_arg(&a(&["x.exe"])), None);
        assert_eq!(parse_arg(&a(&["x.exe", "--benchmark"])), Some(60));
        assert_eq!(parse_arg(&a(&["x.exe", "--benchmark=120"])), Some(120));
        assert_eq!(parse_arg(&a(&["x.exe", "--benchmark=1"])), Some(10));
    }

    #[test]
    fn one_percent_low_and_csv_summary() {
        let fps: Vec<u32> = (1..=100).collect();
        assert_eq!(percentile_low(&fps, 1.0), 1);
        assert_eq!(percentile_low(&[60, 60, 30, 60], 1.0), 30);
        assert_eq!(percentile_low(&[], 1.0), 0);
        let samples = vec![
            Sample { t: 0, sid: 1, game: "アイギス".into(), fps: 60, total_ram_mb: 5000, game_ram_mb: 900 },
            Sample { t: 1, sid: 1, game: "アイギス".into(), fps: 40, total_ram_mb: 5100, game_ram_mb: 950 },
            Sample { t: 0, sid: 2, game: "a,b".into(), fps: 30, total_ram_mb: 5000, game_ram_mb: 800 },
        ];
        let csv = to_csv(&samples);
        assert!(csv.starts_with("t_sec,sid,game,fps"));
        assert!(csv.contains("アイギス,50.0,40,40,925,2"));
        assert!(csv.contains("\"a,b\",30.0,30,30,800,1"));
        assert!(csv.contains("ALL,,,,5050,2"));
    }
}
