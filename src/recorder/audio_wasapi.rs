use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use windows::core::{implement, Interface, HRESULT};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    eConsole, eRender, ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IAgileObject, IAgileObject_Impl, BLOB,
    CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::Performance::QueryPerformanceCounter;
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, SetEvent,
    WaitForSingleObject,
};
use windows::Win32::System::Variant::VT_BLOB;

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

#[derive(Clone, Debug)]
pub struct AudioChunk {
    pub pts_100ns: i64,
    pub pcm_s16le: Vec<u8>,
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct ActivationHandler {
    event: HANDLE,
}

impl IAgileObject_Impl for ActivationHandler_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationHandler_Impl {
    fn ActivateCompleted(&self, _op: windows::core::Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        unsafe {
            let _ = SetEvent(self.event);
        }
        Ok(())
    }
}

pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    pub rx: Receiver<AudioChunk>,
    pub used_system_fallback: bool,
}

impl AudioCapture {
    pub fn start(
        target_pid: u32,
        prefer_process_loopback: bool,
        t0_qpc: i64,
        qpc_freq: i64,
        muted_flag: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let (init_tx, init_rx) = mpsc::channel::<Result<bool, String>>();

        let stop_bg = stop.clone();
        let join = std::thread::spawn(move || {
            run_audio_thread(
                target_pid,
                prefer_process_loopback,
                t0_qpc,
                qpc_freq,
                muted_flag,
                stop_bg,
                tx,
                init_tx,
            );
        });

        let used_system_fallback = init_rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| "WASAPI 音声初期化タイムアウト".to_string())??;

        Ok(AudioCapture {
            stop,
            join: Some(join),
            rx,
            used_system_fallback,
        })
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn pcm_48k_stereo_s16_fmt() -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM,
        nChannels: CHANNELS,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * (CHANNELS as u32) * 2,
        nBlockAlign: CHANNELS * 2,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

unsafe fn activate_process_loopback(target_pid: u32) -> Result<IAudioClient, String> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        ..Default::default()
    };
    params.Anonymous.ProcessLoopbackParams.TargetProcessId = target_pid;
    params.Anonymous.ProcessLoopbackParams.ProcessLoopbackMode =
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE;

    // VT_BLOB の中身はこの関数のスタック上の params を指すだけ。PROPVARIANT を普通に捨てると
    // windows-rs の Drop が PropVariantClear でその指し先を CoTaskMemFree してしまいヒープが壊れる
    // （v0.6.0〜v0.8 の「録画開始で落ちる」の原因）。ManuallyDrop で解放させない
    let mut pv = std::mem::ManuallyDrop::new(PROPVARIANT::default());
    {
        let inner = &mut *pv.Anonymous.Anonymous;
        inner.vt = VT_BLOB;
        inner.Anonymous.blob = BLOB {
            cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            pBlobData: &mut params as *mut _ as *mut u8,
        };
    }

    let ev = CreateEventW(None, false, false, None).map_err(|e| format!("CreateEventW: {e}"))?;
    let handler: IActivateAudioInterfaceCompletionHandler = ActivationHandler { event: ev }.into();
    let op = ActivateAudioInterfaceAsync(
        VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        &IAudioClient::IID,
        Some(&*pv),
        &handler,
    )
    .map_err(|e| {
        let _ = CloseHandle(ev);
        format!("ActivateAudioInterfaceAsync: {e}")
    })?;

    let wr = WaitForSingleObject(ev, 2000);
    let _ = CloseHandle(ev);
    if wr != WAIT_OBJECT_0 {
        return Err("ActivateAudioInterfaceAsync wait timeout".into());
    }
    let mut hr = HRESULT(0);
    let mut unk = None;
    op.GetActivateResult(&mut hr, &mut unk)
        .map_err(|e| format!("GetActivateResult: {e}"))?;
    hr.ok().map_err(|e| format!("ProcessLoopback hr: {e}"))?;
    let unk = unk.ok_or("ProcessLoopback returned null")?;
    unk.cast::<IAudioClient>()
        .map_err(|e| format!("cast IAudioClient: {e}"))
}

unsafe fn activate_system_loopback() -> Result<IAudioClient, String> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| format!("MMDeviceEnumerator: {e}"))?;
    let dev = enumerator
        .GetDefaultAudioEndpoint(eRender, eConsole)
        .map_err(|e| format!("GetDefaultAudioEndpoint: {e}"))?;
    dev.Activate(CLSCTX_ALL, None)
        .map_err(|e| format!("IMMDevice::Activate: {e}"))
}

#[allow(clippy::too_many_arguments)]
fn run_audio_thread(
    target_pid: u32,
    prefer_process_loopback: bool,
    t0_qpc: i64,
    qpc_freq: i64,
    muted_flag: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    tx: Sender<AudioChunk>,
    init_tx: Sender<Result<bool, String>>,
) {
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let mut task_idx = 0u32;
        let mm_handle = AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut task_idx).ok();

        let mut used_fallback = false;
        let client_res = if prefer_process_loopback && target_pid != 0 {
            match activate_process_loopback(target_pid) {
                Ok(c) => Ok(c),
                Err(_) => {
                    used_fallback = true;
                    activate_system_loopback()
                }
            }
        } else {
            used_fallback = true;
            activate_system_loopback()
        };

        let client = match client_res {
            Ok(c) => c,
            Err(e) => {
                let _ = init_tx.send(Err(e));
                if let Some(h) = mm_handle {
                    let _ = AvRevertMmThreadCharacteristics(h);
                }
                if com_ok {
                    CoUninitialize();
                }
                return;
            }
        };

        let fmt = pcm_48k_stereo_s16_fmt();
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
            | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

        let mut use_native_fmt = false;
        let mut native_channels = 2u16;
        let mut native_rate = SAMPLE_RATE;
        let mut native_bits = 16u16;
        let mut native_float = false;

        if client
            .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 200_000, 0, &fmt, None)
            .is_err()
        {
            // AUTOCONVERTPCM が使えない環境向けにミックスフォーマットで初期化を試みる
            if let Ok(mix_ptr) = client.GetMixFormat() {
                let mix = *mix_ptr;
                native_channels = mix.nChannels.max(1);
                native_rate = mix.nSamplesPerSec.max(8000);
                native_bits = mix.wBitsPerSample;
                native_float = mix.wFormatTag == WAVE_FORMAT_IEEE_FLOAT || (mix.wFormatTag == 0xFFFE && mix.wBitsPerSample == 32);
                let init2 = client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    200_000,
                    0,
                    mix_ptr,
                    None,
                );
                windows::Win32::System::Com::CoTaskMemFree(Some(mix_ptr as *const _));
                if let Err(e) = init2 {
                    let _ = init_tx.send(Err(format!("IAudioClient::Initialize: {e}")));
                    if let Some(h) = mm_handle {
                        let _ = AvRevertMmThreadCharacteristics(h);
                    }
                    if com_ok {
                        CoUninitialize();
                    }
                    return;
                }
                use_native_fmt = true;
            } else {
                let _ = init_tx.send(Err("IAudioClient::Initialize failed".into()));
                if let Some(h) = mm_handle {
                    let _ = AvRevertMmThreadCharacteristics(h);
                }
                if com_ok {
                    CoUninitialize();
                }
                return;
            }
        }

        let Ok(sample_ev) = CreateEventW(None, false, false, None) else {
            let _ = init_tx.send(Err("WASAPI sample event failed".into()));
            if let Some(h) = mm_handle {
                let _ = AvRevertMmThreadCharacteristics(h);
            }
            if com_ok {
                CoUninitialize();
            }
            return;
        };
        if client.SetEventHandle(sample_ev).is_err() {
            let _ = CloseHandle(sample_ev);
            let _ = init_tx.send(Err("SetEventHandle failed".into()));
            if let Some(h) = mm_handle {
                let _ = AvRevertMmThreadCharacteristics(h);
            }
            if com_ok {
                CoUninitialize();
            }
            return;
        }
        let Ok(cap_client) = client.GetService::<IAudioCaptureClient>() else {
            let _ = CloseHandle(sample_ev);
            let _ = init_tx.send(Err("GetService IAudioCaptureClient failed".into()));
            if let Some(h) = mm_handle {
                let _ = AvRevertMmThreadCharacteristics(h);
            }
            if com_ok {
                CoUninitialize();
            }
            return;
        };
        if let Err(e) = client.Start() {
            let _ = CloseHandle(sample_ev);
            let _ = init_tx.send(Err(format!("IAudioClient::Start: {e}")));
            if let Some(h) = mm_handle {
                let _ = AvRevertMmThreadCharacteristics(h);
            }
            if com_ok {
                CoUninitialize();
            }
            return;
        }

        let _ = init_tx.send(Ok(used_fallback));

        // ギャップレス A/V 同期カーソル（100ns単位で経過に追従し、無音時はゼロ埋め PCM を補完）
        let mut emitted_samples: u64 = 0;

        while !stop.load(Ordering::Acquire) {
            let _ = WaitForSingleObject(sample_ev, 20);
            if stop.load(Ordering::Acquire) {
                break;
            }

            let mut now_qpc = 0i64;
            let _ = QueryPerformanceCounter(&mut now_qpc);
            let elapsed_100ns = (((now_qpc - t0_qpc).max(0) as i128 * 10_000_000) / (qpc_freq.max(1) as i128)) as i64;
            let mut got_packet = false;

            while let Ok(pkt_frames) = cap_client.GetNextPacketSize() {
                if pkt_frames == 0 {
                    break;
                }
                let mut data_ptr = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut buf_flags = 0u32;
                if cap_client
                    .GetBuffer(&mut data_ptr, &mut num_frames, &mut buf_flags, None, None)
                    .is_err()
                {
                    break;
                }
                if num_frames > 0 {
                    got_packet = true;
                    let is_silent = muted_flag.load(Ordering::Relaxed)
                        || (buf_flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0
                        || data_ptr.is_null();

                    let pcm_s16le = if is_silent {
                        let out_frames = if use_native_fmt {
                            ((num_frames as u64 * SAMPLE_RATE as u64) / native_rate.max(1) as u64).max(1) as usize
                        } else {
                            num_frames as usize
                        };
                        vec![0u8; out_frames * 4]
                    } else if !use_native_fmt {
                        let byte_len = (num_frames as usize) * 4;
                        std::slice::from_raw_parts(data_ptr as *const u8, byte_len).to_vec()
                    } else {
                        convert_native_to_48k_s16(
                            data_ptr as *const u8,
                            num_frames as usize,
                            native_channels as usize,
                            native_rate,
                            native_bits,
                            native_float,
                        )
                    };

                    let out_frames = (pcm_s16le.len() / 4) as u64;
                    let pts_100ns = ((emitted_samples as i128 * 10_000_000) / (SAMPLE_RATE as i128)) as i64;
                    emitted_samples += out_frames;
                    let _ = tx.send(AudioChunk { pts_100ns, pcm_s16le });
                }
                let _ = cap_client.ReleaseBuffer(num_frames);
            }

            // 無音期間中にクロックより遅れている場合はゼロ埋め PCM でギャップを埋める
            let emitted_100ns = ((emitted_samples as i128 * 10_000_000) / (SAMPLE_RATE as i128)) as i64;
            if !got_packet && elapsed_100ns - emitted_100ns >= 200_000 {
                let target_samples = ((elapsed_100ns as i128 * SAMPLE_RATE as i128) / 10_000_000) as u64;
                let missing = target_samples.saturating_sub(emitted_samples).min(SAMPLE_RATE as u64 / 5);
                if missing > 0 {
                    let pts_100ns = ((emitted_samples as i128 * 10_000_000) / (SAMPLE_RATE as i128)) as i64;
                    emitted_samples += missing;
                    let _ = tx.send(AudioChunk {
                        pts_100ns,
                        pcm_s16le: vec![0u8; (missing as usize) * 4],
                    });
                }
            }
        }

        let _ = client.Stop();
        let _ = CloseHandle(sample_ev);
        if let Some(h) = mm_handle {
            let _ = AvRevertMmThreadCharacteristics(h);
        }
        if com_ok {
            CoUninitialize();
        }
    }
}

unsafe fn convert_native_to_48k_s16(
    ptr: *const u8,
    frames: usize,
    channels: usize,
    rate: u32,
    bits: u16,
    is_float: bool,
) -> Vec<u8> {
    let out_frames = ((frames as u64 * SAMPLE_RATE as u64) / rate.max(1) as u64).max(1) as usize;
    let mut out = Vec::with_capacity(out_frames * 4);

    let read_sample = |frame_idx: usize, ch: usize| -> i16 {
        let ch_idx = ch.min(channels - 1);
        if is_float && bits == 32 {
            let fptr = ptr as *const f32;
            let v = *fptr.add(frame_idx * channels + ch_idx);
            (v.clamp(-1.0, 1.0) * 32767.0).round() as i16
        } else if bits == 16 {
            let iptr = ptr as *const i16;
            *iptr.add(frame_idx * channels + ch_idx)
        } else {
            0
        }
    };

    for i in 0..out_frames {
        let src_i = ((i as u64 * frames as u64) / out_frames as u64).min((frames - 1) as u64) as usize;
        let l = read_sample(src_i, 0);
        let r = if channels >= 2 { read_sample(src_i, 1) } else { l };
        out.extend_from_slice(&l.to_le_bytes());
        out.extend_from_slice(&r.to_le_bytes());
    }
    out
}
