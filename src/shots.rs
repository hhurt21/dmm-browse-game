//! スクショの切り出し・保存（v1.3.1 で main.rs から分けた）

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use tao::event_loop::EventLoopProxy;

use crate::session::UserEvent;
use crate::{codec, watch, winutil};

pub fn crop_and_encode_shot(
    png_bytes: &[u8],
    origin: (f64, f64),
    css_w: f64,
    css_h: f64,
    game_w: u32,
    game_h: u32,
) -> Option<(u32, u32, Vec<u8>, Vec<u8>)> {
    let (iw, ih, raw) = codec::decode_png_rgb(png_bytes)?;
    if iw == 0 || ih == 0 {
        return None;
    }
    let sx = if css_w.is_finite() && css_w > 1.0 { iw as f64 / css_w } else { 1.0 };
    let sy = if css_h.is_finite() && css_h > 1.0 { ih as f64 / css_h } else { 1.0 };
    let ox = if origin.0.is_finite() { origin.0 } else { 0.0 };
    let oy = if origin.1.is_finite() { origin.1 } else { 0.0 };
    let x0 = (ox * sx).round().clamp(0.0, (iw - 1) as f64) as u32;
    let y0 = (oy * sy).round().clamp(0.0, (ih - 1) as f64) as u32;
    let cw = ((game_w as f64) * sx).round().clamp(1.0, (iw - x0) as f64) as u32;
    let ch = ((game_h as f64) * sy).round().clamp(1.0, (ih - y0) as f64) as u32;

    let row_bytes = (cw as usize).checked_mul(3)?;
    let total_bytes = (ch as usize).checked_mul(row_bytes)?;
    let mut rgb = Vec::with_capacity(total_bytes);
    for y in y0..(y0 + ch) {
        let row = (y as usize).checked_mul(iw as usize)?.checked_mul(3)?;
        let start = row.checked_add((x0 as usize).checked_mul(3)?)?;
        let end = start.checked_add(row_bytes)?;
        rgb.extend_from_slice(raw.get(start..end)?);
    }
    let out_png = codec::encode_png_rgb(cw, ch, &rgb)?;
    Some((cw, ch, rgb, out_png))
}

/// v1.3.1（C-01）スクショの置き場所：ゲーム別に分けるなら shots\<名前>\<年-月>\
fn shot_subdir(shot_dir: &std::path::Path, prefix: &str, by_game: bool, stamp: &str) -> PathBuf {
    if !by_game {
        return shot_dir.to_path_buf();
    }
    let safe: String = prefix.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    let safe = if safe.trim_matches('_').is_empty() { "other".to_string() } else { safe };
    let month: String = stamp.chars().take(7).collect();
    shot_dir.join(safe).join(month)
}

pub static SHOT_BY_GAME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn save_shot_async(
    shot_dir: PathBuf,
    prefix: String,
    to_clipboard: bool,
    proxy: EventLoopProxy<UserEvent>,
    task: impl FnOnce() -> Option<(u32, u32, Vec<u8>, Vec<u8>)> + Send + 'static,
) {
    save_png_async(shot_dir, prefix.clone(), prefix, to_clipboard, proxy, task);
}

/// フォルダ（ゲーム別に分けるときの名前）とファイル名の頭を別々に決めて保存する
pub fn save_png_async(
    shot_dir: PathBuf,
    folder: String,
    prefix: String,
    to_clipboard: bool,
    proxy: EventLoopProxy<UserEvent>,
    task: impl FnOnce() -> Option<(u32, u32, Vec<u8>, Vec<u8>)> + Send + 'static,
) {
    let by_game = SHOT_BY_GAME.load(Ordering::Relaxed);
    std::thread::spawn(move || {
        let Some((cw, ch, rgb, png_bytes)) = task() else {
            let _ = proxy.send_event(UserEvent::Notice("スクショの保存に失敗しました".into()));
            return;
        };
        let (_, stamp) = watch::now_local();
        let shot_dir = shot_subdir(&shot_dir, &folder, by_game, &stamp);
        let _ = std::fs::create_dir_all(&shot_dir);
        let clean_stamp = stamp.replace([' ', ':'], "-");
        let safe_prefix: String = prefix
            .chars()
            .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
            .collect();
        let safe_prefix = safe_prefix.trim().trim_end_matches('.');
        let safe_prefix = if safe_prefix.is_empty() { "shot" } else { safe_prefix };
        let path = shot_dir.join(format!("{safe_prefix}-{clean_stamp}.png"));
        let saved = std::fs::write(&path, &png_bytes).is_ok();
        let copied = if to_clipboard && cw > 0 && ch > 0 && !rgb.is_empty() {
            winutil::copy_rgb_to_clipboard(cw, ch, &rgb)
        } else {
            false
        };
        let msg = match (saved, copied) {
            (true, true) => "スクショを保存＋クリップボードにコピーしました",
            (true, false) => "スクショを保存しました",
            (false, true) => "スクショの保存に失敗しました（クリップボードにはコピー済み）",
            (false, false) => "スクショの保存に失敗しました",
        };
        let _ = proxy.send_event(UserEvent::Notice(msg.into()));
    });
}

/// そのゲームのいちばん新しいスクショ（ゲーム別のフォルダと、分ける前の置き方の両方を見る）
pub fn latest_shot(shot_dir: &std::path::Path, game_id: &str) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut look = |dir: &std::path::Path| {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if !(n.starts_with(&format!("{game_id}-")) && n.ends_with(".png")) || n.contains("-card-") {
                continue;
            }
            if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
                if best.as_ref().map(|b| t > b.0).unwrap_or(true) {
                    best = Some((t, e.path()));
                }
            }
        }
    };
    look(shot_dir);
    if let Ok(rd) = std::fs::read_dir(shot_dir.join(game_id)) {
        for e in rd.flatten() {
            if e.path().is_dir() {
                look(&e.path());
            }
        }
    }
    best.map(|b| b.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shot_folder_by_game_and_month() {
        let base = std::path::Path::new("C:/s");
        assert_eq!(shot_subdir(base, "aigis", true, "2026-12-05 10:00:00.000"), base.join("aigis").join("2026-12"));
        assert_eq!(shot_subdir(base, "aigis", false, "2026-12-05 10:00:00.000"), base.to_path_buf());
        // ファイル名に使えない文字は _ に、空なら other
        assert_eq!(shot_subdir(base, "a/b:c", true, "2026-12-05"), base.join("a_b_c").join("2026-12"));
        assert_eq!(shot_subdir(base, "..", true, "2026-12-05"), base.join("other").join("2026-12"));
    }
}
