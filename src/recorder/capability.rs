use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};
use windows::core::GUID;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, MFStartup, MFTEnumEx, MFVideoFormat_AV1, MFVideoFormat_H264, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_FRIENDLY_NAME_Attribute,
    MFT_REGISTER_TYPE_INFO, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EncoderBackend {
    MfHwAv1,
    MfHwH264,
    MfSwH264,
    FfmpegAv1 { exe: PathBuf, encoder: String, is_hw: bool },
}

impl EncoderBackend {
    pub fn is_av1(&self) -> bool {
        matches!(self, EncoderBackend::MfHwAv1 | EncoderBackend::FfmpegAv1 { .. })
    }

    pub fn codec_tag(&self) -> &'static str {
        if self.is_av1() { "av1" } else { "h264" }
    }

    pub fn badge_label(&self) -> &'static str {
        match self {
            EncoderBackend::MfHwAv1 => "AV1(HW)",
            EncoderBackend::FfmpegAv1 { is_hw: true, .. } => "AV1(FF-HW)",
            EncoderBackend::FfmpegAv1 { is_hw: false, .. } => "AV1(SVT)",
            EncoderBackend::MfHwH264 => "H264(HW)",
            EncoderBackend::MfSwH264 => "H264(SW)",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EncoderCapabilities {
    pub mf_hw_h264: bool,
    pub mf_hw_h264_name: Option<String>,
    pub mf_sw_h264: bool,
    pub mf_hw_av1: bool,
    pub mf_hw_av1_name: Option<String>,
    pub ffmpeg_exe: Option<PathBuf>,
    pub ffmpeg_av1_encoder: Option<String>,
    pub ffmpeg_av1_is_hw: bool,
}

impl EncoderCapabilities {
    pub fn to_json(&self) -> Value {
        json!({
            "mf_hw_h264": self.mf_hw_h264,
            "mf_hw_h264_name": self.mf_hw_h264_name,
            "mf_sw_h264": self.mf_sw_h264,
            "mf_hw_av1": self.mf_hw_av1,
            "mf_hw_av1_name": self.mf_hw_av1_name,
            "ffmpeg_exe": self.ffmpeg_exe.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "ffmpeg_av1_encoder": self.ffmpeg_av1_encoder,
            "ffmpeg_av1_is_hw": self.ffmpeg_av1_is_hw,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedEncoder {
    pub backend: EncoderBackend,
    pub fell_back_from_av1: bool,
    pub notice: Option<String>,
}

/// 設計書 3.3 コーデック解決ルール
pub fn resolve_encoder(
    caps: &EncoderCapabilities,
    preference: &str,
    fallback_to_h264: bool,
) -> Result<ResolvedEncoder, String> {
    let pick_h264 = || -> EncoderBackend {
        if caps.mf_hw_h264 {
            EncoderBackend::MfHwH264
        } else {
            EncoderBackend::MfSwH264
        }
    };

    match preference {
        "h264" => Ok(ResolvedEncoder {
            backend: pick_h264(),
            fell_back_from_av1: false,
            notice: None,
        }),
        "av1" => {
            if caps.mf_hw_av1 {
                Ok(ResolvedEncoder {
                    backend: EncoderBackend::MfHwAv1,
                    fell_back_from_av1: false,
                    notice: None,
                })
            } else if let (Some(exe), Some(enc)) = (&caps.ffmpeg_exe, &caps.ffmpeg_av1_encoder) {
                let notice = if !caps.ffmpeg_av1_is_hw {
                    Some("AV1ハードウェア非対応のため外部 ffmpeg (SW AV1) で録画します".to_string())
                } else {
                    None
                };
                Ok(ResolvedEncoder {
                    backend: EncoderBackend::FfmpegAv1 {
                        exe: exe.clone(),
                        encoder: enc.clone(),
                        is_hw: caps.ffmpeg_av1_is_hw,
                    },
                    fell_back_from_av1: false,
                    notice,
                })
            } else if fallback_to_h264 {
                Ok(ResolvedEncoder {
                    backend: pick_h264(),
                    fell_back_from_av1: true,
                    notice: Some("AV1エンコーダー未検出のためH.264で録画します".to_string()),
                })
            } else {
                Err("AV1エンコーダーが見つかりません（HW AV1 非対応かつ ffmpeg.exe 未設定）".to_string())
            }
        }
        _ => {
            // "auto" (既定): MF HW AV1 -> MF HW H.264 -> MF SW H.264
            let backend = if caps.mf_hw_av1 {
                EncoderBackend::MfHwAv1
            } else {
                pick_h264()
            };
            Ok(ResolvedEncoder {
                backend,
                fell_back_from_av1: false,
                notice: None,
            })
        }
    }
}

unsafe fn enum_mf_encoders(subtype: GUID, flags: windows::Win32::Media::MediaFoundation::MFT_ENUM_FLAG) -> Vec<String> {
    let out_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: windows::Win32::Media::MediaFoundation::MFMediaType_Video,
        guidSubtype: subtype,
    };
    let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count: u32 = 0;
    if MFTEnumEx(
        MFT_CATEGORY_VIDEO_ENCODER,
        flags,
        None,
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
    let mut names = Vec::with_capacity(count as usize);
    for slot in slice.iter_mut() {
        if let Some(act) = slot.take() {
            let mut pw = windows::core::PWSTR::null();
            let mut len = 0u32;
            let name = act
                .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut pw, &mut len)
                .ok()
                .map(|()| {
                    let s = pw.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pw.0 as *const _));
                    s
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Encoder".to_string());
            names.push(name);
        }
    }
    CoTaskMemFree(Some(ptr as *const _));
    names
}

fn find_ffmpeg_exe(app_dir: &Path, custom_ffmpeg: Option<&str>) -> Option<PathBuf> {
    if let Some(custom) = custom_ffmpeg {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let bundled = app_dir.join("bin").join("ffmpeg.exe");
    if bundled.is_file() {
        return Some(bundled);
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join("ffmpeg.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn probe_ffmpeg_av1(exe: &Path) -> (Option<String>, bool) {
    let Ok(out) = Command::new(exe)
        .args(["-hide_banner", "-encoders"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return (None, false);
    };
    if !out.status.success() {
        return (None, false);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    // -encoders 出力にあるだけでなく、実機 GPU/CPU で 1 フレーム実際に開けるエンコーダーのみ採用する
    for (name, is_hw) in [
        ("av1_amf", true),
        ("av1_nvenc", true),
        ("av1_qsv", true),
        ("libsvtav1", false),
    ] {
        if text.lines().any(|l| l.split_whitespace().any(|tok| tok == name)) {
            let probe = Command::new(exe)
                .args([
                    "-y", "-hide_banner", "-loglevel", "error",
                    "-f", "lavfi", "-i", "color=c=black:s=256x256:d=0.04",
                    "-frames:v", "1", "-c:v", name, "-f", "null", "-",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            if let Ok(pr) = probe {
                if pr.status.success() {
                    return (Some(name.to_string()), is_hw);
                }
            }
        }
    }
    (None, false)
}

pub fn probe_capabilities(app_dir: &Path, custom_ffmpeg: Option<&str>) -> EncoderCapabilities {
    let mut caps = EncoderCapabilities::default();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, 0).is_ok() {
            let hw_h264 = enum_mf_encoders(MFVideoFormat_H264, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER);
            caps.mf_hw_h264 = !hw_h264.is_empty();
            caps.mf_hw_h264_name = hw_h264.into_iter().next();

            let sw_h264 = enum_mf_encoders(MFVideoFormat_H264, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER);
            caps.mf_sw_h264 = !sw_h264.is_empty();

            let hw_av1 = enum_mf_encoders(MFVideoFormat_AV1, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER);
            caps.mf_hw_av1 = !hw_av1.is_empty();
            caps.mf_hw_av1_name = hw_av1.into_iter().next();
        }
    }
    if let Some(exe) = find_ffmpeg_exe(app_dir, custom_ffmpeg) {
        let (enc, is_hw) = probe_ffmpeg_av1(&exe);
        caps.ffmpeg_exe = Some(exe);
        caps.ffmpeg_av1_encoder = enc;
        caps.ffmpeg_av1_is_hw = is_hw;
    }
    caps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_encoder_matrix() {
        let ff = PathBuf::from("C:\\ffmpeg.exe");

        // 1) HW AV1 あり -> auto / av1 とも MfHwAv1
        let c_hw_av1 = EncoderCapabilities {
            mf_hw_h264: true,
            mf_sw_h264: true,
            mf_hw_av1: true,
            ..Default::default()
        };
        assert_eq!(resolve_encoder(&c_hw_av1, "auto", true).unwrap().backend, EncoderBackend::MfHwAv1);
        assert_eq!(resolve_encoder(&c_hw_av1, "av1", true).unwrap().backend, EncoderBackend::MfHwAv1);
        assert_eq!(resolve_encoder(&c_hw_av1, "h264", true).unwrap().backend, EncoderBackend::MfHwH264);

        // 2) HW AV1 なし + ffmpeg SW AV1 あり (RX 6700 XT + ffmpeg 環境)
        let c_ff_svt = EncoderCapabilities {
            mf_hw_h264: true,
            mf_sw_h264: true,
            mf_hw_av1: false,
            ffmpeg_exe: Some(ff.clone()),
            ffmpeg_av1_encoder: Some("libsvtav1".into()),
            ffmpeg_av1_is_hw: false,
            ..Default::default()
        };
        assert_eq!(resolve_encoder(&c_ff_svt, "auto", true).unwrap().backend, EncoderBackend::MfHwH264);
        let r_av1 = resolve_encoder(&c_ff_svt, "av1", true).unwrap();
        assert!(matches!(r_av1.backend, EncoderBackend::FfmpegAv1 { is_hw: false, .. }));
        assert!(!r_av1.fell_back_from_av1);
        assert!(r_av1.notice.is_some());

        // 3) AV1 不可 + fallback ON -> H.264 へフォールバック通知付き
        let c_no_av1 = EncoderCapabilities {
            mf_hw_h264: true,
            mf_sw_h264: true,
            ..Default::default()
        };
        let r_fb = resolve_encoder(&c_no_av1, "av1", true).unwrap();
        assert_eq!(r_fb.backend, EncoderBackend::MfHwH264);
        assert!(r_fb.fell_back_from_av1);
        assert!(r_fb.notice.as_deref().unwrap().contains("H.264"));

        // 4) AV1 不可 + fallback OFF -> Err
        assert!(resolve_encoder(&c_no_av1, "av1", false).is_err());

        // 5) HW H.264 なし -> SW H.264
        let c_sw_only = EncoderCapabilities {
            mf_sw_h264: true,
            ..Default::default()
        };
        assert_eq!(resolve_encoder(&c_sw_only, "auto", true).unwrap().backend, EncoderBackend::MfSwH264);
    }

    #[test]
    fn probe_capabilities_runs_on_host() {
        let caps = probe_capabilities(Path::new("."), None);
        assert!(caps.mf_sw_h264 || caps.mf_hw_h264);
    }
}
