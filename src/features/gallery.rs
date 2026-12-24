//! #4 録画・リプレイの簡易トリマー＆クリップ管理ギャラリー、#5 連続スクショの結合。
//!
//! ランチャーの「ギャラリー」に、保存した MP4（録画・リプレイ）・GIF・スクショを新しい順に並べる。
//! 画像・動画はランチャーの WebView2 に公式 API（SetVirtualHostNameToFolderMapping）で
//! 保存フォルダを読み取り専用の仮想ホストとして見せる（ファイルをコピーしない）。
//! 切り出し（無劣化）・Discord 向け 10 MB 圧縮は外部の ffmpeg.exe を使う（録画設定で見つけたもの）。

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tao::event_loop::EventLoopProxy;

use super::FeatureEvent;
use crate::session::UserEvent;

/// ギャラリーで見せるフォルダ（種類, 仮想ホスト名, 実フォルダ）
#[derive(Clone, Debug)]
pub struct MediaDir {
    pub kind: &'static str,
    pub host: &'static str,
    pub dir: PathBuf,
}

pub fn media_dirs(rec_dir: PathBuf, replay_dir: PathBuf, clip_dir: PathBuf, shot_dir: PathBuf) -> Vec<MediaDir> {
    vec![
        MediaDir { kind: "recording", host: "rec.dfp-media", dir: rec_dir },
        MediaDir { kind: "replay", host: "replay.dfp-media", dir: replay_dir },
        MediaDir { kind: "clip", host: "clips.dfp-media", dir: clip_dir },
        MediaDir { kind: "shot", host: "shots.dfp-media", dir: shot_dir },
    ]
}

fn media_type(name: &str) -> Option<&'static str> {
    let l = name.to_ascii_lowercase();
    if l.ends_with(".part.mp4") {
        None // 書き出している途中
    } else if l.ends_with(".mp4") {
        Some("video")
    } else if l.ends_with(".gif") {
        Some("gif")
    } else if l.ends_with(".png") || l.ends_with(".jpg") || l.ends_with(".jpeg") {
        Some("image")
    } else {
        None
    }
}

fn url_escape(name: &str) -> String {
    let mut out = String::with_capacity(name.len() * 3);
    for b in name.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => out.push(*b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn list_with_favs(dirs: &[MediaDir], limit: usize, app_dir: Option<&Path>) -> Value {
    let favs = app_dir.map(crate::features::storage_rot::load_favorites).unwrap_or_default();
    let mut items: Vec<(u64, Value)> = Vec::new();
    for d in dirs {
        // v1.3.1：スクショはゲーム別・月別のフォルダにも入る（2 段まで下を見る）。名前は「ゲーム/年-月/ファイル」
        let mut files: Vec<(String, std::fs::Metadata)> = Vec::new();
        let mut stack: Vec<(PathBuf, String, u8)> = vec![(d.dir.clone(), String::new(), 0)];
        while let Some((dir, rel, depth)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let fname = e.file_name().to_string_lossy().to_string();
                let Ok(meta) = e.metadata() else { continue };
                let rel_name = if rel.is_empty() { fname.clone() } else { format!("{rel}/{fname}") };
                if meta.is_dir() {
                    if depth < 2 && d.kind == "shot" {
                        stack.push((e.path(), rel_name, depth + 1));
                    }
                } else if meta.is_file() {
                    files.push((rel_name, meta));
                }
            }
        }
        for (name, meta) in files {
            let Some(mt) = media_type(&name) else { continue };
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            items.push((
                mtime,
                json!({
                    "kind": d.kind, "type": mt, "name": name, "size": meta.len(), "mtime": mtime,
                    "fav": crate::features::storage_rot::is_favorite(&favs, &name),
                    "path": d.dir.join(&name).to_string_lossy(),
                    "url": format!("https://{}/{}", d.host, url_escape(&name)),
                }),
            ));
        }
    }
    items.ssort_by_key(|a| std::cmp::Reverse(a.0));
    Value::Array(items.into_iter().take(limit).map(|(_, v)| v).collect())
}

#[cfg(test)]
pub fn list(dirs: &[MediaDir], limit: usize) -> Value {
    list_with_favs(dirs, limit, None)
}

/// IPC から来た (種類, ファイル名) を、許可したフォルダの中の実在ファイルに限って解決する（../ などは拒否）
pub fn resolve(dirs: &[MediaDir], kind: &str, name: &str) -> Option<PathBuf> {
    // 「ゲーム/年-月/ファイル」の / だけ許す（\・:・.. は拒否）
    if name.is_empty() || name.starts_with('/') || name.contains(['\\', ':']) || name.split('/').any(|p| p.is_empty() || p == "." || p == "..") || media_type(name).is_none() {
        return None;
    }
    let d = dirs.iter().find(|d| d.kind == kind)?;
    let p = d.dir.join(name);
    p.is_file().then_some(p)
}

fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut p = dir.join(format!("{stem}.{ext}"));
    let mut i = 2;
    while p.exists() {
        p = dir.join(format!("{stem}_{i}.{ext}"));
        i += 1;
    }
    p
}

fn run_ffmpeg(ffmpeg: &Path, args: &[String]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new(ffmpeg)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("ffmpeg を起動できませんでした: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: String = err.lines().rev().take(3).collect::<Vec<_>>().join(" / ");
        Err(format!("ffmpeg が失敗しました: {tail}"))
    }
}

/// v1.1.1 ffmpeg に渡すファイル名：「file:」を付けて、名前が - で始まっても設定と取り違えないようにする
fn ff_path(p: &Path) -> String {
    format!("file:{}", p.to_string_lossy())
}

/// 書き込み中のファイル（成功したら本来の名前へ変える。途中で止まっても .part.mp4 だけが残る）
fn part_path(dst: &Path) -> PathBuf {
    dst.with_extension("part.mp4")
}

/// 前に落ちて残った書き込み途中のファイル（1 時間以上前のもの）を消す
fn clean_stale_parts(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        if !name.ends_with(".part.mp4") {
            continue;
        }
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map(|d| d.as_secs() >= 3600).unwrap_or(false);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// .part.mp4 へ書いてから名前を変える。失敗したら書きかけを消す
fn run_to_part(ffmpeg: &Path, args: Vec<String>, dst: &Path) -> Result<(), String> {
    let part = part_path(dst);
    let r = run_ffmpeg(ffmpeg, &args);
    match r {
        Ok(()) => std::fs::rename(&part, dst).map_err(|e| {
            let _ = std::fs::remove_file(&part);
            format!("保存できませんでした: {e}")
        }),
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

/// 無劣化で切り出す（キーフレーム単位なので、開始は指定より少し前になることがある）
pub fn trim_args(src: &Path, dst: &Path, start: f64, end: f64) -> Vec<String> {
    // 数でない・負の値は 0 秒に、終わりは始まりより後に
    let start = if start.is_finite() { start.max(0.0) } else { 0.0 };
    let end = if end.is_finite() { end.max(start + 0.1) } else { start + 0.1 };
    vec![
        "-hide_banner".into(), "-y".into(),
        "-ss".into(), format!("{start:.2}"),
        "-to".into(), format!("{end:.2}"),
        "-i".into(), ff_path(src),
        "-c".into(), "copy".into(),
        "-avoid_negative_ts".into(), "make_zero".into(),
        "-movflags".into(), "+faststart".into(),
        "-f".into(), "mp4".into(),
        ff_path(&part_path(dst)),
    ]
}

/// #40：Discord の 10 MB に確実に収めるため、9.5 MB（1 MB = 1,000,000 バイト）を目標にする
pub const DISCORD_TARGET_BYTES: u64 = 9_500_000;
/// これを超えたら、ビットレートを下げてもう 1 回だけ作り直す
pub const DISCORD_LIMIT_BYTES: u64 = 10_000_000;

/// 目標の大きさに収まる映像ビットレート（kbps、ffmpeg の k = 1000）。音声 96kbps と mp4 の入れ物の分 3% を引く
pub fn discord_video_kbps(duration_secs: f64, target_bytes: u64) -> u32 {
    let total_kbits = target_bytes as f64 * 8.0 / 1000.0 * 0.97;
    let kbps = total_kbits / duration_secs.max(1.0) - 96.0;
    kbps.clamp(150.0, 8000.0) as u32
}

pub fn compress_args(src: &Path, dst: &Path, video_kbps: u32) -> Vec<String> {
    let v = video_kbps;
    vec![
        "-hide_banner".into(), "-y".into(),
        "-i".into(), ff_path(src),
        "-c:v".into(), "libx264".into(), "-preset".into(), "veryfast".into(),
        "-b:v".into(), format!("{v}k"), "-maxrate".into(), format!("{v}k"), "-bufsize".into(), format!("{}k", v * 2),
        "-vf".into(), "scale='min(1280,iw)':-2".into(),
        "-c:a".into(), "aac".into(), "-b:a".into(), "96k".into(),
        "-movflags".into(), "+faststart".into(),
        "-f".into(), "mp4".into(),
        ff_path(&part_path(dst)),
    ]
}

/// 1 回目が 10 MB を超えたときの 2 回目のビットレート（超えた割合だけ下げ、さらに 1 割引く）
pub fn discord_retry_kbps(first_kbps: u32, got_bytes: u64) -> u32 {
    let ratio = DISCORD_TARGET_BYTES as f64 / got_bytes.max(1) as f64;
    ((first_kbps as f64 * ratio * 0.9) as u32).clamp(150, first_kbps.saturating_sub(1).max(150))
}

pub fn spawn_trim(ffmpeg: PathBuf, src: PathBuf, start: f64, end: f64, proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        let dir = src.parent().map(Path::to_path_buf).unwrap_or_default();
        let stem = src.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "clip".into());
        clean_stale_parts(&dir);
        let safe_start = if start.is_finite() { start.max(0.0) } else { 0.0 };
        let safe_end = if end.is_finite() { end.max(0.0) } else { 0.0 };
        let dst = unique_path(&dir, &format!("{stem}_cut_{safe_start:.0}-{safe_end:.0}s"), "mp4");
        let r = run_to_part(&ffmpeg, trim_args(&src, &dst, start, end), &dst);
        send_done(&proxy, "trim", r.map(|_| dst));
    });
}

pub fn spawn_compress(ffmpeg: PathBuf, src: PathBuf, duration: f64, proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        let dir = src.parent().map(Path::to_path_buf).unwrap_or_default();
        let stem = src.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "clip".into());
        clean_stale_parts(&dir);
        let dst = unique_path(&dir, &format!("{stem}_discord"), "mp4");
        let duration = if duration.is_finite() { duration } else { 0.0 };
        let kbps = discord_video_kbps(duration, DISCORD_TARGET_BYTES);
        let mut r = run_to_part(&ffmpeg, compress_args(&src, &dst, kbps), &dst);
        // #40：10 MB を超えてしまったら、ビットレートを下げて 1 回だけ作り直す
        if r.is_ok() {
            let got = std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
            if got > DISCORD_LIMIT_BYTES {
                r = run_to_part(&ffmpeg, compress_args(&src, &dst, discord_retry_kbps(kbps, got)), &dst);
            }
        }
        send_done(&proxy, "compress", r.map(|_| dst));
    });
}

/// スクショを縦に並べて 1 枚にする（幅は一番狭い画像に合わせて縮小）
pub fn stitch_vertical(images: &[(u32, u32, Vec<u8>)]) -> Option<(u32, u32, Vec<u8>)> {
    let min_w = images.iter().map(|i| i.0).min()?;
    if min_w == 0 {
        return None;
    }
    let mut parts: Vec<(u32, u32, Vec<u8>)> = Vec::new();
    for (w, h, rgb) in images {
        if *w == min_w {
            parts.push((*w, *h, rgb.clone()));
        } else {
            parts.push(crate::codec::downscale_rgb_bilinear(*w, *h, rgb, min_w));
        }
    }
    let total_h = parts.iter().try_fold(0u32, |acc, p| acc.checked_add(p.1))?;
    if total_h == 0 || total_h > 30000 {
        return None;
    }
    let total_bytes = (min_w as usize).checked_mul(total_h as usize)?.checked_mul(3)?;
    let mut out = Vec::with_capacity(total_bytes);
    for (w, h, rgb) in parts {
        if w != min_w {
            return None;
        }
        let needed = (w as usize).checked_mul(h as usize)?.checked_mul(3)?;
        if rgb.len() < needed {
            return None;
        }
        out.extend_from_slice(&rgb[..needed]);
    }
    Some((min_w, total_h, out))
}

pub fn spawn_stitch(srcs: Vec<PathBuf>, out_dir: PathBuf, proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        let r = (|| -> Result<PathBuf, String> {
            if srcs.len() < 2 {
                return Err("2 枚以上選んでください".into());
            }
            let mut imgs = Vec::new();
            for p in &srcs {
                let bytes = std::fs::read(p).map_err(|e| format!("読めませんでした: {e}"))?;
                imgs.push(crate::codec::decode_png_rgb(&bytes).ok_or("PNG として読めませんでした")?);
            }
            let (w, h, rgb) = stitch_vertical(&imgs).ok_or("画像が大きすぎてつなげられません")?;
            let png = crate::codec::encode_png_rgb(w, h, &rgb).ok_or("PNG を作れませんでした")?;
            let stamp = crate::watch::now_local_hm().0.replace('-', "");
            let dst = unique_path(&out_dir, &format!("stitched_{stamp}"), "png");
            std::fs::write(&dst, png).map_err(|e| format!("保存できませんでした: {e}"))?;
            Ok(dst)
        })();
        send_done(&proxy, "stitch", r);
    });
}

fn send_done(proxy: &EventLoopProxy<UserEvent>, kind: &str, r: Result<PathBuf, String>) {
    let ev = match r {
        Ok(p) => FeatureEvent::JobDone {
            kind: kind.into(),
            ok: true,
            message: p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            path: Some(p),
        },
        Err(e) => FeatureEvent::JobDone { kind: kind.into(), ok: false, message: e, path: None },
    };
    let _ = proxy.send_event(UserEvent::Feature(ev));
}

/// MP4 の長さ（秒）。moov/mvhd を読むだけ（全体は読まない）
pub fn mp4_duration(p: &Path) -> Option<f64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(p).ok()?;
    let len = f.metadata().ok()?.len();
    let mut pos = 0u64;
    let mut end = len;
    let mut hdr = [0u8; 16];
    let mut depth = 0;
    while pos + 8 <= end && depth < 4 {
        f.seek(SeekFrom::Start(pos)).ok()?;
        f.read_exact(&mut hdr[..8]).ok()?;
        let mut size = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let kind = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let mut head = 8u64;
        if size == 1 {
            f.read_exact(&mut hdr[8..16]).ok()?;
            size = u64::from_be_bytes(hdr[8..16].try_into().ok()?);
            head = 16;
        } else if size == 0 {
            size = end - pos;
        }
        if size < head {
            return None;
        }
        match &kind {
            b"moov" => {
                end = pos + size;
                pos += head;
                depth += 1;
                continue;
            }
            b"mvhd" => {
                let mut b = [0u8; 32];
                f.read_exact(&mut b).ok()?;
                let (ts, dur) = if b[0] == 1 {
                    (u32::from_be_bytes(b[20..24].try_into().ok()?) as f64, u64::from_be_bytes(b[24..32].try_into().ok()?) as f64)
                } else {
                    (u32::from_be_bytes(b[12..16].try_into().ok()?) as f64, u32::from_be_bytes(b[16..20].try_into().ok()?) as f64)
                };
                return (ts > 0.0).then_some(dur / ts);
            }
            _ => pos += size,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(base: &Path) -> Vec<MediaDir> {
        media_dirs(base.join("rec"), base.join("rep"), base.join("clips"), base.join("shots"))
    }

    #[test]
    fn resolve_rejects_traversal_and_unknown_types() {
        let tmp = crate::test_util::TestTempDir::new("dfp-gal-");
        let d = dirs(&tmp);
        std::fs::create_dir_all(&d[3].dir).unwrap();
        std::fs::write(d[3].dir.join("a.png"), b"x").unwrap();
        assert!(resolve(&d, "shot", "a.png").is_some());
        assert!(resolve(&d, "shot", "../a.png").is_none());
        assert!(resolve(&d, "shot", "..\\a.png").is_none());
        assert!(resolve(&d, "shot", "C:a.png").is_none());
        assert!(resolve(&d, "shot", "a.exe").is_none());
        assert!(resolve(&d, "nope", "a.png").is_none());
        let listed = list(&d, 10);
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert_eq!(listed[0]["url"], "https://shots.dfp-media/a.png");
    }

    #[test]
    fn discord_bitrate_fits_10mb() {
        let k = discord_video_kbps(30.0, DISCORD_TARGET_BYTES);
        // ffmpeg の k = 1000 ビット。中身の合計が 9.5 MB を超えない
        let total_bytes = (k + 96) as f64 * 1000.0 * 30.0 / 8.0;
        assert!(total_bytes <= DISCORD_TARGET_BYTES as f64, "{total_bytes}");
        assert_eq!(discord_video_kbps(10000.0, DISCORD_TARGET_BYTES), 150);
        assert_eq!(discord_video_kbps(f64::NAN, DISCORD_TARGET_BYTES), discord_video_kbps(1.0, DISCORD_TARGET_BYTES));
        // 2 回目は 1 回目より必ず下げる
        let k2 = discord_retry_kbps(k, 12_000_000);
        assert!(k2 < k && k2 >= 150, "{k} -> {k2}");
        assert_eq!(discord_retry_kbps(150, 12_000_000), 150);
        // 書き込みは .part.mp4 へ・名前は file: 付き
        let a = compress_args(Path::new("C:\\v\\a.mp4"), Path::new("C:\\v\\-b.mp4"), 1000);
        assert_eq!(a.last().unwrap(), "file:C:\\v\\-b.part.mp4");
        let t = trim_args(Path::new("a.mp4"), Path::new("b.mp4"), f64::NAN, -5.0);
        assert!(t.contains(&"0.00".to_string()) && t.contains(&"0.10".to_string()));
        assert_eq!(url_escape("録画 1.mp4"), "%E9%8C%B2%E7%94%BB%201.mp4");
    }

    #[test]
    fn stitch_stacks_and_scales_to_narrowest() {
        let a = (4u32, 2u32, vec![10u8; 4 * 2 * 3]);
        let b = (8u32, 4u32, vec![200u8; 8 * 4 * 3]);
        let (w, h, rgb) = stitch_vertical(&[a, b]).unwrap();
        assert_eq!(w, 4);
        assert_eq!(h, 2 + 2);
        assert_eq!(rgb.len(), (4 * 4 * 3) as usize);
        assert_eq!(rgb[0], 10);
        assert_eq!(rgb[rgb.len() - 1], 200);
    }
}
