//! #6 「重い原因」3 色インジケーター（サーバー通信 vs GPU vs メモリ復帰）。

use std::sync::Mutex;
use std::time::Instant;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PerfDiag {
    pub net_ms: u64,
    pub gpu_us: u32,
    pub fps: u16,
    pub hitch: bool,
    pub ram_mb: u64,
    pub limit_mb: u64,
    pub mem_busy: bool,
    /// 0=正常(緑), 1=注意(黄), 2=重い(各色)
    pub net_lvl: u8,
    pub gpu_lvl: u8,
    pub mem_lvl: u8,
}

#[derive(Default)]
struct State {
    net_ms: u64,
    gpu_us: u32,
    fps: u16,
    hitch: bool,
    ram_mb: u64,
    limit_mb: u64,
    mem_event_at: Option<Instant>,
}

static ST: Mutex<Option<State>> = Mutex::new(None);

fn with_st<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = ST.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(State::default))
}

pub fn update_net(worst_avg_ms: u64) {
    with_st(|s| s.net_ms = worst_avg_ms);
}

pub fn update_gpu(gpu_us: u32, fps: u16, worst_frame_ms: u32) {
    with_st(|s| {
        s.gpu_us = gpu_us;
        s.fps = fps;
        s.hitch = fps > 0 && worst_frame_ms > (1000 / (fps as u32).max(1)) * 2 + 12;
    });
}

pub fn update_mem(ram_mb: u64, limit_mb: u64) {
    with_st(|s| {
        s.ram_mb = ram_mb;
        s.limit_mb = limit_mb;
    });
}

pub fn note_mem_event() {
    with_st(|s| s.mem_event_at = Some(Instant::now()));
}

pub fn eval_levels(net_ms: u64, gpu_us: u32, hitch: bool, ram_mb: u64, limit_mb: u64, mem_busy: bool) -> (u8, u8, u8) {
    let net_lvl = if net_ms >= 800 { 2 } else if net_ms >= 300 { 1 } else { 0 };
    let gpu_lvl = if gpu_us >= 16_000 || hitch { 2 } else if gpu_us >= 12_000 { 1 } else { 0 };
    let mem_lvl = if mem_busy {
        2
    } else if limit_mb > 0 && ram_mb.saturating_mul(100) >= limit_mb.saturating_mul(85) {
        1
    } else {
        0
    };
    (net_lvl, gpu_lvl, mem_lvl)
}

pub fn snapshot() -> PerfDiag {
    with_st(|s| {
        let mem_busy = s.mem_event_at.map(|t| t.elapsed().as_secs() < 5).unwrap_or(false);
        let (net_lvl, gpu_lvl, mem_lvl) = eval_levels(s.net_ms, s.gpu_us, s.hitch, s.ram_mb, s.limit_mb, mem_busy);
        PerfDiag {
            net_ms: s.net_ms,
            gpu_us: s.gpu_us,
            fps: s.fps,
            hitch: s.hitch,
            ram_mb: s.ram_mb,
            limit_mb: s.limit_mb,
            mem_busy,
            net_lvl,
            gpu_lvl,
            mem_lvl,
        }
    })
}

pub fn tooltip(d: &PerfDiag) -> String {
    let lv = |v: u8| match v {
        2 => "重い",
        1 => "注意",
        _ => "快適",
    };
    let (cors_hits, cors_ms) = super::fast_cors::stats();
    format!(
        "重い原因 3 色診断\n・青 通信（{}）：{} ms（fast_cors 削減 {} 回 / 約 {} ms）\n・橙 GPU（{}）：{:.1} ms（{} fps）\n・紫 メモリ（{}）：{} MB{}",
        lv(d.net_lvl),
        d.net_ms,
        cors_hits,
        cors_ms,
        lv(d.gpu_lvl),
        d.gpu_us as f32 / 1000.0,
        d.fps,
        lv(d.mem_lvl),
        d.ram_mb,
        if d.mem_busy { "（復帰中）" } else { "" },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_detect_dominant_bottleneck() {
        assert_eq!(eval_levels(50, 2000, false, 900, 2000, false), (0, 0, 0));
        assert_eq!(eval_levels(950, 2000, false, 900, 2000, false), (2, 0, 0));
        assert_eq!(eval_levels(50, 17_000, false, 900, 2000, false), (0, 2, 0));
        assert_eq!(eval_levels(50, 2000, false, 1800, 2000, true), (0, 0, 2));
        assert_eq!(eval_levels(350, 12_500, false, 1750, 2000, false), (1, 1, 1));
    }
}
