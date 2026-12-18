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

struct SafeEvent(HANDLE);
unsafe impl Send for SafeEvent {}
unsafe impl Sync for SafeEvent {}

impl Drop for SafeEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct ActivationHandler {
    event: Arc<SafeEvent>,
}

impl IAgileObject_Impl for ActivationHandler_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationHandler_Impl {
    fn ActivateCompleted(&self, _op: windows::core::Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        unsafe {
            let _ = SetEvent(self.event.0);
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

        let used_system_fallback = match init_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                stop.store(true, Ordering::Release);
                let _ = join.join();
                return Err(e);
            }
            Err(_) => {
                stop.store(true, Ordering::Release);
                return Err("WASAPI 音声初期化タイムアウト".to_string());
            }
        };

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

    let raw_ev = CreateEventW(None, false, false, None).map_err(|e| format!("CreateEventW: {e}"))?;
    let ev = Arc::new(SafeEvent(raw_ev));
    let handler: IActivateAudioInterfaceCompletionHandler = ActivationHandler { event: ev.clone() }.into();
    let op = ActivateAudioInterfaceAsync(
        VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        &IAudioClient::IID,
        Some(&*pv),
        &handler,
    )
    .map_err(|e| format!("ActivateAudioInterfaceAsync: {e}"))?;

    let wr = WaitForSingleObject(ev.0, 2000);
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

/// 開いた録音口（#18：既定の出力先が変わって無効になったら開き直す）
struct Capture {
    client: IAudioClient,
    cap_client: IAudioCaptureClient,
    sample_ev: HANDLE,
    used_fallback: bool,
    use_native_fmt: bool,
    native_channels: u16,
    native_rate: u32,
    native_bits: u16,
    native_float: bool,
}

impl Capture {
    unsafe fn close(self) {
        let _ = self.client.Stop();
        let _ = CloseHandle(self.sample_ev);
    }
}

/// 録音口を開いて始める。失敗したら何も残さない
/// `no_fallback` のときはゲームの音だけを録る口が開けなくても全体の音に切り替えない
/// （開き直しで別のアプリの音が混ざらないように）
unsafe fn open_capture(target_pid: u32, prefer_process_loopback: bool, no_fallback: bool) -> Result<Capture, String> {
    let mut used_fallback = false;
    let client = if prefer_process_loopback && target_pid != 0 {
        match activate_process_loopback(target_pid) {
            Ok(c) => c,
            Err(e) if no_fallback => return Err(e),
            Err(_) => {
                used_fallback = true;
                activate_system_loopback()?
            }
        }
    } else {
        used_fallback = true;
        activate_system_loopback()?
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
        let mix_ptr = client.GetMixFormat().map_err(|_| "IAudioClient::Initialize failed".to_string())?;
        if mix_ptr.is_null() {
            return Err("GetMixFormat returned null".to_string());
        }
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
        init2.map_err(|e| format!("IAudioClient::Initialize: {e}"))?;
        use_native_fmt = true;
    }

    let sample_ev = CreateEventW(None, false, false, None).map_err(|_| "WASAPI sample event failed".to_string())?;
    let started = (|| {
        client.SetEventHandle(sample_ev).map_err(|_| "SetEventHandle failed".to_string())?;
        let cap_client = client
            .GetService::<IAudioCaptureClient>()
            .map_err(|_| "GetService IAudioCaptureClient failed".to_string())?;
        client.Start().map_err(|e| format!("IAudioClient::Start: {e}"))?;
        Ok::<_, String>(cap_client)
    })();
    match started {
        Ok(cap_client) => Ok(Capture {
            client,
            cap_client,
            sample_ev,
            used_fallback,
            use_native_fmt,
            native_channels,
            native_rate,
            native_bits,
            native_float,
        }),
        Err(e) => {
            let _ = CloseHandle(sample_ev);
            Err(e)
        }
    }
}

/// #18：開き直しを試す間隔（無効になってからの回数で伸ばす。上限 2 秒）
fn reopen_backoff_ms(tries: u32) -> u64 {
    (250u64 << tries.min(3)).min(2_000)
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

        let mut cap = match open_capture(target_pid, prefer_process_loopback, false) {
            Ok(c) => Some(c),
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
        let first_fallback = cap.as_ref().map(|c| c.used_fallback).unwrap_or(true);
        let _ = init_tx.send(Ok(first_fallback));
        // 開き直しは最初と同じ録り方で（ゲームの音だけ → ゲームの音だけ、全体 → 全体）
        let reopen_process = prefer_process_loopback && !first_fallback;

        // ギャップレス A/V 同期カーソル（100ns単位で経過に追従し、無音時はゼロ埋め PCM を補完）
        let mut emitted_samples: u64 = 0;
        // #18 / #24：出力先の切り替え（スピーカー → イヤホンなど）で録音口が無効になったら、
        // 無音で埋めながら開き直す（今までは無効のまま最後まで無音になっていた）
        let mut reopen_tries = 0u32;
        let mut next_reopen = std::time::Instant::now();

        while !stop.load(Ordering::Acquire) {
            match cap.as_ref() {
                Some(c) => {
                    let _ = WaitForSingleObject(c.sample_ev, 20);
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
            if stop.load(Ordering::Acquire) {
                break;
            }
            if cap.is_none() && std::time::Instant::now() >= next_reopen {
                match open_capture(target_pid, reopen_process, reopen_process) {
                    Ok(c) => {
                        cap = Some(c);
                        reopen_tries = 0;
                    }
                    Err(_) => {
                        reopen_tries = reopen_tries.saturating_add(1);
                        next_reopen = std::time::Instant::now() + Duration::from_millis(reopen_backoff_ms(reopen_tries));
                    }
                }
            }

            let mut now_qpc = 0i64;
            let _ = QueryPerformanceCounter(&mut now_qpc);
            let elapsed_100ns = (((now_qpc.saturating_sub(t0_qpc)).max(0) as i128 * 10_000_000) / (qpc_freq.max(1) as i128)) as i64;
            let mut got_packet = false;
            let mut lost = false;

            if let Some(c) = cap.as_ref() {
                loop {
                    let pkt_frames = match c.cap_client.GetNextPacketSize() {
                        Ok(n) => n,
                        Err(_) => {
                            // AUDCLNT_E_DEVICE_INVALIDATED など：この録音口はもう使えない
                            lost = true;
                            break;
                        }
                    };
                    if pkt_frames == 0 {
                        break;
                    }
                    let mut data_ptr = std::ptr::null_mut();
                    let mut num_frames = 0u32;
                    let mut buf_flags = 0u32;
                    if c
                        .cap_client
                        .GetBuffer(&mut data_ptr, &mut num_frames, &mut buf_flags, None, None)
                        .is_err()
                    {
                        lost = true;
                        break;
                    }
                    if num_frames > 0 {
                        got_packet = true;
                        let is_silent = muted_flag.load(Ordering::Relaxed)
                            || (buf_flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0
                            || data_ptr.is_null();

                        let pcm_s16le = if is_silent {
                            let out_frames = if c.use_native_fmt {
                                ((num_frames as u64 * SAMPLE_RATE as u64) / c.native_rate.max(1) as u64).max(1) as usize
                            } else {
                                num_frames as usize
                            };
                            vec![0u8; out_frames * 4]
                        } else if !c.use_native_fmt {
                            let byte_len = (num_frames as usize) * 4;
                            std::slice::from_raw_parts(data_ptr as *const u8, byte_len).to_vec()
                        } else {
                            convert_native_to_48k_s16(
                                data_ptr as *const u8,
                                num_frames as usize,
                                c.native_channels as usize,
                                c.native_rate,
                                c.native_bits,
                                c.native_float,
                            )
                        };

                        let out_frames = (pcm_s16le.len() / 4) as u64;
                        let pts_100ns = ((emitted_samples as i128 * 10_000_000) / (SAMPLE_RATE as i128)) as i64;
                        emitted_samples += out_frames;
                        if tx.send(AudioChunk { pts_100ns, pcm_s16le }).is_err() {
                            let _ = c.cap_client.ReleaseBuffer(num_frames);
                            stop.store(true, Ordering::Release);
                            break;
                        }
                    }
                    let _ = c.cap_client.ReleaseBuffer(num_frames);
                }
            }
            if stop.load(Ordering::Acquire) {
                break;
            }
            if lost {
                if let Some(c) = cap.take() {
                    c.close();
                }
                reopen_tries = 0;
                next_reopen = std::time::Instant::now() + Duration::from_millis(reopen_backoff_ms(0));
            }

            // 無音期間中・開き直し中にクロックより遅れている場合はゼロ埋め PCM でギャップを埋める
            let emitted_100ns = ((emitted_samples as i128 * 10_000_000) / (SAMPLE_RATE as i128)) as i64;
            if !got_packet && elapsed_100ns - emitted_100ns >= 200_000 {
                let target_samples = ((elapsed_100ns as i128 * SAMPLE_RATE as i128) / 10_000_000) as u64;
                let missing = target_samples.saturating_sub(emitted_samples).min(SAMPLE_RATE as u64 / 5);
                if missing > 0 {
                    let pts_100ns = ((emitted_samples as i128 * 10_000_000) / (SAMPLE_RATE as i128)) as i64;
                    emitted_samples += missing;
                    if tx
                        .send(AudioChunk {
                            pts_100ns,
                            pcm_s16le: vec![0u8; (missing as usize) * 4],
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }

        if let Some(c) = cap.take() {
            c.close();
        }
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
            let v = std::ptr::read_unaligned(fptr.add(frame_idx * channels + ch_idx));
            (v.clamp(-1.0, 1.0) * 32767.0).round() as i16
        } else if bits == 16 {
            let iptr = ptr as *const i16;
            std::ptr::read_unaligned(iptr.add(frame_idx * channels + ch_idx))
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

#[cfg(test)]
mod tests {
    use super::reopen_backoff_ms;

    #[test]
    fn reopen_backoff_grows_and_caps() {
        assert_eq!(reopen_backoff_ms(0), 250);
        assert_eq!(reopen_backoff_ms(1), 500);
        assert_eq!(reopen_backoff_ms(2), 1_000);
        assert_eq!(reopen_backoff_ms(3), 2_000);
        assert_eq!(reopen_backoff_ms(50), 2_000);
    }
}
