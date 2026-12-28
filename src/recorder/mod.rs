pub mod audio_wasapi;
pub mod capability;
pub mod capture_d3d11;
pub mod capture_wgc;
pub mod color_convert;
pub mod config;
pub mod encoder_ffmpeg;
pub mod encoder_mf;
pub mod replay_buffer;

pub use capability::{probe_capabilities, resolve_encoder, EncoderBackend, EncoderCapabilities};
pub use capture_d3d11::UpscalerFrameTap;
pub use config::{build_recording_filename, current_stamp_compact, normalize_even_dims, RecordingConfig};

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::Value;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsWindow};

use audio_wasapi::AudioCapture;
use capture_wgc::WgcWindowCapture;
use color_convert::BgraToNv12Converter;
use encoder_ffmpeg::{FfmpegRecorder, FfmpegReplaySegments};
use encoder_mf::{flush_replay_packets_to_mp4, MfAudioEncoder, MfMp4Muxer, MfVideoEncoder};
use replay_buffer::{EncodedPacket, ReplayBuffer};

#[derive(Clone, Debug, Default)]
pub struct RecorderUiState {
    pub is_recording: bool,
    pub replay_active: bool,
    pub replay_paused: bool,
    pub target_sid: Option<usize>,
    pub elapsed_secs: u32,
    pub limit_secs: Option<u32>,
    pub codec_badge: String,
    pub fps: u32,
    pub replay_buffered_secs: u32,
    pub replay_memory_mb: u32,
    pub dropped_frames: u64,
}

impl RecorderUiState {
    pub fn to_json(&self) -> Value {
        json!({
            "is_recording": self.is_recording,
            "replay_active": self.replay_active,
            "replay_paused": self.replay_paused,
            "target_sid": self.target_sid,
            "elapsed_secs": self.elapsed_secs,
            "limit_secs": self.limit_secs,
            "codec_badge": self.codec_badge,
            "fps": self.fps,
            "replay_buffered_secs": self.replay_buffered_secs,
            "replay_memory_mb": self.replay_memory_mb,
            "dropped_frames": self.dropped_frames,
        })
    }
}

/// 保存の結果など（path・codec・fps・能力の中身はログと今後の表示のために持つ）
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub enum RecorderEvent {
    StatusChanged(RecorderUiState),
    Saved {
        is_replay: bool,
        path: PathBuf,
        filename: String,
        duration_secs: f32,
        size_bytes: u64,
        codec: String,
        fps: u32,
    },
    Notice(String),
    Error(String),
    CapabilitiesUpdated(EncoderCapabilities),
}

#[derive(Clone)]
pub struct CaptureTarget {
    pub sid: Option<usize>,
    pub game_id: String,
    pub hwnd: isize,
    pub target_pid: u32,
    /// Multi-View タイル録画時などのクライアント領域内矩形 (x, y, w, h)
    pub client_sub_rect: Option<(i32, i32, u32, u32)>,
    pub bottom_inset_px: u32,
    pub use_upscaler_tap: bool,
}

enum WorkerCmd {
    StartRecord {
        target: CaptureTarget,
        cfg: RecordingConfig,
    },
    StopRecord,
    StartReplay {
        target: CaptureTarget,
        cfg: RecordingConfig,
    },
    StopReplay {
        clear: bool,
    },
    SaveReplay {
        game_id: String,
        cfg: RecordingConfig,
    },
    SetPaused(bool),
    Shutdown,
}

/// 個別録画（メインの録画機とは別に、ゲームごとに追加した録画機）で録っているゲーム
static SOLO_RECS: Mutex<Vec<(usize, Arc<AtomicBool>)>> = Mutex::new(Vec::new());

/// 個別録画の一覧（ゲームと、その録画の消音の印）を入れ替える
pub fn set_solo_recs(v: Vec<(usize, Arc<AtomicBool>)>) {
    if let Ok(mut g) = SOLO_RECS.lock() {
        *g = v;
    }
}

/// 個別録画の消音を合わせる（消音中のゲームは無音で録る）
pub fn sync_solo_muted(muted: impl Fn(usize) -> bool) {
    if let Ok(g) = SOLO_RECS.lock() {
        for (sid, flag) in g.iter() {
            flag.store(muted(*sid), Ordering::Release);
        }
    }
}

pub fn is_solo_recording(sid: usize) -> bool {
    SOLO_RECS.lock().map(|g| g.iter().any(|(s, _)| *s == sid)).unwrap_or(false)
}

pub fn solo_count() -> usize {
    SOLO_RECS.lock().map(|g| g.len()).unwrap_or(0)
}

pub struct RecordingController {
    app_dir: PathBuf,
    frame_tap: Arc<UpscalerFrameTap>,
    muted_flag: Arc<AtomicBool>,
    cmd_tx: Sender<WorkerCmd>,
    ui_state: Arc<Mutex<RecorderUiState>>,
    caps: Arc<Mutex<EncoderCapabilities>>,
    worker_join: Option<JoinHandle<()>>,
}

impl RecordingController {
    pub fn spawn(
        app_dir: PathBuf,
        frame_tap: Arc<UpscalerFrameTap>,
        initial_muted: bool,
        on_event: impl Fn(RecorderEvent) + Send + Sync + 'static,
    ) -> Self {
        let cb: Arc<dyn Fn(RecorderEvent) + Send + Sync> = Arc::new(on_event);
        let muted_flag = Arc::new(AtomicBool::new(initial_muted));
        let ui_state = Arc::new(Mutex::new(RecorderUiState::default()));
        let caps = Arc::new(Mutex::new(EncoderCapabilities::default()));
        let (cmd_tx, cmd_rx) = mpsc::channel();

        let w_app_dir = app_dir.clone();
        let w_tap = frame_tap.clone();
        let w_muted = muted_flag.clone();
        let w_ui = ui_state.clone();
        let w_caps = caps.clone();
        let w_cb = cb.clone();

        let worker_join = std::thread::spawn(move || {
            run_worker_loop(w_app_dir, w_tap, w_muted, w_ui, w_caps, w_cb, cmd_rx);
        });

        RecordingController {
            app_dir,
            frame_tap,
            muted_flag,
            cmd_tx,
            ui_state,
            caps,
            worker_join: Some(worker_join),
        }
    }

    pub fn probe_async(&self, custom_ffmpeg: Option<String>, on_done: impl Fn(EncoderCapabilities) + Send + Sync + 'static) {
        let dir = self.app_dir.clone();
        let caps_ref = self.caps.clone();
        std::thread::spawn(move || {
            let c = probe_capabilities(&dir, custom_ffmpeg.as_deref());
            if let Ok(mut g) = caps_ref.lock() {
                *g = c.clone();
            }
            on_done(c);
        });
    }

    pub fn capabilities(&self) -> EncoderCapabilities {
        self.caps.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn ui_state(&self) -> RecorderUiState {
        self.ui_state.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn ui_state_arc(&self) -> Arc<Mutex<RecorderUiState>> {
        self.ui_state.clone()
    }

    pub fn caps_arc(&self) -> Arc<Mutex<EncoderCapabilities>> {
        self.caps.clone()
    }

    /// このゲームを録っている最中か（読み直し・休止・移動をしない）。
    /// v1.1.1：個別録画（タイルの ● 録画）と、全画面録画（窓まるごと＝全部のゲーム）も含める
    pub fn is_busy_for_sid(&self, sid: usize) -> bool {
        let st = self.ui_state();
        ((st.is_recording || st.replay_active) && st.target_sid == Some(sid))
            || (st.is_recording && st.target_sid.is_none())
            || is_solo_recording(sid)
    }

    /// true の間、録画ファイルの音は無音になる
    pub fn muted_arc(&self) -> Arc<AtomicBool> {
        self.muted_flag.clone()
    }

    pub fn start_recording(&self, target: CaptureTarget, cfg: RecordingConfig) {
        // エンコーダーを調べている数秒の間も「録画中・対象」を見せる（その間に別のタイルを押しても同じ録画機へ二重に頼まない）。
        // 始められなかったときは worker が状態を戻す
        if let Ok(mut g) = self.ui_state.lock() {
            g.is_recording = true;
            g.target_sid = target.sid;
            g.elapsed_secs = 0;
        }
        let _ = self.cmd_tx.send(WorkerCmd::StartRecord { target, cfg });
    }

    pub fn stop_recording(&self) {
        let _ = self.cmd_tx.send(WorkerCmd::StopRecord);
    }

    pub fn start_replay(&self, target: CaptureTarget, cfg: RecordingConfig) {
        let _ = self.cmd_tx.send(WorkerCmd::StartReplay { target, cfg });
    }

    pub fn stop_replay(&self, clear: bool) {
        let _ = self.cmd_tx.send(WorkerCmd::StopReplay { clear });
    }

    pub fn save_replay(&self, game_id: String, cfg: RecordingConfig) {
        let _ = self.cmd_tx.send(WorkerCmd::SaveReplay { game_id, cfg });
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.cmd_tx.send(WorkerCmd::SetPaused(paused));
    }

    pub fn on_boss_key(&self, clear_replay: bool) {
        self.stop_recording();
        if clear_replay {
            self.stop_replay(true);
        } else {
            self.set_paused(true);
        }
    }

    /// アプリ終了・ゲーム停止時に呼び出し、最大 `timeout` まで MP4 Finalize 完了を待機する
    pub fn stop_and_finalize(&mut self, timeout: Duration) {
        let _ = self.cmd_tx.send(WorkerCmd::Shutdown);
        if let Some(jh) = self.worker_join.take() {
            let start = Instant::now();
            while !jh.is_finished() && start.elapsed() < timeout {
                std::thread::sleep(Duration::from_millis(20));
            }
            if jh.is_finished() {
                let _ = jh.join();
            }
        }
        self.frame_tap.set_active(false, true);
    }
}

impl Drop for RecordingController {
    fn drop(&mut self) {
        self.stop_and_finalize(Duration::from_secs(3));
    }
}

fn free_disk_mb(dir: &Path) -> Option<u64> {
    let probe_path = if dir.exists() {
        dir.to_path_buf()
    } else {
        dir.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("C:\\"))
    };
    let w = HSTRING::from(probe_path.as_os_str());
    let mut avail: u64 = 0;
    unsafe {
        if GetDiskFreeSpaceExW(&w, Some(&mut avail), None, None).is_ok() {
            Some(avail / (1024 * 1024))
        } else {
            None
        }
    }
}

unsafe fn create_d3d11_for_recorder() -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    let mut dev = None;
    let mut ctx = None;
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    if D3D11CreateDevice(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        Default::default(),
        flags,
        Some(&[D3D_FEATURE_LEVEL_11_0]),
        D3D11_SDK_VERSION,
        Some(&mut dev),
        None,
        Some(&mut ctx),
    )
    .is_err()
    {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx),
        )
        .map_err(|e| format!("D3D11CreateDevice: {e}"))?;
    }
    let dev: ID3D11Device = dev.ok_or("D3D11CreateDevice returned null device")?;
    // 録画の変換は表示（超解像 +1）より後回しにして、録画中もゲーム表示を引っかからせない
    if let Ok(d) = windows::core::Interface::cast::<windows::Win32::Graphics::Dxgi::IDXGIDevice>(&dev) {
        let _ = d.SetGPUThreadPriority(-1);
    }
    let ctx = ctx.ok_or("D3D11CreateDevice returned null context")?;
    Ok((dev, ctx))
}

unsafe fn measure_target_size(target: &CaptureTarget) -> (u32, u32) {
    if let Some((_, _, w, h)) = target.client_sub_rect {
        return normalize_even_dims(w, h);
    }
    let mut rc = windows::Win32::Foundation::RECT::default();
    let _ = GetClientRect(HWND(target.hwnd as *mut c_void), &mut rc);
    let w = (rc.right - rc.left).max(64) as u32;
    let h = (rc.bottom - rc.top).max(64) as u32;
    normalize_even_dims(w, h.saturating_sub(target.bottom_inset_px).max(64))
}

enum ActiveBackend {
    Mf {
        video: MfVideoEncoder,
        audio: Option<MfAudioEncoder>,
        normal_muxer: Option<MfMp4Muxer>,
        waiting_keyframe_for_normal: bool,
        normal_base_pts: i64,
        replay: Option<ReplayBuffer>,
    },
    Ffmpeg {
        exe: PathBuf,
        encoder: String,
        normal: Option<FfmpegRecorder>,
        replay: Option<FfmpegReplaySegments>,
        nv12_scratch: Vec<u8>,
    },
}

struct ActiveSession {
    target: CaptureTarget,
    cfg: RecordingConfig,
    backend_info: EncoderBackend,
    width: u32,
    height: u32,
    fps: u32,
    dev: ID3D11Device,
    /// D3D11 の文脈（変換器・取り込みと同じものを持ち続ける）
    _ctx: ID3D11DeviceContext,
    conv: BgraToNv12Converter,
    wgc: Option<WgcWindowCapture>,
    last_src_tex: Option<ID3D11Texture2D>,
    audio_cap: Option<AudioCapture>,
    backend: ActiveBackend,
    t0_qpc: i64,
    qpc_freq: i64,
    next_frame_idx: u64,
    rec_started_at: Option<Instant>,
    rec_game_id: String,
    rec_final_path: Option<PathBuf>,
    replay_active: bool,
    paused: bool,
    dropped_frames: u64,
    /// 開始時点の「GPU 超解像タップで待たずに捨てたフレーム数」（ガードレール2の表示用）
    tap_drop_base: u64,
}

impl ActiveSession {
    unsafe fn start(
        app_dir: &Path,
        caps: &EncoderCapabilities,
        target: CaptureTarget,
        cfg: RecordingConfig,
        for_normal: bool,
        for_replay: bool,
        frame_tap: &UpscalerFrameTap,
        muted_flag: &Arc<AtomicBool>,
        cb: &Arc<dyn Fn(RecorderEvent) + Send + Sync>,
    ) -> Result<Self, String> {
        let mut resolved = resolve_encoder(caps, &cfg.codec, cfg.fallback_to_h264)?;
        if let Some(msg) = &resolved.notice {
            cb(RecorderEvent::Notice(msg.clone()));
        }

        let (dev, ctx) = create_d3d11_for_recorder()?;
        let (width, height) = measure_target_size(&target);
        let fps = cfg.effective_fps();

        let (rec_dir, _) = cfg.resolve_output_dirs(app_dir);
        if let Some(free) = free_disk_mb(&rec_dir) {
            if free < cfg.min_free_disk_mb {
                return Err(format!("保存先ドライブの空き容量が不足しています（残り {free} MB）"));
            }
        }

        let mut conv = BgraToNv12Converter::new(dev.clone(), ctx.clone(), width, height, fps)?;
        conv.mask_sid = target.sid;

        let mut qpc_freq = 1i64;
        let mut t0_qpc = 0i64;
        let _ = QueryPerformanceFrequency(&mut qpc_freq);
        let _ = QueryPerformanceCounter(&mut t0_qpc);

        let mut audio_cap = if cfg.record_audio {
            let prefer_proc = cfg.audio_scope != "system";
            match AudioCapture::start(target.target_pid, prefer_proc, t0_qpc, qpc_freq, muted_flag.clone()) {
                Ok(ac) => {
                    if ac.used_system_fallback && prefer_proc {
                        cb(RecorderEvent::Notice("プロセス別録音非対応環境のためシステム音声で録音します".into()));
                    }
                    Some(ac)
                }
                Err(e) => {
                    cb(RecorderEvent::Notice(format!("音声キャプチャを開始できず無音で録画します: {e}")));
                    None
                }
            }
        } else {
            None
        };

        let stamp = current_stamp_compact();
        let rec_final_path = if for_normal {
            Some(rec_dir.join(build_recording_filename(
                &target.game_id,
                &stamp,
                resolved.backend.codec_tag(),
                fps,
                None,
            )))
        } else {
            None
        };

        let mut backend_opt: Option<ActiveBackend> = None;

        // 経路 1: Media Foundation MFT (HW AV1 / HW H.264 / SW H.264)
        if !matches!(resolved.backend, EncoderBackend::FfmpegAv1 { .. }) {
            let is_av1 = matches!(resolved.backend, EncoderBackend::MfHwAv1);
            let want_hw = matches!(resolved.backend, EncoderBackend::MfHwAv1 | EncoderBackend::MfHwH264);
            let vid_kbps = cfg.compute_video_bitrate_kbps(is_av1);
            let aud_kbps = cfg.compute_audio_bitrate_kbps();

            let mf_res: Result<ActiveBackend, String> = (|| {
                let v_enc = MfVideoEncoder::new(Some(&dev), want_hw, is_av1, width, height, fps, vid_kbps)
                    .or_else(|e| {
                        if !is_av1 && want_hw {
                            resolved.backend = EncoderBackend::MfSwH264;
                            MfVideoEncoder::new(Some(&dev), false, false, width, height, fps, vid_kbps)
                        } else {
                            Err(e)
                        }
                    })?;
                let a_enc = if audio_cap.is_some() {
                    Some(MfAudioEncoder::new(aud_kbps)?)
                } else {
                    None
                };
                let normal_muxer = if let Some(path) = &rec_final_path {
                    Some(MfMp4Muxer::new(
                        path.clone(),
                        v_enc.output_media_type(),
                        a_enc.as_ref().map(|a| a.output_media_type()),
                    )?)
                } else {
                    None
                };
                if normal_muxer.is_some() {
                    v_enc.request_keyframe();
                }
                let replay = if for_replay {
                    Some(ReplayBuffer::new(
                        cfg.replay_buffer.effective_secs(),
                        cfg.replay_buffer.max_memory_mb,
                    ))
                } else {
                    None
                };
                Ok(ActiveBackend::Mf {
                    video: v_enc,
                    audio: a_enc,
                    normal_muxer,
                    waiting_keyframe_for_normal: false,
                    normal_base_pts: 0,
                    replay,
                })
            })();

            match mf_res {
                Ok(b) => backend_opt = Some(b),
                Err(e) => {
                    // AV1 MFT / MP4 ミュークシング失敗時は外部 ffmpeg または H.264 へ自動フォールバック
                    if is_av1 {
                        if let (Some(exe), Some(enc)) = (&caps.ffmpeg_exe, &caps.ffmpeg_av1_encoder) {
                            cb(RecorderEvent::Notice(format!("MF AV1 初期化失敗のため外部 ffmpeg へ切替: {e}")));
                            resolved.backend = EncoderBackend::FfmpegAv1 {
                                exe: exe.clone(),
                                encoder: enc.clone(),
                                is_hw: caps.ffmpeg_av1_is_hw,
                            };
                        } else if cfg.fallback_to_h264 {
                            cb(RecorderEvent::Notice("AV1 録画を初期化できないため H.264 へ自動切替します".into()));
                            resolved.backend = if caps.mf_hw_h264 {
                                EncoderBackend::MfHwH264
                            } else {
                                EncoderBackend::MfSwH264
                            };
                            let h264_kbps = cfg.compute_video_bitrate_kbps(false);
                            let v_enc = MfVideoEncoder::new(
                                Some(&dev),
                                caps.mf_hw_h264,
                                false,
                                width,
                                height,
                                fps,
                                h264_kbps,
                            )?;
                            let a_enc = if audio_cap.is_some() {
                                Some(MfAudioEncoder::new(aud_kbps)?)
                            } else {
                                None
                            };
                            let path_h264 = if for_normal {
                                Some(rec_dir.join(build_recording_filename(&target.game_id, &stamp, "h264", fps, None)))
                            } else {
                                None
                            };
                            let normal_muxer = if let Some(p) = &path_h264 {
                                Some(MfMp4Muxer::new(
                                    p.clone(),
                                    v_enc.output_media_type(),
                                    a_enc.as_ref().map(|a| a.output_media_type()),
                                )?)
                            } else {
                                None
                            };
                            let replay = if for_replay {
                                Some(ReplayBuffer::new(
                                    cfg.replay_buffer.effective_secs(),
                                    cfg.replay_buffer.max_memory_mb,
                                ))
                            } else {
                                None
                            };
                            v_enc.request_keyframe();
                            backend_opt = Some(ActiveBackend::Mf {
                                video: v_enc,
                                audio: a_enc,
                                normal_muxer,
                                waiting_keyframe_for_normal: false,
                                normal_base_pts: 0,
                                replay,
                            });
                        } else {
                            return Err(e);
                        }
                    } else {
                        return Err(e);
                    }
                }
            }
        }

        // 経路 2: 外部 ffmpeg.exe パイプ連携
        let final_path_resolved = if for_normal {
            Some(rec_dir.join(build_recording_filename(
                &target.game_id,
                &stamp,
                resolved.backend.codec_tag(),
                fps,
                None,
            )))
        } else {
            None
        };

        let backend = if let Some(b) = backend_opt {
            b
        } else if let EncoderBackend::FfmpegAv1 { ref exe, ref encoder, .. } = resolved.backend {
            let vid_kbps = cfg.compute_video_bitrate_kbps(true);
            let aud_kbps = cfg.compute_audio_bitrate_kbps();
            let normal = if let Some(p) = &final_path_resolved {
                Some(FfmpegRecorder::spawn(
                    exe,
                    encoder,
                    width,
                    height,
                    fps,
                    vid_kbps,
                    aud_kbps,
                    audio_cap.is_some(),
                    p.clone(),
                )?)
            } else {
                None
            };
            let replay = if for_replay {
                Some(FfmpegReplaySegments::spawn(
                    exe,
                    encoder,
                    width,
                    height,
                    fps,
                    vid_kbps,
                    aud_kbps,
                    audio_cap.is_some(),
                    cfg.replay_buffer.effective_secs(),
                    cfg.replay_buffer.max_memory_mb,
                )?)
            } else {
                None
            };
            ActiveBackend::Ffmpeg {
                exe: exe.clone(),
                encoder: encoder.clone(),
                normal,
                replay,
                nv12_scratch: Vec::with_capacity((width as usize) * (height as usize) * 3 / 2),
            }
        } else {
            if let Some(mut ac) = audio_cap.take() {
                ac.stop();
            }
            return Err("エンコーダーバックエンドの初期化に失敗しました".into());
        };

        frame_tap.set_active(target.use_upscaler_tap, cfg.capture_upscaled);
        let wgc = match WgcWindowCapture::new(HWND(target.hwnd as *mut c_void), dev.clone(), ctx.clone()) {
            Ok(w) => Some(w),
            Err(e) => {
                if !target.use_upscaler_tap {
                    if let Some(mut ac) = audio_cap.take() {
                        ac.stop();
                    }
                    frame_tap.set_active(false, true);
                    return Err(e);
                }
                None
            }
        };

        Ok(ActiveSession {
            target: target.clone(),
            cfg,
            backend_info: resolved.backend,
            width,
            height,
            fps,
            dev,
            _ctx: ctx,
            conv,
            wgc,
            last_src_tex: None,
            audio_cap,
            backend,
            t0_qpc,
            qpc_freq,
            next_frame_idx: 0,
            rec_started_at: if for_normal { Some(Instant::now()) } else { None },
            rec_game_id: target.game_id,
            rec_final_path: final_path_resolved,
            replay_active: for_replay,
            paused: false,
            dropped_frames: 0,
            tap_drop_base: frame_tap.dropped_frames(),
        })
    }

    unsafe fn step_frame(&mut self, frame_tap: &UpscalerFrameTap) -> Result<(), String> {
        self.dropped_frames = frame_tap.dropped_frames().saturating_sub(self.tap_drop_base);
        if self.paused {
            // ポーズ中は音声受信だけ空読みして破棄し、キュー肥大化を防ぐ
            if let Some(ac) = &self.audio_cap {
                while ac.rx.try_recv().is_ok() {}
            }
            return Ok(());
        }

        // 1) 映像ソース取得（GPU 超解像タップ優先、OFF 時は WGC）
        let mut acquired: Option<ID3D11Texture2D> = None;
        if self.target.use_upscaler_tap && frame_tap.is_active() {
            if let Some((tex, _, _, _)) = frame_tap.acquire_latest(&self.dev) {
                acquired = Some(tex);
            }
        }
        if acquired.is_none() {
            if let Some(wgc) = &mut self.wgc {
                if let Ok(Some((tex, _, _, _is_iconic))) = wgc.acquire_cropped(
                    self.target.client_sub_rect,
                    self.target.bottom_inset_px,
                ) {
                    acquired = Some(tex);
                }
            }
        }
        if let Some(tex) = acquired {
            self.last_src_tex = Some(tex);
        }
        let Some(src_tex) = self.last_src_tex.clone() else {
            self.next_frame_idx += 1;
            return Ok(());
        };

        // 2) BGRA -> NV12 (D3D11 VideoProcessor / HLSL Compute Shader)
        // プライバシーマスクがあるときはシェーダー経由（モザイクを掛けられる経路）で変換する。
        // シェーダーが使えない環境では、隠せないまま録らないよう録画を止める
        let nv12_tex = if crate::features::privacy::recording_masks(self.target.sid).is_empty() {
            self.conv.convert(&src_tex)?
        } else {
            self.conv
                .convert_via_cs_only(&src_tex)
                .map_err(|e| format!("プライバシーマスクを掛けられないため録画を止めました: {e}"))?
        };
        let frame_dur_100ns = 10_000_000i64 / (self.fps as i64);
        let pts_100ns = (self.next_frame_idx as i64) * frame_dur_100ns;
        self.next_frame_idx += 1;

        let mut nv12_cpu: Vec<u8> = Vec::new();
        match &mut self.backend {
            ActiveBackend::Mf {
                video,
                audio,
                normal_muxer,
                waiting_keyframe_for_normal,
                normal_base_pts,
                replay,
            } => {
                let mut packets: Vec<EncodedPacket> = Vec::with_capacity(8);
                if video.uses_d3d_zero_copy() && !self.conv.last_frame_is_indirect_cs() {
                    video.encode_d3d(&nv12_tex, pts_100ns, &mut packets)?;
                } else {
                    self.conv.readback_nv12_bytes(&nv12_tex, &mut nv12_cpu)?;
                    video.encode_nv12_bytes(&nv12_cpu, pts_100ns, &mut packets)?;
                }
                if let (Some(ac), Some(aenc)) = (&self.audio_cap, audio.as_mut()) {
                    while let Ok(chunk) = ac.rx.try_recv() {
                        let _ = aenc.push_pcm(&chunk.pcm_s16le, chunk.pts_100ns, &mut packets);
                    }
                }
                for pkt in packets {
                    if let Some(mux) = normal_muxer.as_ref() {
                        if *waiting_keyframe_for_normal {
                            if pkt.is_video && pkt.is_keyframe {
                                *waiting_keyframe_for_normal = false;
                                *normal_base_pts = pkt.pts_100ns;
                                let _ = mux.write_packet(&pkt, *normal_base_pts);
                            }
                        } else if pkt.pts_100ns >= *normal_base_pts {
                            let _ = mux.write_packet(&pkt, *normal_base_pts);
                        }
                    }
                    if let Some(rb) = replay.as_mut() {
                        rb.push(pkt);
                    }
                }
            }
            ActiveBackend::Ffmpeg {
                normal,
                replay,
                nv12_scratch,
                ..
            } => {
                self.conv.readback_nv12_bytes(&nv12_tex, nv12_scratch)?;
                if let Some(nr) = normal.as_mut() {
                    nr.write_video_nv12(nv12_scratch)?;
                }
                if let Some(rep) = replay.as_mut() {
                    rep.write_video_nv12(nv12_scratch)?;
                }
                if let Some(ac) = &self.audio_cap {
                    while let Ok(chunk) = ac.rx.try_recv() {
                        if let Some(nr) = normal.as_mut() {
                            nr.write_audio_pcm(&chunk.pcm_s16le);
                        }
                        if let Some(rep) = replay.as_mut() {
                            rep.write_audio_pcm(&chunk.pcm_s16le);
                        }
                    }
                }
                let _ = &mut nv12_cpu;
            }
        }
        Ok(())
    }

    /// 既存リプレイ待機セッション上で通常録画を共有エンコーダーのまま開始する
    unsafe fn attach_normal_recording(
        &mut self,
        app_dir: &Path,
        game_id: &str,
        cfg: &RecordingConfig,
    ) -> Result<(), String> {
        let (rec_dir, _) = cfg.resolve_output_dirs(app_dir);
        let stamp = current_stamp_compact();
        let path = rec_dir.join(build_recording_filename(
            game_id,
            &stamp,
            self.backend_info.codec_tag(),
            self.fps,
            None,
        ));
        match &mut self.backend {
            ActiveBackend::Mf {
                video,
                audio,
                normal_muxer,
                waiting_keyframe_for_normal,
                ..
            } => {
                let mux = MfMp4Muxer::new(
                    path.clone(),
                    video.output_media_type(),
                    audio.as_ref().map(|a| a.output_media_type()),
                )?;
                video.request_keyframe();
                *normal_muxer = Some(mux);
                *waiting_keyframe_for_normal = true;
            }
            ActiveBackend::Ffmpeg {
                exe,
                encoder,
                normal,
                ..
            } => {
                let nr = FfmpegRecorder::spawn(
                    exe,
                    encoder,
                    self.width,
                    self.height,
                    self.fps,
                    cfg.compute_video_bitrate_kbps(true),
                    cfg.compute_audio_bitrate_kbps(),
                    self.audio_cap.is_some(),
                    path.clone(),
                )?;
                *normal = Some(nr);
            }
        }
        self.rec_started_at = Some(Instant::now());
        self.rec_game_id = game_id.to_string();
        self.rec_final_path = Some(path);
        self.cfg.duration_mode = cfg.duration_mode.clone();
        self.cfg.custom_duration_sec = cfg.custom_duration_sec;
        Ok(())
    }

    unsafe fn detach_and_save_normal(&mut self, cb: &Arc<dyn Fn(RecorderEvent) + Send + Sync>) {
        let dur_secs = self
            .rec_started_at
            .take()
            .map(|t| t.elapsed().as_secs_f32())
            .unwrap_or(0.0);
        let _final_path = self.rec_final_path.take();
        let codec_tag = self.backend_info.codec_tag().to_string();
        let fps = self.fps;
        let draining_whole_session = !self.replay_active;

        match &mut self.backend {
            ActiveBackend::Mf {
                video,
                audio,
                normal_muxer,
                normal_base_pts,
                ..
            } => {
                if draining_whole_session {
                    let mut tail = Vec::new();
                    let _ = video.drain(&mut tail);
                    if let Some(a) = audio.as_mut() {
                        let _ = a.drain(&mut tail);
                    }
                    if let Some(mux) = normal_muxer.as_ref() {
                        for p in tail {
                            if p.pts_100ns >= *normal_base_pts {
                                let _ = mux.write_packet(&p, *normal_base_pts);
                            }
                        }
                    }
                }
                if let Some(mux) = normal_muxer.take() {
                    match mux.finalize() {
                        Ok((p, sz)) => {
                            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("recording.mp4").to_string();
                            cb(RecorderEvent::Saved {
                                is_replay: false,
                                path: p,
                                filename: fname,
                                duration_secs: dur_secs,
                                size_bytes: sz,
                                codec: codec_tag,
                                fps,
                            });
                        }
                        Err(e) => cb(RecorderEvent::Error(format!("録画保存エラー: {e}"))),
                    }
                }
            }
            ActiveBackend::Ffmpeg { normal, .. } => {
                if let Some(nr) = normal.take() {
                    match nr.finish() {
                        Ok((p, sz)) => {
                            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("recording.mp4").to_string();
                            cb(RecorderEvent::Saved {
                                is_replay: false,
                                path: p,
                                filename: fname,
                                duration_secs: dur_secs,
                                size_bytes: sz,
                                codec: codec_tag,
                                fps,
                            });
                        }
                        Err(e) => cb(RecorderEvent::Error(format!("ffmpeg 録画保存エラー: {e}"))),
                    }
                }
            }
        }
    }

    unsafe fn attach_replay(&mut self, cfg: &RecordingConfig) -> Result<(), String> {
        match &mut self.backend {
            ActiveBackend::Mf { replay, .. } => {
                if replay.is_none() {
                    *replay = Some(ReplayBuffer::new(
                        cfg.replay_buffer.effective_secs(),
                        cfg.replay_buffer.max_memory_mb,
                    ));
                }
            }
            ActiveBackend::Ffmpeg { exe, encoder, replay, .. } => {
                if replay.is_none() {
                    *replay = Some(FfmpegReplaySegments::spawn(
                        exe,
                        encoder,
                        self.width,
                        self.height,
                        self.fps,
                        cfg.compute_video_bitrate_kbps(true),
                        cfg.compute_audio_bitrate_kbps(),
                        self.audio_cap.is_some(),
                        cfg.replay_buffer.effective_secs(),
                        cfg.replay_buffer.max_memory_mb,
                    )?);
                }
            }
        }
        self.replay_active = true;
        Ok(())
    }

    fn detach_replay(&mut self, clear: bool) {
        self.replay_active = false;
        match &mut self.backend {
            ActiveBackend::Mf { replay, .. } => {
                if clear {
                    if let Some(mut rb) = replay.take() {
                        rb.clear();
                    }
                } else {
                    *replay = None;
                }
            }
            ActiveBackend::Ffmpeg { replay, .. } => {
                if clear {
                    if let Some(r) = replay.as_ref() {
                        r.clear_segments();
                    }
                }
                *replay = None;
            }
        }
    }

    /// 設計書 4.5: リプレイ記録本体を止めずにスナップショットを別スレッドへ渡して MP4 保存
    unsafe fn spawn_save_replay(
        &self,
        app_dir: &Path,
        game_id: &str,
        cfg: &RecordingConfig,
        cb: Arc<dyn Fn(RecorderEvent) + Send + Sync>,
    ) {
        let (_, replay_dir) = cfg.resolve_output_dirs(app_dir);
        let stamp = current_stamp_compact();
        let target_secs = cfg.replay_buffer.effective_secs();
        let codec_tag = self.backend_info.codec_tag().to_string();
        let fps = self.fps;
        let final_path = replay_dir.join(build_recording_filename(
            game_id,
            &stamp,
            &codec_tag,
            fps,
            Some(target_secs),
        ));

        match &self.backend {
            ActiveBackend::Mf { video, audio, replay, .. } => {
                let Some(rb) = replay.as_ref() else {
                    cb(RecorderEvent::Notice("リプレイバッファが起動していません".into()));
                    return;
                };
                let Some(snap) = rb.snapshot_for_save(target_secs) else {
                    cb(RecorderEvent::Notice("リプレイバッファに保存可能な映像がまだ蓄積されていません".into()));
                    return;
                };
                // 別スレッドから安全に渡せるよう IMFMediaType の生ポインタを AddRef 相当の Clone で扱うため、
                // ここではバイトシリアライズ相当の MFTEncoder out_type の複製ではなく、スレッドへ Send ラッパーで渡す
                let vtype = SendMediaType(video.output_media_type().clone());
                let atype = audio.as_ref().map(|a| SendMediaType(a.output_media_type().clone()));
                std::thread::spawn(move || unsafe {
                    let _ = RoInitialize(RO_INIT_MULTITHREADED);
                    let vt = vtype;
                    let at = atype;
                    let res = flush_replay_packets_to_mp4(
                        final_path,
                        &vt.0,
                        at.as_ref().map(|x| &x.0),
                        &snap.packets,
                        snap.base_pts_100ns,
                    );
                    match res {
                        Ok((p, sz)) => {
                            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("replay.mp4").to_string();
                            cb(RecorderEvent::Saved {
                                is_replay: true,
                                path: p,
                                filename: fname,
                                duration_secs: snap.duration_secs,
                                size_bytes: sz,
                                codec: codec_tag,
                                fps,
                            });
                        }
                        Err(e) => cb(RecorderEvent::Error(format!("リプレイ保存失敗: {e}"))),
                    }
                    RoUninitialize();
                });
            }
            ActiveBackend::Ffmpeg { replay, .. } => {
                let Some(rep) = replay.as_ref() else {
                    cb(RecorderEvent::Notice("リプレイバッファが起動していません".into()));
                    return;
                };
                let Some((exe, segs, secs)) = rep.snapshot_segments(target_secs) else {
                    cb(RecorderEvent::Notice("リプレイバッファのセグメントがまだ確定していません（2 秒以上待機）".into()));
                    return;
                };
                std::thread::spawn(move || {
                    match FfmpegReplaySegments::flush_snapshot(&exe, segs, &final_path) {
                        Ok(sz) => {
                            let fname = final_path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("replay.mp4")
                                .to_string();
                            cb(RecorderEvent::Saved {
                                is_replay: true,
                                path: final_path,
                                filename: fname,
                                duration_secs: secs,
                                size_bytes: sz,
                                codec: codec_tag,
                                fps,
                            });
                        }
                        Err(e) => cb(RecorderEvent::Error(format!("ffmpeg リプレイ保存失敗: {e}"))),
                    }
                });
            }
        }
    }

    fn build_ui_state(&self) -> RecorderUiState {
        let (replay_buffered_secs, replay_memory_mb) = match &self.backend {
            ActiveBackend::Mf { replay: Some(rb), .. } => {
                let st = rb.stats();
                (st.buffered_secs.round() as u32, (st.memory_bytes / (1024 * 1024)) as u32)
            }
            ActiveBackend::Ffmpeg { replay: Some(rep), .. } => {
                let (s, b) = rep.stats();
                (s.round() as u32, (b / (1024 * 1024)) as u32)
            }
            _ => (0, 0),
        };
        RecorderUiState {
            is_recording: self.rec_started_at.is_some(),
            replay_active: self.replay_active,
            replay_paused: self.paused,
            target_sid: self.target.sid,
            elapsed_secs: self.rec_started_at.map(|t| t.elapsed().as_secs() as u32).unwrap_or(0),
            limit_secs: self.cfg.effective_duration_secs(),
            codec_badge: self.backend_info.badge_label().to_string(),
            fps: self.fps,
            replay_buffered_secs,
            replay_memory_mb,
            dropped_frames: self.dropped_frames,
        }
    }

    fn shutdown(&mut self, frame_tap: &UpscalerFrameTap) {
        if let Some(mut w) = self.wgc.take() {
            w.close();
        }
        if let Some(mut ac) = self.audio_cap.take() {
            ac.stop();
        }
        frame_tap.set_active(false, true);
    }
}

struct SendMediaType(windows::Win32::Media::MediaFoundation::IMFMediaType);
unsafe impl Send for SendMediaType {}

fn sleep_until_qpc(timer: Option<HANDLE>, target_qpc: i64, qpc_freq: i64) {
    unsafe {
        let mut now_qpc = 0i64;
        let _ = QueryPerformanceCounter(&mut now_qpc);
        let rem_qpc = target_qpc - now_qpc;
        if rem_qpc <= 0 {
            return;
        }
        let rem_100ns = ((rem_qpc as i128 * 10_000_000) / qpc_freq.max(1) as i128) as i64;
        if rem_100ns <= 2_000 {
            return;
        }
        if let Some(h) = timer {
            let ticks = -rem_100ns;
            if SetWaitableTimer(h, &ticks, 0, None, None, false).is_ok() {
                let _ = WaitForSingleObject(h, 50);
                return;
            }
        }
        std::thread::sleep(Duration::from_millis((rem_100ns / 10_000).clamp(1, 25) as u64));
    }
}

fn run_worker_loop(
    app_dir: PathBuf,
    frame_tap: Arc<UpscalerFrameTap>,
    muted_flag: Arc<AtomicBool>,
    ui_state: Arc<Mutex<RecorderUiState>>,
    caps_arc: Arc<Mutex<EncoderCapabilities>>,
    cb: Arc<dyn Fn(RecorderEvent) + Send + Sync>,
    cmd_rx: Receiver<WorkerCmd>,
) {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
        let initial_caps = probe_capabilities(&app_dir, None);
        if let Ok(mut g) = caps_arc.lock() {
            *g = initial_caps.clone();
        }
        cb(RecorderEvent::CapabilitiesUpdated(initial_caps.clone()));

        let hi_timer: Option<HANDLE> = CreateWaitableTimerExW(
            None,
            PCWSTR::null(),
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            0x1F0003,
        )
        .ok();

        let mut session: Option<ActiveSession> = None;
        let mut last_ui_push = Instant::now();
        let mut last_disk_check = Instant::now();

        let publish_state = |sess: &Option<ActiveSession>| {
            let st = sess.as_ref().map(|s| s.build_ui_state()).unwrap_or_default();
            if let Ok(mut g) = ui_state.lock() {
                *g = st.clone();
            }
            cb(RecorderEvent::StatusChanged(st));
        };

        'main_loop: loop {
            let cmd_opt = if session.is_some() {
                cmd_rx.try_recv().ok()
            } else {
                cmd_rx.recv().ok()
            };

            if let Some(cmd) = cmd_opt {
                match cmd {
                    WorkerCmd::Shutdown => {
                        if let Some(mut s) = session.take() {
                            if s.rec_started_at.is_some() {
                                s.detach_and_save_normal(&cb);
                            }
                            s.shutdown(&frame_tap);
                        }
                        publish_state(&session);
                        break 'main_loop;
                    }
                    WorkerCmd::StartRecord { target, cfg } => {
                        let caps = probe_capabilities(&app_dir, cfg.ffmpeg_path.as_deref());
                        if let Ok(mut g) = caps_arc.lock() {
                            *g = caps.clone();
                        }
                        if let Some(s) = session.as_mut() {
                            if s.rec_started_at.is_some() {
                                continue;
                            }
                            if s.target.hwnd == target.hwnd
                                && s.target.sid == target.sid
                                && s.fps == cfg.effective_fps()
                            {
                                if let Err(e) = s.attach_normal_recording(&app_dir, &target.game_id, &cfg) {
                                    cb(RecorderEvent::Error(format!("録画開始エラー: {e}")));
                                }
                            } else {
                                cb(RecorderEvent::Notice("リプレイ待機中のため同一ゲームでのみ録画を同時起動できます（まずリプレイ停止してください）".into()));
                            }
                        } else {
                            match ActiveSession::start(
                                &app_dir,
                                &caps,
                                target,
                                cfg,
                                true,
                                false,
                                &frame_tap,
                                &muted_flag,
                                &cb,
                            ) {
                                Ok(s) => session = Some(s),
                                Err(e) => cb(RecorderEvent::Error(format!("録画を開始できませんでした: {e}"))),
                            }
                        }
                        publish_state(&session);
                    }
                    WorkerCmd::StopRecord => {
                        if let Some(mut s) = session.take() {
                            if s.rec_started_at.is_some() {
                                s.detach_and_save_normal(&cb);
                            }
                            if s.replay_active {
                                session = Some(s);
                            } else {
                                s.shutdown(&frame_tap);
                            }
                            publish_state(&session);
                        }
                    }
                    WorkerCmd::StartReplay { target, cfg } => {
                        let caps = probe_capabilities(&app_dir, cfg.ffmpeg_path.as_deref());
                        if let Ok(mut g) = caps_arc.lock() {
                            *g = caps.clone();
                        }
                        if let Some(s) = session.as_mut() {
                            if !s.replay_active {
                                if let Err(e) = s.attach_replay(&cfg) {
                                    cb(RecorderEvent::Error(format!("リプレイ開始エラー: {e}")));
                                }
                            }
                        } else {
                            match ActiveSession::start(
                                &app_dir,
                                &caps,
                                target,
                                cfg,
                                false,
                                true,
                                &frame_tap,
                                &muted_flag,
                                &cb,
                            ) {
                                Ok(s) => session = Some(s),
                                Err(e) => cb(RecorderEvent::Error(format!("リプレイ待機を開始できませんでした: {e}"))),
                            }
                        }
                        publish_state(&session);
                    }
                    WorkerCmd::StopReplay { clear } => {
                        if let Some(mut s) = session.take() {
                            s.detach_replay(clear);
                            if s.rec_started_at.is_some() {
                                session = Some(s);
                            } else {
                                s.shutdown(&frame_tap);
                            }
                            publish_state(&session);
                        }
                    }
                    WorkerCmd::SaveReplay { game_id, cfg } => {
                        if let Some(s) = session.as_ref() {
                            s.spawn_save_replay(&app_dir, &game_id, &cfg, cb.clone());
                        } else {
                            cb(RecorderEvent::Notice("リプレイバッファが待機中ではありません（Ctrl+Shift+F10 で有効化）".into()));
                        }
                    }
                    WorkerCmd::SetPaused(p) => {
                        if let Some(s) = session.as_mut() {
                            if s.paused && !p {
                                let mut now = 0i64;
                                let _ = QueryPerformanceCounter(&mut now);
                                let elapsed_ticks = (now - s.t0_qpc).max(0) as i128;
                                let frame_ticks = (s.qpc_freq.max(1) as i128) / (s.fps.max(1) as i128);
                                if frame_ticks > 0 {
                                    s.next_frame_idx = (elapsed_ticks / frame_ticks) as u64;
                                }
                            }
                            s.paused = p;
                        }
                        publish_state(&session);
                    }
                }
                continue;
            }

            if let Some(s) = session.as_mut() {
                // 定時録画の経過時間チェック
                if let (Some(started), Some(limit_secs)) = (s.rec_started_at, s.cfg.effective_duration_secs()) {
                    if started.elapsed() >= Duration::from_secs(limit_secs as u64) {
                        if let Some(mut owned) = session.take() {
                            owned.detach_and_save_normal(&cb);
                            if owned.replay_active {
                                session = Some(owned);
                            } else {
                                owned.shutdown(&frame_tap);
                            }
                        }
                        publish_state(&session);
                        continue;
                    }
                }

                // 録っている窓が閉じたら、最後の絵を録り続けずに止めて保存する
                if !IsWindow(Some(HWND(s.target.hwnd as *mut c_void))).as_bool() {
                    if let Some(mut owned) = session.take() {
                        if owned.rec_started_at.is_some() {
                            cb(RecorderEvent::Notice("録画していた窓が閉じたので、録画を止めて保存します".into()));
                            owned.detach_and_save_normal(&cb);
                        }
                        owned.detach_replay(true);
                        owned.shutdown(&frame_tap);
                    }
                    publish_state(&session);
                    continue;
                }

                // 5秒ごとに保存先ディスク空き容量を監視
                if last_disk_check.elapsed() >= Duration::from_secs(5) {
                    last_disk_check = Instant::now();
                    let (rec_dir, _) = s.cfg.resolve_output_dirs(&app_dir);
                    if let Some(free) = free_disk_mb(&rec_dir) {
                        if free < s.cfg.min_free_disk_mb {
                            cb(RecorderEvent::Notice(format!(
                                "空き容量不足（残り {free} MB）のため録画を安全停止します"
                            )));
                            if let Some(mut owned) = session.take() {
                                if owned.rec_started_at.is_some() {
                                    owned.detach_and_save_normal(&cb);
                                }
                                owned.detach_replay(true);
                                owned.shutdown(&frame_tap);
                            }
                            publish_state(&session);
                            continue;
                        }
                    }
                }

                if s.paused {
                    let _ = s.step_frame(&frame_tap);
                    std::thread::sleep(Duration::from_millis(50));
                    if last_ui_push.elapsed() >= Duration::from_millis(500) {
                        last_ui_push = Instant::now();
                        publish_state(&session);
                    }
                    continue;
                }

                // CFR ペーシング（次のフレーム時刻まで高精度待機）
                let frame_ticks = (s.qpc_freq as i128) / (s.fps.max(1) as i128);
                let target_qpc = s.t0_qpc + (s.next_frame_idx as i128 * frame_ticks) as i64;
                sleep_until_qpc(hi_timer, target_qpc, s.qpc_freq);

                if let Err(e) = s.step_frame(&frame_tap) {
                    cb(RecorderEvent::Error(format!("録画エンコードエラー: {e}")));
                    if let Some(mut owned) = session.take() {
                        if owned.rec_started_at.is_some() {
                            owned.detach_and_save_normal(&cb);
                        }
                        owned.detach_replay(false);
                        owned.shutdown(&frame_tap);
                    }
                    publish_state(&session);
                    continue;
                }

                if last_ui_push.elapsed() >= Duration::from_millis(500) {
                    last_ui_push = Instant::now();
                    publish_state(&session);
                }
            }
        }

        if let Some(h) = hi_timer {
            let _ = CloseHandle(h);
        }
        RoUninitialize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_av1_mp4_generation_when_installed() {
        let caps = probe_capabilities(Path::new("."), None);
        let (Some(exe), Some(enc)) = (caps.ffmpeg_exe, caps.ffmpeg_av1_encoder) else {
            return;
        };
        let w = 320u32;
        let h = 240u32;
        let fps = 30u32;
        let out = std::env::temp_dir().join(format!("dfp_test_ffmpeg_av1_{}.mp4", std::process::id()));
        let mut rec = FfmpegRecorder::spawn(&exe, &enc, w, h, fps, 1500, 128, false, out.clone())
            .expect("spawn ffmpeg av1");
        let y_len = (w * h) as usize;
        let mut frame = vec![0u8; y_len + y_len / 2];
        frame[y_len..].fill(128);
        for i in 0..30 {
            frame[..y_len].fill(((i * 6 + 30) % 220) as u8);
            rec.write_video_nv12(&frame).expect("write frame");
        }
        let (p, sz) = rec.finish().expect("finish ffmpeg av1");
        assert!(sz > 512);
        assert!(encoder_mf::has_valid_mp4_boxes(&p));
        let _ = std::fs::remove_file(p);
    }
}
