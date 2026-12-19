#[allow(unused_imports)]
use crate::ssort::SSort;
use std::collections::VecDeque;
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{HSTRING, HRESULT};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{WriteFile, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_OUTBOUND};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE};

const CREATE_NO_WINDOW: u32 = 0x08000000;
static PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

struct SendHandle(HANDLE);
unsafe impl Send for SendHandle {}
unsafe impl Sync for SendHandle {}

fn prepare_audio_pipe_writer(
    pipe_name: &str,
) -> Result<(Sender<Vec<u8>>, SendHandle, JoinHandle<()>), String> {
    unsafe {
        let wname = HSTRING::from(pipe_name);
        let h = CreateNamedPipeW(
            &wname,
            PIPE_ACCESS_OUTBOUND | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            65536,
            65536,
            0,
            None,
        );
        if h == INVALID_HANDLE_VALUE || h.is_invalid() {
            return Err("CreateNamedPipeW failed".into());
        }
        let ov_ev = CreateEventW(None, true, false, None).map_err(|e| {
            let _ = CloseHandle(h);
            format!("CreateEventW ov: {e}")
        })?;
        let stop_ev = CreateEventW(None, true, false, None).map_err(|e| {
            let _ = CloseHandle(ov_ev);
            let _ = CloseHandle(h);
            format!("CreateEventW stop: {e}")
        })?;
        let (tx, rx): (Sender<Vec<u8>>, Receiver<Vec<u8>>) = mpsc::channel();
        let sh_pipe = SendHandle(h);
        let sh_ov = SendHandle(ov_ev);
        let sh_stop = SendHandle(stop_ev);
        let th = std::thread::spawn(move || {
            let (sh_pipe, sh_ov, sh_stop) = (sh_pipe, sh_ov, sh_stop);
            let pipe = sh_pipe.0;
            let ov_h = sh_ov.0;
            let stop_h = sh_stop.0;
            let mut ov = OVERLAPPED {
                hEvent: ov_h,
                ..Default::default()
            };
            let connected = match ConnectNamedPipe(pipe, Some(&mut ov)) {
                Ok(()) => true,
                Err(e) if e.code() == HRESULT::from_win32(ERROR_PIPE_CONNECTED.0) => true,
                Err(e) if e.code() == HRESULT::from_win32(ERROR_IO_PENDING.0) => {
                    let handles = [ov_h, stop_h];
                    let wr = WaitForMultipleObjects(&handles, false, INFINITE);
                    if wr == WAIT_OBJECT_0 {
                        let mut dummy = 0u32;
                        GetOverlappedResult(pipe, &ov, &mut dummy, false).is_ok()
                    } else {
                        let _ = CancelIoEx(pipe, Some(&ov));
                        let mut dummy = 0u32;
                        let _ = GetOverlappedResult(pipe, &ov, &mut dummy, true);
                        false
                    }
                }
                Err(_) => false,
            };
            if connected {
                'outer: while let Ok(chunk) = rx.recv() {
                    let mut off = 0usize;
                    while off < chunk.len() {
                        let mut wov = OVERLAPPED {
                            hEvent: ov_h,
                            ..Default::default()
                        };
                        let mut written = 0u32;
                        match WriteFile(pipe, Some(&chunk[off..]), None, Some(&mut wov)) {
                            Ok(()) => {
                                if GetOverlappedResult(pipe, &wov, &mut written, true).is_err() || written == 0 {
                                    break 'outer;
                                }
                                off += written as usize;
                            }
                            Err(e) if e.code() == HRESULT::from_win32(ERROR_IO_PENDING.0) => {
                                let handles = [ov_h, stop_h];
                                if WaitForMultipleObjects(&handles, false, INFINITE) != WAIT_OBJECT_0 {
                                    let _ = CancelIoEx(pipe, Some(&wov));
                                    let mut dummy = 0u32;
                                    let _ = GetOverlappedResult(pipe, &wov, &mut dummy, true);
                                    break 'outer;
                                }
                                if GetOverlappedResult(pipe, &wov, &mut written, false).is_err() || written == 0 {
                                    break 'outer;
                                }
                                off += written as usize;
                            }
                            Err(_) => break 'outer,
                        }
                    }
                }
            }
            let _ = CloseHandle(ov_h);
            let _ = CloseHandle(pipe);
        });
        Ok((tx, SendHandle(stop_ev), th))
    }
}

/// ffmpeg がたまった音を読み終えるのを待つ長さ
const AUDIO_DRAIN_LIMIT: Duration = Duration::from_secs(10);

/// 録画を締めるとき：送り済みの音が全部渡るまで待つ。先に `shutdown_audio_pipe` で止めると、
/// 書きかけの分とその後ろが捨てられて動画の末尾の音が消える。読む側がいなくなったら待たない
fn drain_audio_pipe(
    tx: &mut Option<Sender<Vec<u8>>>,
    th: &Option<JoinHandle<()>>,
    limit: Duration,
    mut reader_alive: impl FnMut() -> bool,
) {
    drop(tx.take());
    let Some(j) = th else { return };
    let deadline = Instant::now() + limit;
    while !j.is_finished() && Instant::now() < deadline && reader_alive() {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// すぐに止める（送り残しは捨てる）
fn shutdown_audio_pipe(
    tx: &mut Option<Sender<Vec<u8>>>,
    stop_ev: &mut Option<SendHandle>,
    th: &mut Option<JoinHandle<()>>,
) {
    drop(tx.take());
    if let Some(ev) = stop_ev.take() {
        unsafe {
            let _ = SetEvent(ev.0);
        }
        if let Some(j) = th.take() {
            let _ = j.join();
        }
        unsafe {
            let _ = CloseHandle(ev.0);
        }
    } else if let Some(j) = th.take() {
        let _ = j.join();
    }
}

pub struct FfmpegRecorder {
    child: Child,
    video_stdin: Option<BufWriter<ChildStdin>>,
    audio_tx: Option<Sender<Vec<u8>>>,
    audio_stop_ev: Option<SendHandle>,
    audio_thread: Option<JoinHandle<()>>,
    stderr_thread: Option<JoinHandle<String>>,
    part_path: PathBuf,
    final_path: PathBuf,
    finished: bool,
}

/// 仕上げ（+faststart で中身を並べ直す）を待つ長さ。書いた量に合わせて延ばす（10 MB につき 1 秒＋1 分）
fn finish_limit(part_bytes: u64) -> Duration {
    Duration::from_secs(60 + part_bytes / (10 * 1024 * 1024))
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

        let (mut audio_tx, mut audio_stop_ev, mut audio_thread) = if with_audio {
            match prepare_audio_pipe_writer(&pipe_name) {
                Ok((tx, ev, th)) => (Some(tx), Some(ev), Some(th)),
                Err(e) => return Err(format!("ffmpeg audio pipe: {e}")),
            }
        } else {
            (None, None, None)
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

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                shutdown_audio_pipe(&mut audio_tx, &mut audio_stop_ev, &mut audio_thread);
                return Err(format!("ffmpeg 起動失敗: {e}"));
            }
        };
        let stderr_thread = child.stderr.take().map(|mut se| {
            std::thread::spawn(move || {
                let mut buf = String::new();
                let _ = se.read_to_string(&mut buf);
                buf
            })
        });
        let Some(stdin) = child.stdin.take() else {
            shutdown_audio_pipe(&mut audio_tx, &mut audio_stop_ev, &mut audio_thread);
            let _ = child.kill();
            let _ = child.wait();
            return Err("ffmpeg stdin を取得できませんでした".to_string());
        };
        let video_stdin = Some(BufWriter::with_capacity(1024 * 1024, stdin));

        Ok(FfmpegRecorder {
            child,
            video_stdin,
            audio_tx,
            audio_stop_ev,
            audio_thread,
            stderr_thread,
            part_path,
            final_path,
            finished: false,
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
        let child = &mut self.child;
        drain_audio_pipe(&mut self.audio_tx, &self.audio_thread, AUDIO_DRAIN_LIMIT, || matches!(child.try_wait(), Ok(None)));
        shutdown_audio_pipe(&mut self.audio_tx, &mut self.audio_stop_ev, &mut self.audio_thread);

        let limit = finish_limit(fs::metadata(&self.part_path).map(|m| m.len()).unwrap_or(0));
        let deadline = Instant::now() + limit;
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(st)) => break Ok(st),
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
                Ok(None) => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    // 録った中身は消さない（Drop でも消さないように済みの印を付ける）
                    self.finished = true;
                    break Err(format!(
                        "ffmpeg の仕上げが {} 秒で終わりませんでした。途中のファイルを残しました：{}",
                        limit.as_secs(),
                        self.part_path.display()
                    ));
                }
                Err(e) => break Err(format!("ffmpeg wait error: {e}")),
            }
        }?;

        let err_msg = self
            .stderr_thread
            .take()
            .and_then(|th| th.join().ok())
            .unwrap_or_default();

        if !status.success() {
            let _ = fs::remove_file(&self.part_path);
            return Err(format!("ffmpeg 終了コード {}: {}", status.code().map(|c| c.to_string()).unwrap_or_else(|| "?".into()), err_msg.trim()));
        }

        let _ = fs::remove_file(&self.final_path);
        fs::rename(&self.part_path, &self.final_path).map_err(|e| format!("ファイルリネーム失敗: {e}"))?;
        let sz = fs::metadata(&self.final_path).map(|m| m.len()).unwrap_or(0);
        self.finished = true;
        Ok((self.final_path.clone(), sz))
    }
}

impl Drop for FfmpegRecorder {
    fn drop(&mut self) {
        if let Some(mut w) = self.video_stdin.take() {
            let _ = w.flush();
            drop(w);
        }
        shutdown_audio_pipe(&mut self.audio_tx, &mut self.audio_stop_ev, &mut self.audio_thread);
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = fs::remove_file(&self.part_path);
        }
        if let Some(th) = self.stderr_thread.take() {
            let _ = th.join();
        }
    }
}

/// 外部 ffmpeg 用の 2 秒セグメントリングリプレイバッファ
pub struct FfmpegReplaySegments {
    ffmpeg_exe: PathBuf,
    temp_dir: PathBuf,
    child: Child,
    video_stdin: Option<BufWriter<ChildStdin>>,
    audio_tx: Option<Sender<Vec<u8>>>,
    audio_stop_ev: Option<SendHandle>,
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
        let (mut audio_tx, mut audio_stop_ev, mut audio_thread) = if with_audio {
            match prepare_audio_pipe_writer(&pipe_name) {
                Ok((tx, ev, th)) => (Some(tx), Some(ev), Some(th)),
                Err(e) => {
                    let _ = fs::remove_dir_all(&temp_dir);
                    return Err(format!("ffmpeg replay audio pipe: {e}"));
                }
            }
        } else {
            (None, None, None)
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

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                shutdown_audio_pipe(&mut audio_tx, &mut audio_stop_ev, &mut audio_thread);
                let _ = fs::remove_dir_all(&temp_dir);
                return Err(format!("ffmpeg replay spawn: {e}"));
            }
        };
        let Some(stdin) = child.stdin.take() else {
            shutdown_audio_pipe(&mut audio_tx, &mut audio_stop_ev, &mut audio_thread);
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_dir_all(&temp_dir);
            return Err("ffmpeg replay stdin".into());
        };
        Ok(FfmpegReplaySegments {
            ffmpeg_exe: ffmpeg_exe.to_path_buf(),
            temp_dir,
            child,
            video_stdin: Some(BufWriter::with_capacity(1024 * 1024, stdin)),
            audio_tx,
            audio_stop_ev,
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
        let copy_dir = std::env::temp_dir().join(format!(
            "dfp_rec_snap_{}_{}",
            std::process::id(),
            PIPE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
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
        shutdown_audio_pipe(&mut self.audio_tx, &mut self.audio_stop_ev, &mut self.audio_thread);
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.temp_dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipe_name(tag: &str) -> String {
        format!(r"\\.\pipe\rec_aud_test_{tag}_{}_{}", std::process::id(), PIPE_SEQ.fetch_add(1, Ordering::Relaxed))
    }

    #[test]
    fn queued_audio_reaches_a_slow_reader() {
        let name = pipe_name("slow");
        let (tx, ev, th) = prepare_audio_pipe_writer(&name).unwrap();
        for _ in 0..8 {
            tx.send(vec![7u8; 100_000]).unwrap();
        }
        let (mut tx, mut ev, mut th) = (Some(tx), Some(ev), Some(th));
        // つながるのも読むのも遅い相手
        let reader = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            let mut f = fs::File::open(&name).unwrap();
            let mut buf = vec![0u8; 32 * 1024];
            let mut total = 0usize;
            while let Ok(n) = f.read(&mut buf) {
                if n == 0 {
                    break;
                }
                total += n;
                std::thread::sleep(Duration::from_millis(2));
            }
            total
        });
        drain_audio_pipe(&mut tx, &th, AUDIO_DRAIN_LIMIT, || true);
        shutdown_audio_pipe(&mut tx, &mut ev, &mut th);
        assert_eq!(reader.join().unwrap(), 800_000);
    }

    #[test]
    fn drain_gives_up_when_reader_is_gone() {
        let (tx, ev, th) = prepare_audio_pipe_writer(&pipe_name("gone")).unwrap();
        tx.send(vec![7u8; 100_000]).unwrap();
        let (mut tx, mut ev, mut th) = (Some(tx), Some(ev), Some(th));
        let t = Instant::now();
        drain_audio_pipe(&mut tx, &th, AUDIO_DRAIN_LIMIT, || false);
        shutdown_audio_pipe(&mut tx, &mut ev, &mut th);
        assert!(t.elapsed() < Duration::from_secs(5));
    }
}

#[cfg(test)]
mod finish_tests {
    #[test]
    fn finish_limit_grows_with_recorded_size() {
        assert_eq!(super::finish_limit(0).as_secs(), 60);
        // 6 GB（長い録画）なら 10 分以上待つ
        assert!(super::finish_limit(6 * 1024 * 1024 * 1024).as_secs() > 600);
    }
}
