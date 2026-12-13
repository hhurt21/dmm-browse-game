#[allow(unused_imports)]
use crate::ssort::SSort;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::os::windows::io::FromRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_OUTBOUND;
use windows::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT};

const CREATE_NO_WINDOW: u32 = 0x08000000;
static PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

fn spawn_audio_pipe_writer(pipe_name: &str, rx: Receiver<Vec<u8>>) -> JoinHandle<()> {
    let name = pipe_name.to_string();
    std::thread::spawn(move || unsafe {
        let wname = HSTRING::from(&name);
        let h = CreateNamedPipeW(
            &wname,
            PIPE_ACCESS_OUTBOUND,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            65536,
            65536,
            0,
            None,
        );
        if h == INVALID_HANDLE_VALUE || h.is_invalid() {
            return;
        }
        let _ = ConnectNamedPipe(h, None);
        let mut file = File::from_raw_handle(h.0 as _);
        while let Ok(chunk) = rx.recv() {
            if chunk.is_empty() {
                break;
            }
            if file.write_all(&chunk).is_err() {
                break;
            }
        }
        let _ = file.flush();
    })
}

pub struct FfmpegRecorder {
    child: Child,
    video_stdin: Option<BufWriter<ChildStdin>>,
    audio_tx: Option<Sender<Vec<u8>>>,
    audio_thread: Option<JoinHandle<()>>,
    part_path: PathBuf,
    final_path: PathBuf,
}

impl FfmpegRecorder {
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        ffmpeg_exe: &Path,
        encoder: &str,
        width: u32,
        height: u32,
        fps: u32,
        video_kbps: u32,
        audio_kbps: u32,
        with_audio: bool,
        final_path: PathBuf,
    ) -> Result<Self, String> {
        if let Some(parent) = final_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let part_path = final_path.with_extension("mp4.part");
        let _ = fs::remove_file(&part_path);

        let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pipe_name = format!(r"\\.\pipe\dfp_rec_aud_{}_{}", std::process::id(), seq);

        let (audio_tx, audio_thread) = if with_audio {
            let (tx, rx) = mpsc::channel();
            let th = spawn_audio_pipe_writer(&pipe_name, rx);
            (Some(tx), Some(th))
        } else {
            (None, None)
        };

        let mut cmd = Command::new(ffmpeg_exe);
        cmd.creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        cmd.args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "nv12",
            "-s:v",
            &format!("{width}x{height}"),
            "-r",
            &fps.to_string(),
            "-i",
            "pipe:0",
        ]);

        if with_audio {
            cmd.args([
                "-f",
                "s16le",
                "-ar",
                "48000",
                "-ac",
                "2",
                "-i",
                &pipe_name,
            ]);
        }

        let gop = (fps * 2).to_string();
        let vb = format!("{video_kbps}k");
        let ab = format!("{audio_kbps}k");
        match encoder {
            "libsvtav1" => {
                cmd.args([
                    "-c:v", "libsvtav1",
                    "-preset", "8",
                    "-b:v", &vb,
                    "-g", &gop,
                    "-svtav1-params", "tune=0",
                ]);
            }
            "av1_amf" | "av1_nvenc" | "av1_qsv" => {
                cmd.args([
                    "-c:v", encoder,
                    "-b:v", &vb,
                    "-g", &gop,
                ]);
            }
            _ => {
                cmd.args([
                    "-c:v", encoder,
                    "-b:v", &vb,
                    "-g", &gop,
                ]);
            }
        }

        if with_audio {
            cmd.args(["-c:a", "aac", "-b:a", &ab]);
        } else {
            cmd.arg("-an");
        }
        cmd.args([
            "-pix_fmt", "yuv420p",
            "-movflags", "+faststart",
            "-f", "mp4",
        ]);
        cmd.arg(&part_path);

        let mut child = cmd.spawn().map_err(|e| format!("ffmpeg 起動失敗: {e}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "ffmpeg stdin を取得できませんでした".to_string())?;
        let video_stdin = Some(BufWriter::with_capacity(1024 * 1024, stdin));

        Ok(FfmpegRecorder {
            child,
            video_stdin,
            audio_tx,
            audio_thread,
            part_path,
            final_path,
        })
    }

    pub fn write_video_nv12(&mut self, nv12_bytes: &[u8]) -> Result<(), String> {
        let Some(w) = self.video_stdin.as_mut() else {
            return Err("ffmpeg video stdin closed".into());
        };
        w.write_all(nv12_bytes).map_err(|e| format!("ffmpeg video pipe write: {e}"))
    }

    pub fn write_audio_pcm(&mut self, pcm_bytes: &[u8]) {
        if let Some(tx) = &self.audio_tx {
            let _ = tx.send(pcm_bytes.to_vec());
        }
    }

    pub fn finish(mut self) -> Result<(PathBuf, u64), String> {
        if let Some(mut w) = self.video_stdin.take() {
            let _ = w.flush();
            drop(w);
        }
        if let Some(tx) = self.audio_tx.take() {
            let _ = tx.send(Vec::new());
            drop(tx);
        }
        if let Some(th) = self.audio_thread.take() {
            let _ = th.join();
        }

        let deadline = Instant::now() + Duration::from_secs(12);
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(st)) => break Ok(st),
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
                Ok(None) => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break Err("ffmpeg 終了タイムアウト".to_string());
                }
                Err(e) => break Err(format!("ffmpeg wait error: {e}")),
            }
        }?;

        if !status.success() {
            let mut err_msg = String::new();
            if let Some(mut se) = self.child.stderr.take() {
                use std::io::Read;
                let _ = se.read_to_string(&mut err_msg);
            }
            let _ = fs::remove_file(&self.part_path);
            return Err(format!("ffmpeg 終了コード {}: {}", status.code().map(|c| c.to_string()).unwrap_or_else(|| "?".into()), err_msg.trim()));
        }

        let _ = fs::remove_file(&self.final_path);
        fs::rename(&self.part_path, &self.final_path).map_err(|e| format!("ファイルリネーム失敗: {e}"))?;
        let sz = fs::metadata(&self.final_path).map(|m| m.len()).unwrap_or(0);
        let _ = CloseHandle;
        Ok((self.final_path, sz))
    }
}

/// 外部 ffmpeg 用の 2 秒セグメントリングリプレイバッファ
pub struct FfmpegReplaySegments {
    ffmpeg_exe: PathBuf,
    temp_dir: PathBuf,
    child: Child,
    video_stdin: Option<BufWriter<ChildStdin>>,
    audio_tx: Option<Sender<Vec<u8>>>,
    audio_thread: Option<JoinHandle<()>>,
    max_keep_secs: u32,
    max_bytes: u64,
    last_prune: Instant,
}

impl FfmpegReplaySegments {
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        ffmpeg_exe: &Path,
        encoder: &str,
        width: u32,
        height: u32,
        fps: u32,
        video_kbps: u32,
        audio_kbps: u32,
        with_audio: bool,
        max_keep_secs: u32,
        max_memory_mb: u32,
    ) -> Result<Self, String> {
        let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp_dir = std::env::temp_dir().join(format!("dfp_ff_replay_{}_{}", std::process::id(), seq));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).map_err(|e| format!("replay temp dir: {e}"))?;

        let pipe_name = format!(r"\\.\pipe\dfp_rep_aud_{}_{}", std::process::id(), seq);
        let (audio_tx, audio_thread) = if with_audio {
            let (tx, rx) = mpsc::channel();
            let th = spawn_audio_pipe_writer(&pipe_name, rx);
            (Some(tx), Some(th))
        } else {
            (None, None)
        };

        let mut cmd = Command::new(ffmpeg_exe);
        cmd.creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        cmd.args([
            "-y", "-hide_banner", "-loglevel", "error",
            "-f", "rawvideo", "-pix_fmt", "nv12",
            "-s:v", &format!("{width}x{height}"),
            "-r", &fps.to_string(),
            "-i", "pipe:0",
        ]);
        if with_audio {
            cmd.args(["-f", "s16le", "-ar", "48000", "-ac", "2", "-i", &pipe_name]);
        }

        let gop = (fps * 2).to_string();
        let vb = format!("{video_kbps}k");
        let ab = format!("{audio_kbps}k");
        if encoder == "libsvtav1" {
            cmd.args(["-c:v", "libsvtav1", "-preset", "8", "-b:v", &vb, "-g", &gop, "-svtav1-params", "tune=0"]);
        } else {
            cmd.args(["-c:v", encoder, "-b:v", &vb, "-g", &gop]);
        }
        if with_audio {
            cmd.args(["-c:a", "aac", "-b:a", &ab]);
        } else {
            cmd.arg("-an");
        }
        let seg_pattern = temp_dir.join("seg_%05d.mkv");
        cmd.args([
            "-pix_fmt", "yuv420p",
            "-f", "segment",
            "-segment_time", "2",
            "-reset_timestamps", "1",
        ]);
        cmd.arg(seg_pattern);

        let mut child = cmd.spawn().map_err(|e| format!("ffmpeg replay spawn: {e}"))?;
        let stdin = child.stdin.take().ok_or("ffmpeg replay stdin")?;
        Ok(FfmpegReplaySegments {
            ffmpeg_exe: ffmpeg_exe.to_path_buf(),
            temp_dir,
            child,
            video_stdin: Some(BufWriter::with_capacity(1024 * 1024, stdin)),
            audio_tx,
            audio_thread,
            max_keep_secs: max_keep_secs.clamp(10, 300),
            max_bytes: (max_memory_mb.clamp(64, 1024) as u64) * 1024 * 1024,
            last_prune: Instant::now(),
        })
    }

    pub fn write_video_nv12(&mut self, nv12_bytes: &[u8]) -> Result<(), String> {
        let Some(w) = self.video_stdin.as_mut() else {
            return Err("ffmpeg replay stdin closed".into());
        };
        w.write_all(nv12_bytes).map_err(|e| format!("ffmpeg replay video: {e}"))?;
        if self.last_prune.elapsed() >= Duration::from_secs(2) {
            self.last_prune = Instant::now();
            self.prune_old_segments();
        }
        Ok(())
    }

    pub fn write_audio_pcm(&mut self, pcm: &[u8]) {
        if let Some(tx) = &self.audio_tx {
            let _ = tx.send(pcm.to_vec());
        }
    }

    fn completed_segments(&self) -> Vec<(PathBuf, u64)> {
        let Ok(rd) = fs::read_dir(&self.temp_dir) else { return Vec::new() };
        let mut items: Vec<(PathBuf, u64)> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("mkv") {
                    let len = e.metadata().map(|m| m.len()).unwrap_or(0);
                    Some((p, len))
                } else {
                    None
                }
            })
            .collect();
        items.ssort_by(|a, b| a.0.cmp(&b.0));
        // 最後の 1 つは現在書き込み中の可能性が高いので確定済みのみ返す
        if !items.is_empty() {
            items.pop();
        }
        items
    }

    fn prune_old_segments(&self) {
        let mut segs: VecDeque<(PathBuf, u64)> = self.completed_segments().into();
        let max_segs = ((self.max_keep_secs as usize) / 2) + 2;
        while segs.len() > max_segs {
            if let Some((p, _)) = segs.pop_front() {
                let _ = fs::remove_file(p);
            }
        }
        let mut total: u64 = segs.iter().map(|s| s.1).sum();
        while total > self.max_bytes && segs.len() > 1 {
            if let Some((p, sz)) = segs.pop_front() {
                total = total.saturating_sub(sz);
                let _ = fs::remove_file(p);
            }
        }
    }

    pub fn stats(&self) -> (f32, usize) {
        let segs = self.completed_segments();
        let secs = (segs.len() * 2) as f32;
        let bytes: u64 = segs.iter().map(|s| s.1).sum();
        (secs.min(self.max_keep_secs as f32), bytes as usize)
    }

    /// 確定済みセグメントをコピーして別スレッドで `-c copy` 結合できるようにスナップショットを作る
    pub fn snapshot_segments(&self, target_secs: u32) -> Option<(PathBuf, Vec<PathBuf>, f32)> {
        let segs = self.completed_segments();
        if segs.is_empty() {
            return None;
        }
        let want = ((target_secs.clamp(5, 300) as usize) / 2).max(1);
        let start = segs.len().saturating_sub(want);
        let mut copied = Vec::new();
        let copy_dir = self.temp_dir.join(format!("snap_{}", PIPE_SEQ.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::create_dir_all(&copy_dir);
        for (idx, (src, _)) in segs[start..].iter().enumerate() {
            let dst = copy_dir.join(format!("s_{idx:04}.mkv"));
            if fs::copy(src, &dst).is_ok() {
                copied.push(dst);
            }
        }
        if copied.is_empty() {
            let _ = fs::remove_dir_all(&copy_dir);
            return None;
        }
        let secs = (copied.len() * 2) as f32;
        Some((self.ffmpeg_exe.clone(), copied, secs))
    }

    pub fn flush_snapshot(
        ffmpeg_exe: &Path,
        segs: Vec<PathBuf>,
        final_path: &Path,
    ) -> Result<u64, String> {
        if segs.is_empty() {
            return Err("保存可能なリプレイセグメントがありません".into());
        }
        let snap_dir = segs[0].parent().map(Path::to_path_buf);
        let list_path = snap_dir
            .as_ref()
            .map(|d| d.join("concat.txt"))
            .unwrap_or_else(|| std::env::temp_dir().join("dfp_concat.txt"));

        let mut list_body = String::new();
        for p in &segs {
            let esc = p.to_string_lossy().replace('\'', "'\\''");
            list_body.push_str(&format!("file '{esc}'\n"));
        }
        let _ = fs::write(&list_path, list_body);
        if let Some(parent) = final_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let part = final_path.with_extension("mp4.part");
        let _ = fs::remove_file(&part);

        let out = Command::new(ffmpeg_exe)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-y", "-hide_banner", "-loglevel", "error", "-f", "concat", "-safe", "0", "-i"])
            .arg(&list_path)
            .args(["-c", "copy", "-movflags", "+faststart", "-f", "mp4"])
            .arg(&part)
            .output()
            .map_err(|e| format!("ffmpeg concat spawn: {e}"))?;

        if let Some(d) = snap_dir {
            let _ = fs::remove_dir_all(d);
        }
        if !out.status.success() {
            let _ = fs::remove_file(&part);
            return Err(format!(
                "ffmpeg replay concat failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let _ = fs::remove_file(final_path);
        fs::rename(&part, final_path).map_err(|e| format!("replay rename: {e}"))?;
        Ok(fs::metadata(final_path).map(|m| m.len()).unwrap_or(0))
    }

    pub fn clear_segments(&self) {
        for (p, _) in self.completed_segments() {
            let _ = fs::remove_file(p);
        }
    }
}

impl Drop for FfmpegReplaySegments {
    fn drop(&mut self) {
        if let Some(mut w) = self.video_stdin.take() {
            let _ = w.flush();
            drop(w);
        }
        if let Some(tx) = self.audio_tx.take() {
            let _ = tx.send(Vec::new());
            drop(tx);
        }
        if let Some(th) = self.audio_thread.take() {
            let _ = th.join();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.temp_dir);
    }
}
