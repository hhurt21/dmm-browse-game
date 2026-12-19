#[allow(unused_imports)]
use crate::ssort::SSort;
use std::fs;
use std::path::PathBuf;

use windows::core::{Interface, GUID, HSTRING};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::{
    ICodecAPI, IMFActivate, IMFAttributes, IMFDXGIDeviceManager, IMFMediaEventGenerator,
    IMFMediaType, IMFSample, IMFSinkWriter, IMFTransform, MFCreateAttributes,
    MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFCreateSinkWriterFromURL, MFStartup, MFTEnumEx, MFAudioFormat_AAC,
    MFAudioFormat_PCM, MFMediaType_Audio, MFMediaType_Video, MFSampleExtension_CleanPoint,
    MFTranscodeContainerType_MPEG4, MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_NV12,
    MFT_CATEGORY_AUDIO_ENCODER, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_ASYNCMFT,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER, MFT_REGISTER_TYPE_INFO,
    MF_E_NO_EVENTS_AVAILABLE, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_EVENT_FLAG_NO_WAIT,
    MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS,
    MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_MPEG2_PROFILE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SINK_WRITER_DISABLE_THROTTLING,
    MF_TRANSCODE_CONTAINERTYPE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
    METransformHaveOutput, METransformNeedInput, CODECAPI_AVEncCommonMeanBitRate,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame,
};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::VARIANT;

use super::replay_buffer::EncodedPacket;

unsafe fn set_attr_pair(attr: &IMFAttributes, guid: &GUID, hi: u32, lo: u32) -> windows::core::Result<()> {
    attr.SetUINT64(guid, ((hi as u64) << 32) | (lo as u64))
}

unsafe fn enum_activates(
    category: GUID,
    major: GUID,
    in_sub: Option<GUID>,
    out_sub: GUID,
    flags: windows::Win32::Media::MediaFoundation::MFT_ENUM_FLAG,
) -> Vec<IMFActivate> {
    let in_info = in_sub.map(|s| MFT_REGISTER_TYPE_INFO { guidMajorType: major, guidSubtype: s });
    let out_info = MFT_REGISTER_TYPE_INFO { guidMajorType: major, guidSubtype: out_sub };
    let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    if MFTEnumEx(
        category,
        flags,
        in_info.as_ref().map(|x| x as *const _),
        Some(&out_info),
        &mut ptr,
        &mut count,
    )
    .is_err()
        || ptr.is_null()
    {
        return Vec::new();
    }
    let slice = std::slice::from_raw_parts_mut(ptr, count as usize);
    let mut out = Vec::with_capacity(count as usize);
    for slot in slice.iter_mut() {
        if let Some(a) = slot.take() {
            out.push(a);
        }
    }
    CoTaskMemFree(Some(ptr as *const _));
    out
}

static MF_STARTUP: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();

pub unsafe fn ensure_mf_started() -> Result<(), String> {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    MF_STARTUP
        .get_or_init(|| MFStartup(MF_VERSION, 0).map_err(|e| format!("MFStartup: {e}")))
        .clone()
}

pub struct MfVideoEncoder {
    mft: IMFTransform,
    _act: Option<IMFActivate>,
    is_async: bool,
    event_gen: Option<IMFMediaEventGenerator>,
    uses_d3d: bool,
    _d3d_mgr: Option<IMFDXGIDeviceManager>,
    out_type: IMFMediaType,
    is_av1: bool,
    width: u32,
    height: u32,
    frame_duration_100ns: i64,
    allocates_output: bool,
    out_buf_size: u32,
    pending_need_input: usize,
    seq_header_injected: bool,
}

impl MfVideoEncoder {
    pub unsafe fn new(
        device: Option<&ID3D11Device>,
        use_hw: bool,
        is_av1: bool,
        width: u32,
        height: u32,
        fps: u32,
        video_kbps: u32,
    ) -> Result<Self, String> {
        ensure_mf_started()?;
        let out_sub = if is_av1 { MFVideoFormat_AV1 } else { MFVideoFormat_H264 };
        let flags = if use_hw {
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
        } else {
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
        };

        let acts = enum_activates(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFMediaType_Video,
            Some(MFVideoFormat_NV12),
            out_sub,
            flags,
        );
        let acts = if acts.is_empty() {
            enum_activates(MFT_CATEGORY_VIDEO_ENCODER, MFMediaType_Video, None, out_sub, flags)
        } else {
            acts
        };

        let mut last_err = String::from("該当する Media Foundation エンコーダーが見つかりません");
        for act in acts {
            let Ok(mft) = act.ActivateObject::<IMFTransform>() else {
                continue;
            };
            match Self::configure_mft(mft, device, use_hw, is_av1, width, height, fps, video_kbps) {
                Ok(mut enc) => {
                    enc._act = Some(act);
                    return Ok(enc);
                }
                Err(e) => {
                    last_err = e;
                    let _ = act.ShutdownObject();
                }
            }
        }
        Err(last_err)
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn configure_mft(
        mft: IMFTransform,
        device: Option<&ID3D11Device>,
        use_hw: bool,
        is_av1: bool,
        width: u32,
        height: u32,
        fps: u32,
        video_kbps: u32,
    ) -> Result<Self, String> {
        let mut is_async = false;
        let mut event_gen = None;
        if let Ok(attrs) = mft.GetAttributes() {
            if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
                attrs
                    .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                    .map_err(|e| format!("MF_TRANSFORM_ASYNC_UNLOCK: {e}"))?;
                is_async = true;
                event_gen = Some(
                    mft.cast::<IMFMediaEventGenerator>()
                        .map_err(|e| format!("IMFMediaEventGenerator: {e}"))?,
                );
            }
        }

        let mut d3d_mgr: Option<IMFDXGIDeviceManager> = None;
        let mut uses_d3d = false;
        if use_hw {
            if let Some(dev) = device {
                let mut token = 0u32;
                let mut mgr = None;
                if MFCreateDXGIDeviceManager(&mut token, &mut mgr).is_ok() {
                    if let Some(m) = mgr {
                        if m.ResetDevice(dev, token).is_ok()
                            && mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, m.as_raw() as usize).is_ok()
                        {
                            uses_d3d = true;
                            d3d_mgr = Some(m);
                        }
                    }
                }
            }
        }

        // ICodecAPI によるビットレート・GOP 設定（サポート外属性は無視して続行）
        if let Ok(codec_api) = mft.cast::<ICodecAPI>() {
            let v_rc = VARIANT::from(0u32); // CBR
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &v_rc);
            let v_br = VARIANT::from(video_kbps.saturating_mul(1000));
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &v_br);
            let v_gop = VARIANT::from(fps * 2);
            let _ = codec_api.SetValue(&CODECAPI_AVEncMPVGOPSize, &v_gop);
        }

        let out_sub = if is_av1 { MFVideoFormat_AV1 } else { MFVideoFormat_H264 };
        let out_type = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType out: {e}"))?;
        let out_attr: IMFAttributes = out_type.cast().map_err(|e| format!("cast out_attr: {e}"))?;
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| format!("out major: {e}"))?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &out_sub).map_err(|e| format!("out sub: {e}"))?;
        set_attr_pair(&out_attr, &MF_MT_FRAME_SIZE, width, height).map_err(|e| format!("out size: {e}"))?;
        set_attr_pair(&out_attr, &MF_MT_FRAME_RATE, fps, 1).map_err(|e| format!("out fps: {e}"))?;
        set_attr_pair(&out_attr, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1).map_err(|e| format!("out par: {e}"))?;
        out_type.SetUINT32(&MF_MT_INTERLACE_MODE, 2).map_err(|e| format!("out interlace: {e}"))?;
        out_type
            .SetUINT32(&MF_MT_AVG_BITRATE, video_kbps.saturating_mul(1000))
            .map_err(|e| format!("out bitrate: {e}"))?;
        if !is_av1 {
            // H.264 High Profile (100) / Main (77)
            let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, 100);
        }
        if mft.SetOutputType(0, &out_type, 0).is_err() {
            if !is_av1 {
                let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, 77);
            }
            mft.SetOutputType(0, &out_type, 0)
                .map_err(|e| format!("SetOutputType: {e}"))?;
        }

        let in_type = Self::build_nv12_input_type(width, height, fps)?;
        if mft.SetInputType(0, &in_type, 0).is_err() {
            // MFT が提示する NV12 入力型をベースにサイズと FPS を合わせて設定
            let mut set_ok = false;
            for idx in 0..8u32 {
                let Ok(cand) = mft.GetInputAvailableType(0, idx) else { break };
                if cand.GetGUID(&MF_MT_SUBTYPE).ok() == Some(MFVideoFormat_NV12) {
                    let Ok(ca) = cand.cast::<IMFAttributes>() else { continue };
                    let _ = set_attr_pair(&ca, &MF_MT_FRAME_SIZE, width, height);
                    let _ = set_attr_pair(&ca, &MF_MT_FRAME_RATE, fps, 1);
                    let _ = set_attr_pair(&ca, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1);
                    let _ = cand.SetUINT32(&MF_MT_INTERLACE_MODE, 2);
                    if mft.SetInputType(0, &cand, 0).is_ok() {
                        set_ok = true;
                        break;
                    }
                }
            }
            if !set_ok {
                mft.SetInputType(0, &in_type, 0)
                    .map_err(|e| format!("SetInputType NV12: {e}"))?;
            }
        }

        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
            .map_err(|e| format!("BEGIN_STREAMING: {e}"))?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
            .map_err(|e| format!("START_OF_STREAM: {e}"))?;

        let stream_info = mft.GetOutputStreamInfo(0).unwrap_or_default();
        // MFT_OUTPUT_STREAM_PROVIDES_SAMPLES (0x100) | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES (0x200)
        let allocates_output = (stream_info.dwFlags & 0x300) == 0;
        let out_buf_size = stream_info.cbSize.max(512 * 1024);

        let cur_out = mft.GetOutputCurrentType(0).unwrap_or(out_type);
        let seq_header_injected = cur_out.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).is_ok();

        Ok(MfVideoEncoder {
            mft,
            _act: None,
            is_async,
            event_gen,
            uses_d3d,
            _d3d_mgr: d3d_mgr,
            out_type: cur_out,
            is_av1,
            width,
            height,
            frame_duration_100ns: (10_000_000i64 / (fps.max(1) as i64)).max(1),
            allocates_output,
            out_buf_size,
            pending_need_input: 0,
            seq_header_injected,
        })
    }

    unsafe fn build_nv12_input_type(width: u32, height: u32, fps: u32) -> Result<IMFMediaType, String> {
        let t = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType in: {e}"))?;
        let a: IMFAttributes = t.cast().map_err(|e| format!("cast in_attr: {e}"))?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| format!("in major: {e}"))?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).map_err(|e| format!("in sub: {e}"))?;
        set_attr_pair(&a, &MF_MT_FRAME_SIZE, width, height).map_err(|e| format!("in size: {e}"))?;
        set_attr_pair(&a, &MF_MT_FRAME_RATE, fps, 1).map_err(|e| format!("in fps: {e}"))?;
        set_attr_pair(&a, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1).map_err(|e| format!("in par: {e}"))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, 2).map_err(|e| format!("in interlace: {e}"))?;
        Ok(t)
    }

    pub fn uses_d3d_zero_copy(&self) -> bool {
        self.uses_d3d
    }

    pub fn output_media_type(&self) -> &IMFMediaType {
        &self.out_type
    }

    pub unsafe fn request_keyframe(&self) {
        if let Ok(codec_api) = self.mft.cast::<ICodecAPI>() {
            let v = VARIANT::from(1u32);
            let _ = codec_api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &v);
        }
    }

    unsafe fn make_input_sample_d3d(&self, tex: &ID3D11Texture2D, pts_100ns: i64) -> Result<IMFSample, String> {
        let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)
            .map_err(|e| format!("MFCreateDXGISurfaceBuffer: {e}"))?;
        let sample = MFCreateSample().map_err(|e| format!("MFCreateSample: {e}"))?;
        sample.AddBuffer(&buf).map_err(|e| format!("AddBuffer: {e}"))?;
        sample.SetSampleTime(pts_100ns).map_err(|e| format!("SetSampleTime: {e}"))?;
        sample
            .SetSampleDuration(self.frame_duration_100ns)
            .map_err(|e| format!("SetSampleDuration: {e}"))?;
        Ok(sample)
    }

    unsafe fn make_input_sample_bytes(&self, nv12_bytes: &[u8], pts_100ns: i64) -> Result<IMFSample, String> {
        let need = (self.width as usize) * (self.height as usize) * 3 / 2;
        if nv12_bytes.len() < need {
            return Err("NV12 バッファサイズ不足".into());
        }
        let buf = MFCreateMemoryBuffer(need as u32).map_err(|e| format!("MFCreateMemoryBuffer: {e}"))?;
        let mut ptr = std::ptr::null_mut();
        buf.Lock(&mut ptr, None, None).map_err(|e| format!("buf Lock: {e}"))?;
        std::ptr::copy_nonoverlapping(nv12_bytes.as_ptr(), ptr, need);
        let _ = buf.Unlock();
        let _ = buf.SetCurrentLength(need as u32);
        let sample = MFCreateSample().map_err(|e| format!("MFCreateSample: {e}"))?;
        sample.AddBuffer(&buf).map_err(|e| format!("AddBuffer: {e}"))?;
        sample.SetSampleTime(pts_100ns).map_err(|e| format!("SetSampleTime: {e}"))?;
        sample
            .SetSampleDuration(self.frame_duration_100ns)
            .map_err(|e| format!("SetSampleDuration: {e}"))?;
        Ok(sample)
    }

    pub unsafe fn encode_d3d(
        &mut self,
        tex: &ID3D11Texture2D,
        pts_100ns: i64,
        out_packets: &mut Vec<EncodedPacket>,
    ) -> Result<(), String> {
        let sample = self.make_input_sample_d3d(tex, pts_100ns)?;
        self.feed_sample(sample, out_packets)
    }

    pub unsafe fn encode_nv12_bytes(
        &mut self,
        nv12_bytes: &[u8],
        pts_100ns: i64,
        out_packets: &mut Vec<EncodedPacket>,
    ) -> Result<(), String> {
        let sample = self.make_input_sample_bytes(nv12_bytes, pts_100ns)?;
        self.feed_sample(sample, out_packets)
    }

    unsafe fn feed_sample(&mut self, sample: IMFSample, out_packets: &mut Vec<EncodedPacket>) -> Result<(), String> {
        if self.is_async {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while self.pending_need_input == 0 {
                if std::time::Instant::now() >= deadline {
                    return Err("async MFT METransformNeedInput タイムアウト".into());
                }
                self.pump_async_events(out_packets, false)?;
            }
            self.pending_need_input = self.pending_need_input.saturating_sub(1);
            self.mft
                .ProcessInput(0, &sample, 0)
                .map_err(|e| format!("async ProcessInput: {e}"))?;
            self.pump_async_events(out_packets, true)?;
        } else {
            match self.mft.ProcessInput(0, &sample, 0) {
                Ok(()) => {}
                Err(e) => return Err(format!("sync ProcessInput: {e}")),
            }
            self.drain_sync_output(out_packets)?;
        }
        Ok(())
    }

    pub unsafe fn drain(&mut self, out_packets: &mut Vec<EncodedPacket>) -> Result<(), String> {
        let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
        let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
        if self.is_async {
            for _ in 0..64 {
                if !self.pump_async_events(out_packets, true)? {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    if !self.pump_async_events(out_packets, true)? {
                        break;
                    }
                }
            }
        } else {
            self.drain_sync_output(out_packets)?;
        }
        Ok(())
    }

    unsafe fn pump_async_events(
        &mut self,
        out_packets: &mut Vec<EncodedPacket>,
        non_blocking: bool,
    ) -> Result<bool, String> {
        let Some(gen) = self.event_gen.as_ref().cloned() else {
            return Err("async MFT に IMFMediaEventGenerator がありません".into());
        };
        let mut any = false;
        loop {
            let flags = if non_blocking { MF_EVENT_FLAG_NO_WAIT.0 } else { 0 };
            let ev = match gen.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(flags)) {
                Ok(e) => e,
                Err(e) if non_blocking && e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                Err(e) => return Err(format!("async MFT GetEvent: {e}")),
            };
            any = true;
            let ty = ev.GetType().unwrap_or(0);
            if ty == METransformNeedInput.0 as u32 {
                self.pending_need_input += 1;
                if !non_blocking {
                    break;
                }
            } else if ty == METransformHaveOutput.0 as u32 {
                self.pull_one_output(out_packets)?;
            }
        }
        Ok(any)
    }

    unsafe fn drain_sync_output(&mut self, out_packets: &mut Vec<EncodedPacket>) -> Result<(), String> {
        let mut steps = 0usize;
        while self.pull_one_output(out_packets)? {
            steps += 1;
            if steps > 4096 {
                return Err("sync MFT ProcessOutput が終了しません".into());
            }
        }
        Ok(())
    }

    unsafe fn pull_one_output(&mut self, out_packets: &mut Vec<EncodedPacket>) -> Result<bool, String> {
        let alloc_sample = if self.allocates_output {
            let s = MFCreateSample().map_err(|e| format!("out MFCreateSample: {e}"))?;
            let b = MFCreateMemoryBuffer(self.out_buf_size).map_err(|e| format!("out MFCreateMemoryBuffer: {e}"))?;
            let _ = s.AddBuffer(&b);
            Some(s)
        } else {
            None
        };

        let mut odb = MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: std::mem::ManuallyDrop::new(alloc_sample),
            dwStatus: 0,
            pEvents: std::mem::ManuallyDrop::new(None),
        };
        let mut status = 0u32;
        let res = self.mft.ProcessOutput(0, std::slice::from_mut(&mut odb), &mut status);
        let sample_opt = std::mem::ManuallyDrop::into_inner(odb.pSample);
        let _events_opt = std::mem::ManuallyDrop::into_inner(odb.pEvents);

        match res {
            Ok(()) => {
                if let Some(sample) = sample_opt {
                    if let Some(pkt) = self.extract_video_packet(&sample) {
                        if !self.is_av1 && !self.seq_header_injected {
                            if let Some(sps_pps) = extract_h264_sps_pps(&pkt.data) {
                                let _ = self.out_type.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &sps_pps);
                                self.seq_header_injected = true;
                            }
                        }
                        out_packets.push(pkt);
                    }
                }
                Ok(true)
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(false),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                let new_t = self
                    .mft
                    .GetOutputAvailableType(0, 0)
                    .map_err(|e| format!("StreamChange GetOutputAvailableType: {e}"))?;
                self.mft
                    .SetOutputType(0, &new_t, 0)
                    .map_err(|e| format!("StreamChange SetOutputType: {e}"))?;
                let cur = self
                    .mft
                    .GetOutputCurrentType(0)
                    .map_err(|e| format!("StreamChange GetOutputCurrentType: {e}"))?;
                self.seq_header_injected = cur.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).is_ok();
                self.out_type = cur;
                Ok(true)
            }
            Err(e) => Err(format!("ProcessOutput: {e}")),
        }
    }

    unsafe fn extract_video_packet(&self, sample: &IMFSample) -> Option<EncodedPacket> {
        let buf = sample.ConvertToContiguousBuffer().ok()?;
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        buf.Lock(&mut ptr, None, Some(&mut len)).ok()?;
        let data = std::slice::from_raw_parts(ptr, len as usize).to_vec();
        let _ = buf.Unlock();
        if data.is_empty() {
            return None;
        }
        let pts_100ns = sample.GetSampleTime().unwrap_or(0);
        let dur_100ns = sample.GetSampleDuration().unwrap_or(self.frame_duration_100ns);
        let clean = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
        let is_keyframe = clean || (!self.is_av1 && contains_h264_idr(&data));
        Some(EncodedPacket {
            is_video: true,
            is_keyframe,
            pts_100ns,
            dts_100ns: pts_100ns,
            duration_100ns: dur_100ns,
            data,
        })
    }
}

fn contains_h264_idr(annex_b: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 4 < annex_b.len() {
        if annex_b[i] == 0 && annex_b[i + 1] == 0 {
            let nal_idx = if annex_b[i + 2] == 1 {
                i + 3
            } else if i + 4 < annex_b.len() && annex_b[i + 2] == 0 && annex_b[i + 3] == 1 {
                i + 4
            } else {
                i += 1;
                continue;
            };
            if nal_idx < annex_b.len() {
                let nal_type = annex_b[nal_idx] & 0x1F;
                if nal_type == 5 || nal_type == 7 {
                    return true;
                }
            }
            i = nal_idx + 1;
        } else {
            i += 1;
        }
    }
    false
}

fn extract_h264_sps_pps(annex_b: &[u8]) -> Option<Vec<u8>> {
    let mut starts = Vec::new();
    let mut i = 0usize;
    while i + 3 < annex_b.len() {
        if annex_b[i] == 0 && annex_b[i + 1] == 0 {
            if annex_b[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
                continue;
            } else if i + 3 < annex_b.len() && annex_b[i + 2] == 0 && annex_b[i + 3] == 1 {
                starts.push((i, i + 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    let mut out = Vec::new();
    let mut has_sps = false;
    let mut has_pps = false;
    for idx in 0..starts.len() {
        let (sc, body) = starts[idx];
        let end = if idx + 1 < starts.len() { starts[idx + 1].0 } else { annex_b.len() };
        if body < end {
            let nalu_type = annex_b[body] & 0x1F;
            if nalu_type == 7 || nalu_type == 8 {
                if nalu_type == 7 { has_sps = true; }
                if nalu_type == 8 { has_pps = true; }
                out.extend_from_slice(&annex_b[sc..end]);
            }
        }
    }
    if has_sps && has_pps { Some(out) } else { None }
}

/// 届いた音を前の続きにせず、届いた時刻から数え直すか。
/// 一時停止のあとは時刻が飛ぶ。1 フレームに足りない残り（最大 21ms）につなげると、止めた分だけ音が前にずれたままになる
fn audio_restarts_at(next_pts_100ns: i64, pending_bytes: usize, incoming_100ns: i64) -> bool {
    const GAP_100NS: i64 = 500_000; // 50ms
    let expected = next_pts_100ns + (pending_bytes as i64 / 4) * 10_000_000 / 48_000;
    pending_bytes == 0 || incoming_100ns - expected > GAP_100NS
}

#[cfg(test)]
mod audio_clock_tests {
    use super::audio_restarts_at;

    #[test]
    fn audio_clock_jumps_after_pause_only() {
        // 残りなし：いつも届いた時刻から
        assert!(audio_restarts_at(0, 0, 123));
        // 480 サンプル（10ms）残っていて、続きが届いた
        assert!(!audio_restarts_at(1_000_000, 480 * 4, 1_100_000));
        // 丸めの誤差くらいでは数え直さない
        assert!(!audio_restarts_at(1_000_000, 480 * 4, 1_100_400));
        // 5 秒止めたあと
        assert!(audio_restarts_at(1_000_000, 480 * 4, 51_100_000));
    }
}

pub struct MfAudioEncoder {
    mft: IMFTransform,
    _act: Option<IMFActivate>,
    out_type: IMFMediaType,
    pcm_pending: Vec<u8>,
    next_pts_100ns: i64,
    allocates_output: bool,
    out_buf_size: u32,
}

impl Drop for MfVideoEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            if let Some(act) = &self._act {
                let _ = act.ShutdownObject();
            }
        }
    }
}

impl Drop for MfAudioEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            if let Some(act) = &self._act {
                let _ = act.ShutdownObject();
            }
        }
    }
}

impl MfAudioEncoder {
    pub unsafe fn new(audio_kbps: u32) -> Result<Self, String> {
        ensure_mf_started()?;
        let acts = enum_activates(
            MFT_CATEGORY_AUDIO_ENCODER,
            MFMediaType_Audio,
            Some(MFAudioFormat_PCM),
            MFAudioFormat_AAC,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
        );
        let act = acts.into_iter().next().ok_or("AAC エンコーダー MFT が見つかりません")?;
        let mft: IMFTransform = act
            .ActivateObject()
            .map_err(|e| format!("AAC ActivateObject: {e}"))?;

        let init_res: Result<Self, String> = (|| {
            let in_type = MFCreateMediaType().map_err(|e| format!("AAC in type: {e}"))?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(|e| format!("AAC in major: {e}"))?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).map_err(|e| format!("AAC in sub: {e}"))?;
            in_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000).map_err(|e| format!("AAC in sr: {e}"))?;
            in_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).map_err(|e| format!("AAC in ch: {e}"))?;
            in_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(|e| format!("AAC in bits: {e}"))?;
            in_type.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * 4).map_err(|e| format!("AAC in bps: {e}"))?;
            in_type.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1).ok();

            let out_type = MFCreateMediaType().map_err(|e| format!("AAC out type: {e}"))?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(|e| format!("AAC out major: {e}"))?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC).map_err(|e| format!("AAC out sub: {e}"))?;
            out_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000).map_err(|e| format!("AAC out sr: {e}"))?;
            out_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).map_err(|e| format!("AAC out ch: {e}"))?;
            out_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(|e| format!("AAC out bits: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, (audio_kbps * 1000) / 8)
                .map_err(|e| format!("AAC out bps: {e}"))?;

            mft.SetInputType(0, &in_type, 0).map_err(|e| format!("AAC SetInputType: {e}"))?;
            mft.SetOutputType(0, &out_type, 0).map_err(|e| format!("AAC SetOutputType: {e}"))?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| format!("AAC BEGIN: {e}"))?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|e| format!("AAC START: {e}"))?;

            let sinfo = mft.GetOutputStreamInfo(0).unwrap_or_default();
            let allocates_output = (sinfo.dwFlags & 0x300) == 0;
            let out_buf_size = sinfo.cbSize.max(16 * 1024);
            let cur_out = mft.GetOutputCurrentType(0).unwrap_or(out_type);

            Ok(MfAudioEncoder {
                mft: mft.clone(),
                _act: None,
                out_type: cur_out,
                pcm_pending: Vec::with_capacity(8192),
                next_pts_100ns: 0,
                allocates_output,
                out_buf_size,
            })
        })();

        match init_res {
            Ok(mut enc) => {
                enc._act = Some(act);
                Ok(enc)
            }
            Err(e) => {
                let _ = act.ShutdownObject();
                Err(e)
            }
        }
    }

    pub fn output_media_type(&self) -> &IMFMediaType {
        &self.out_type
    }

    pub unsafe fn push_pcm(
        &mut self,
        pcm_s16le: &[u8],
        pts_100ns: i64,
        out_packets: &mut Vec<EncodedPacket>,
    ) -> Result<(), String> {
        if audio_restarts_at(self.next_pts_100ns, self.pcm_pending.len(), pts_100ns) {
            self.pcm_pending.clear();
            self.next_pts_100ns = pts_100ns;
        }
        self.pcm_pending.extend_from_slice(pcm_s16le);

        const FRAME_BYTES: usize = 1024 * 4; // 1024 samples * 2ch * 2bytes
        const FRAME_DUR_100NS: i64 = 213_333; // 1024 / 48000 s
        while self.pcm_pending.len() >= FRAME_BYTES {
            let chunk: Vec<u8> = self.pcm_pending.drain(..FRAME_BYTES).collect();
            let buf = MFCreateMemoryBuffer(FRAME_BYTES as u32).map_err(|e| format!("AAC buf: {e}"))?;
            let mut ptr = std::ptr::null_mut();
            buf.Lock(&mut ptr, None, None).map_err(|e| format!("AAC lock: {e}"))?;
            std::ptr::copy_nonoverlapping(chunk.as_ptr(), ptr, FRAME_BYTES);
            let _ = buf.Unlock();
            let _ = buf.SetCurrentLength(FRAME_BYTES as u32);
            let sample = MFCreateSample().map_err(|e| format!("AAC sample: {e}"))?;
            let _ = sample.AddBuffer(&buf);
            let _ = sample.SetSampleTime(self.next_pts_100ns);
            let _ = sample.SetSampleDuration(FRAME_DUR_100NS);
            self.next_pts_100ns += FRAME_DUR_100NS;

            self.mft.ProcessInput(0, &sample, 0).map_err(|e| format!("AAC ProcessInput: {e}"))?;
            self.pull_outputs(out_packets)?;
        }
        Ok(())
    }

    pub unsafe fn drain(&mut self, out_packets: &mut Vec<EncodedPacket>) -> Result<(), String> {
        let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
        let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
        self.pull_outputs(out_packets)
    }

    unsafe fn pull_outputs(&mut self, out_packets: &mut Vec<EncodedPacket>) -> Result<(), String> {
        let mut stream_changes = 0u32;
        loop {
            let alloc_sample = if self.allocates_output {
                let s = MFCreateSample().map_err(|e| format!("AAC out sample: {e}"))?;
                let b = MFCreateMemoryBuffer(self.out_buf_size).map_err(|e| format!("AAC out buf: {e}"))?;
                let _ = s.AddBuffer(&b);
                Some(s)
            } else {
                None
            };
            let mut odb = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(alloc_sample),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            };
            let mut status = 0u32;
            let res = self.mft.ProcessOutput(0, std::slice::from_mut(&mut odb), &mut status);
            let sample_opt = std::mem::ManuallyDrop::into_inner(odb.pSample);
            let _events_opt = std::mem::ManuallyDrop::into_inner(odb.pEvents);
            match res {
                Ok(()) => {
                    if let Some(sample) = sample_opt {
                        if let Ok(buf) = sample.ConvertToContiguousBuffer() {
                            let mut ptr = std::ptr::null_mut();
                            let mut len = 0u32;
                            if buf.Lock(&mut ptr, None, Some(&mut len)).is_ok() {
                                let data = std::slice::from_raw_parts(ptr, len as usize).to_vec();
                                let _ = buf.Unlock();
                                if !data.is_empty() {
                                    let pts = sample.GetSampleTime().unwrap_or(self.next_pts_100ns);
                                    let dur = sample.GetSampleDuration().unwrap_or(213_333);
                                    out_packets.push(EncodedPacket {
                                        is_video: false,
                                        is_keyframe: true,
                                        pts_100ns: pts,
                                        dts_100ns: pts,
                                        duration_100ns: dur,
                                        data,
                                    });
                                }
                            }
                        }
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    stream_changes += 1;
                    if stream_changes > 8 {
                        return Err("AAC StreamChange が反復しました".into());
                    }
                    let nt = self
                        .mft
                        .GetOutputAvailableType(0, 0)
                        .map_err(|e| format!("AAC StreamChange GetOutputAvailableType: {e}"))?;
                    self.mft
                        .SetOutputType(0, &nt, 0)
                        .map_err(|e| format!("AAC StreamChange SetOutputType: {e}"))?;
                    self.out_type = self
                        .mft
                        .GetOutputCurrentType(0)
                        .map_err(|e| format!("AAC StreamChange GetOutputCurrentType: {e}"))?;
                }
                Err(e) => return Err(format!("AAC ProcessOutput: {e}")),
            }
        }
        Ok(())
    }
}

/// 圧縮済みパケット（H.264 / AV1 + AAC）を無変換パススルーで MP4 (.mp4.part -> .mp4) へ書き出す
pub struct MfMp4Muxer {
    writer: IMFSinkWriter,
    video_stream: u32,
    audio_stream: Option<u32>,
    part_path: PathBuf,
    final_path: PathBuf,
}

impl MfMp4Muxer {
    pub unsafe fn new(
        final_path: PathBuf,
        video_out_type: &IMFMediaType,
        audio_out_type: Option<&IMFMediaType>,
    ) -> Result<Self, String> {
        ensure_mf_started()?;
        if let Some(parent) = final_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let part_path = final_path.with_extension("mp4.part");
        let _ = fs::remove_file(&part_path);

        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 3).map_err(|e| format!("MFCreateAttributes: {e}"))?;
        let attrs = attrs.ok_or_else(|| "MFCreateAttributes returned null".to_string())?;
        attrs
            .SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)
            .map_err(|e| format!("MPEG4 container attr: {e}"))?;
        let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
        let _ = attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1);

        let url = HSTRING::from(part_path.as_os_str());
        let writer = MFCreateSinkWriterFromURL(&url, None, &attrs)
            .map_err(|e| format!("MFCreateSinkWriterFromURL: {e}"))?;

        let video_stream = writer
            .AddStream(video_out_type)
            .map_err(|e| format!("AddStream(video): {e}"))?;
        let audio_stream = if let Some(at) = audio_out_type {
            Some(writer.AddStream(at).map_err(|e| format!("AddStream(audio): {e}"))?)
        } else {
            None
        };

        if let Err(e) = writer.BeginWriting() {
            drop(writer);
            let _ = fs::remove_file(&part_path);
            return Err(format!("BeginWriting: {e}"));
        }

        Ok(MfMp4Muxer {
            writer,
            video_stream,
            audio_stream,
            part_path,
            final_path,
        })
    }

    pub unsafe fn write_packet(&self, pkt: &EncodedPacket, base_pts_100ns: i64) -> Result<(), String> {
        let stream_idx = if pkt.is_video {
            self.video_stream
        } else if let Some(a) = self.audio_stream {
            a
        } else {
            return Ok(());
        };
        let pts = (pkt.pts_100ns - base_pts_100ns).max(0);
        let buf = MFCreateMemoryBuffer(pkt.data.len() as u32).map_err(|e| format!("mux buf: {e}"))?;
        let mut ptr = std::ptr::null_mut();
        buf.Lock(&mut ptr, None, None).map_err(|e| format!("mux lock: {e}"))?;
        std::ptr::copy_nonoverlapping(pkt.data.as_ptr(), ptr, pkt.data.len());
        let _ = buf.Unlock();
        let _ = buf.SetCurrentLength(pkt.data.len() as u32);

        let sample = MFCreateSample().map_err(|e| format!("mux sample: {e}"))?;
        let _ = sample.AddBuffer(&buf);
        let _ = sample.SetSampleTime(pts);
        let _ = sample.SetSampleDuration(pkt.duration_100ns.max(1));
        if pkt.is_video {
            let _ = sample.SetUINT32(&MFSampleExtension_CleanPoint, if pkt.is_keyframe { 1 } else { 0 });
        }

        self.writer
            .WriteSample(stream_idx, &sample)
            .map_err(|e| format!("WriteSample: {e}"))
    }

    pub unsafe fn finalize(self) -> Result<(PathBuf, u64), String> {
        let res = self.writer.Finalize();
        let part = self.part_path.clone();
        let final_p = self.final_path.clone();
        drop(self.writer);
        if let Err(e) = res {
            let _ = fs::remove_file(&part);
            return Err(format!("SinkWriter::Finalize: {e}"));
        }
        let _ = fs::remove_file(&final_p);
        fs::rename(&part, &final_p).map_err(|e| format!("MP4 rename: {e}"))?;
        let sz = fs::metadata(&final_p).map(|m| m.len()).unwrap_or(0);
        Ok((final_p, sz))
    }

    pub fn abort(self) {
        let part = self.part_path.clone();
        drop(self.writer);
        let _ = fs::remove_file(part);
    }
}

/// バッファ蓄積分を別スレッドで無変換 MP4 へ書き出す
pub unsafe fn flush_replay_packets_to_mp4(
    final_path: PathBuf,
    video_out_type: &IMFMediaType,
    audio_out_type: Option<&IMFMediaType>,
    packets: &[EncodedPacket],
    base_pts_100ns: i64,
) -> Result<(PathBuf, u64), String> {
    let muxer = MfMp4Muxer::new(final_path, video_out_type, audio_out_type)?;
    for p in packets {
        if let Err(e) = muxer.write_packet(p, base_pts_100ns) {
            muxer.abort();
            return Err(e);
        }
    }
    muxer.finalize()
}

/// テスト用：任意の動画ファイルが有効な MP4 (`ftyp` + `moov`) かを確認する
#[cfg(test)]
pub fn has_valid_mp4_boxes(path: &std::path::Path) -> bool {
    let Ok(bytes) = fs::read(path) else { return false };
    bytes.len() > 256
        && bytes.windows(4).any(|w| w == b"ftyp")
        && bytes.windows(4).any(|w| w == b"moov")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recorder::replay_buffer::ReplayBuffer;

    fn make_synthetic_nv12_frame(w: u32, h: u32, frame_idx: u32) -> Vec<u8> {
        let y_len = (w * h) as usize;
        let uv_len = y_len / 2;
        let mut buf = vec![0u8; y_len + uv_len];
        let y_val = ((frame_idx * 7) % 180 + 32) as u8;
        buf[..y_len].fill(y_val);
        buf[y_len..].fill(128);
        buf
    }

    fn run_synthetic_h264_test(fps: u32, frames: u32, out_name: &str) {
        unsafe {
            let w = 320u32;
            let h = 240u32;
            let mut enc = MfVideoEncoder::new(None, false, false, w, h, fps, 2500)
                .or_else(|_| MfVideoEncoder::new(None, true, false, w, h, fps, 2500))
                .expect("H264 MFT");
            let mut aenc = MfAudioEncoder::new(128).expect("AAC MFT");

            let mut packets = Vec::new();
            let frame_dur = 10_000_000i64 / (fps as i64);
            let pcm_chunk = vec![0u8; 1024 * 4];
            for i in 0..frames {
                let nv12 = make_synthetic_nv12_frame(w, h, i);
                enc.encode_nv12_bytes(&nv12, (i as i64) * frame_dur, &mut packets)
                    .expect("encode video");
                aenc.push_pcm(&pcm_chunk, (i as i64) * frame_dur, &mut packets)
                    .expect("encode audio");
            }
            enc.drain(&mut packets).expect("drain video");
            aenc.drain(&mut packets).expect("drain audio");

            let out = std::env::temp_dir().join(format!("{}_{out_name}", std::process::id()));
            packets.ssort_by_key(|p| p.pts_100ns);
            let base = packets.first().map(|p| p.pts_100ns).unwrap_or(0);
            let (p, sz) = flush_replay_packets_to_mp4(
                out.clone(),
                enc.output_media_type(),
                Some(aenc.output_media_type()),
                &packets,
                base,
            )
            .expect("mux mp4");
            assert!(sz > 1024);
            assert!(has_valid_mp4_boxes(&p));
            let _ = fs::remove_file(p);
        }
    }

    #[test]
    fn mf_h264_mp4_generation_at_30_45_60_fps() {
        run_synthetic_h264_test(30, 35, "dfp_test_h264_30.mp4");
        run_synthetic_h264_test(45, 50, "dfp_test_h264_45.mp4");
        run_synthetic_h264_test(60, 65, "dfp_test_h264_60.mp4");
    }

    #[test]
    fn mf_hw_h264_d3d11_mp4_generation() {
        use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            D3D11_SDK_VERSION,
        };
        use crate::recorder::color_convert::BgraToNv12Converter;
        use windows::Win32::Graphics::Direct3D11::{D3D11_BIND_SHADER_RESOURCE, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT};
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

        unsafe {
            let mut dev = None;
            let mut ctx = None;
            if D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
            .is_err()
            {
                return;
            }
            let dev = dev.unwrap();
            let ctx = ctx.unwrap();
            let w = 640u32;
            let h = 360u32;
            let fps = 60u32;
            let Ok(mut enc) = MfVideoEncoder::new(Some(&dev), true, false, w, h, fps, 6000) else {
                return;
            };
            let mut conv = BgraToNv12Converter::new(dev.clone(), ctx.clone(), w, h, fps).expect("conv");
            let mut aenc = MfAudioEncoder::new(192).expect("AAC");

            let mut bgra = vec![0u8; (w * h * 4) as usize];
            for (idx, px) in bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                px[0] = ((idx * 3) % 255) as u8;
                px[1] = ((idx * 5) % 255) as u8;
                px[2] = 180;
                px[3] = 255;
            }
            let sdesc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: bgra.as_ptr() as *const core::ffi::c_void,
                SysMemPitch: w * 4,
                SysMemSlicePitch: 0,
            };
            let mut src_tex = None;
            dev.CreateTexture2D(&sdesc, Some(&init), Some(&mut src_tex)).expect("src_tex");
            let src_tex = src_tex.unwrap();

            let mut packets = Vec::new();
            let frame_dur = 10_000_000i64 / (fps as i64);
            let pcm = vec![0u8; 1024 * 4];
            for i in 0..60u32 {
                let nv12_tex = conv.convert(&src_tex).expect("convert");
                if enc.uses_d3d_zero_copy() {
                    enc.encode_d3d(&nv12_tex, (i as i64) * frame_dur, &mut packets)
                        .expect("encode_d3d");
                } else {
                    let mut buf = Vec::new();
                    conv.readback_nv12_bytes(&nv12_tex, &mut buf).expect("readback");
                    enc.encode_nv12_bytes(&buf, (i as i64) * frame_dur, &mut packets)
                        .expect("encode_nv12_bytes");
                }
                aenc.push_pcm(&pcm, (i as i64) * frame_dur, &mut packets).expect("aac");
            }
            enc.drain(&mut packets).expect("drain vid");
            aenc.drain(&mut packets).expect("drain aud");
            assert!(!packets.is_empty(), "HW H.264 MFT produced no packets");

            packets.ssort_by_key(|p| p.pts_100ns);
            let base = packets.first().map(|p| p.pts_100ns).unwrap_or(0);
            let out = std::env::temp_dir().join(format!("dfp_test_hw_h264_60_{}.mp4", std::process::id()));
            let (p, sz) = flush_replay_packets_to_mp4(
                out,
                enc.output_media_type(),
                Some(aenc.output_media_type()),
                &packets,
                base,
            )
            .expect("mux hw h264 mp4");
            assert!(sz > 2048);
            assert!(has_valid_mp4_boxes(&p));
            let _ = fs::remove_file(p);
        }
    }

    #[test]
    fn mf_replay_buffer_passthrough_save() {
        unsafe {
            let w = 320u32;
            let h = 240u32;
            let fps = 30u32;
            let mut enc = MfVideoEncoder::new(None, false, false, w, h, fps, 2500).expect("SW H264");
            let mut aenc = MfAudioEncoder::new(128).expect("AAC");
            let mut rb = ReplayBuffer::new(15, 64);
            let frame_dur = 10_000_000i64 / (fps as i64);
            let pcm = vec![0u8; 1024 * 4];

            // 約 4 秒分 (120 フレーム) エンコードして ReplayBuffer へ蓄積
            let mut batch = Vec::new();
            for i in 0..120u32 {
                if i % 60 == 0 {
                    enc.request_keyframe();
                }
                let nv12 = make_synthetic_nv12_frame(w, h, i);
                enc.encode_nv12_bytes(&nv12, (i as i64) * frame_dur, &mut batch)
                    .expect("vid");
                aenc.push_pcm(&pcm, (i as i64) * frame_dur, &mut batch)
                    .expect("aud");
                for p in batch.drain(..) {
                    rb.push(p);
                }
            }
            enc.drain(&mut batch).expect("drain vid");
            aenc.drain(&mut batch).expect("drain aud");
            for p in batch.drain(..) {
                rb.push(p);
            }

            let snap = rb.snapshot_for_save(15).expect("snapshot");
            let out = std::env::temp_dir().join(format!("dfp_test_replay_15s_{}.mp4", std::process::id()));
            let (p, sz) = flush_replay_packets_to_mp4(
                out,
                enc.output_media_type(),
                Some(aenc.output_media_type()),
                &snap.packets,
                snap.base_pts_100ns,
            )
            .expect("flush replay");
            assert!(sz > 1024);
            assert!(has_valid_mp4_boxes(&p));
            let _ = fs::remove_file(p);
        }
    }
}
