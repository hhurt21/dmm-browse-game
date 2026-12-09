use std::path::{Path, PathBuf};
use serde_json::{json, Map, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayBufferConfig {
    pub enabled: bool,
    pub auto_start_on_game_launch: bool,
    pub duration_mode: String,
    pub custom_duration_sec: u32,
    pub max_memory_mb: u32,
    pub hotkey_save: String,
    pub hotkey_toggle: String,
    pub clear_on_boss_key: bool,
}

impl Default for ReplayBufferConfig {
    fn default() -> Self {
        ReplayBufferConfig {
            enabled: false,
            auto_start_on_game_launch: false,
            duration_mode: "preset_30s".to_string(),
            custom_duration_sec: 90,
            max_memory_mb: 256,
            hotkey_save: "Alt+F10".to_string(),
            hotkey_toggle: "Ctrl+Shift+F10".to_string(),
            clear_on_boss_key: true,
        }
    }
}

impl ReplayBufferConfig {
    pub fn norm_duration_mode(raw: &str) -> String {
        match raw {
            "preset_15s" | "preset_30s" | "preset_45s" | "preset_60s" | "custom" => raw.to_string(),
            _ => "preset_30s".to_string(),
        }
    }

    pub fn effective_secs(&self) -> u32 {
        match self.duration_mode.as_str() {
            "preset_15s" => 15,
            "preset_30s" => 30,
            "preset_45s" => 45,
            "preset_60s" => 60,
            "custom" => self.custom_duration_sec.clamp(10, 300),
            _ => 30,
        }
    }

    pub fn from_json(v: &Value) -> Self {
        let mut c = ReplayBufferConfig::default();
        if !v.is_object() {
            return c;
        }
        if let Some(b) = v["enabled"].as_bool() { c.enabled = b; }
        if let Some(b) = v["auto_start_on_game_launch"].as_bool() { c.auto_start_on_game_launch = b; }
        if let Some(s) = v["duration_mode"].as_str() { c.duration_mode = Self::norm_duration_mode(s); }
        if let Some(n) = v["custom_duration_sec"].as_u64() { c.custom_duration_sec = (n as u32).clamp(10, 300); }
        if let Some(n) = v["max_memory_mb"].as_u64() { c.max_memory_mb = (n as u32).clamp(64, 1024); }
        if let Some(s) = v["hotkey_save"].as_str() {
            let t = s.trim();
            if !t.is_empty() { c.hotkey_save = t.to_string(); }
        }
        if let Some(s) = v["hotkey_toggle"].as_str() {
            let t = s.trim();
            if !t.is_empty() { c.hotkey_toggle = t.to_string(); }
        }
        if let Some(b) = v["clear_on_boss_key"].as_bool() { c.clear_on_boss_key = b; }
        c
    }

    pub fn to_value(&self) -> Value {
        let mut m = Map::with_capacity(10);
        m.insert("enabled".into(), json!(self.enabled));
        m.insert("auto_start_on_game_launch".into(), json!(self.auto_start_on_game_launch));
        m.insert("duration_mode".into(), json!(Self::norm_duration_mode(&self.duration_mode)));
        m.insert("custom_duration_sec".into(), json!(self.custom_duration_sec.clamp(10, 300)));
        m.insert("max_memory_mb".into(), json!(self.max_memory_mb.clamp(64, 1024)));
        m.insert("hotkey_save".into(), json!(self.hotkey_save));
        m.insert("hotkey_toggle".into(), json!(self.hotkey_toggle));
        m.insert("clear_on_boss_key".into(), json!(self.clear_on_boss_key));
        Value::Object(m)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordingConfig {
    pub duration_mode: String,
    pub custom_duration_sec: u32,
    pub fps: u32,
    pub override_game_fps_limit: bool,
    pub codec: String,
    pub fallback_to_h264: bool,
    pub ffmpeg_path: Option<String>,
    pub quality: String,
    pub custom_bitrate_kbps: u32,
    pub record_audio: bool,
    pub audio_scope: String,
    pub capture_upscaled: bool,
    pub output_dir: String,
    pub min_free_disk_mb: u64,
    pub hotkey_record: String,
    pub replay_buffer: ReplayBufferConfig,
}

impl Default for RecordingConfig {
    fn default() -> Self {
        RecordingConfig {
            duration_mode: "preset_30s".to_string(),
            custom_duration_sec: 180,
            fps: 30,
            override_game_fps_limit: true,
            codec: "auto".to_string(),
            fallback_to_h264: true,
            ffmpeg_path: None,
            quality: "standard".to_string(),
            custom_bitrate_kbps: 8000,
            record_audio: true,
            audio_scope: "target_process".to_string(),
            capture_upscaled: true,
            output_dir: String::new(),
            min_free_disk_mb: 1024,
            hotkey_record: "Shift+F10".to_string(),
            replay_buffer: ReplayBufferConfig::default(),
        }
    }
}

impl RecordingConfig {
    #[cfg(test)]
    pub fn gop_frames(&self) -> u32 {
        self.effective_fps() * 2
    }

    pub fn norm_duration_mode(raw: &str) -> String {
        match raw {
            "preset_15s" | "preset_30s" | "preset_45s" | "preset_60s" | "custom" | "unlimited" => raw.to_string(),
            _ => "preset_30s".to_string(),
        }
    }

    pub fn norm_codec(raw: &str) -> String {
        match raw {
            "auto" | "av1" | "h264" => raw.to_string(),
            _ => "auto".to_string(),
        }
    }

    pub fn norm_quality(raw: &str) -> String {
        match raw {
            "light" | "standard" | "high" | "custom" => raw.to_string(),
            _ => "standard".to_string(),
        }
    }

    pub fn norm_audio_scope(raw: &str) -> String {
        match raw {
            "target_process" | "system" => raw.to_string(),
            _ => "target_process".to_string(),
        }
    }

    pub fn effective_fps(&self) -> u32 {
        self.fps.clamp(30, 60)
    }

    pub fn effective_duration_secs(&self) -> Option<u32> {
        match self.duration_mode.as_str() {
            "preset_15s" => Some(15),
            "preset_30s" => Some(30),
            "preset_45s" => Some(45),
            "preset_60s" => Some(60),
            "custom" => Some(self.custom_duration_sec.clamp(61, 3600)),
            "unlimited" => None,
            _ => Some(30),
        }
    }

    /// 設計書 3.4: 30fps 基準値と 60fps 基準値の間を fps に応じて線形補間する
    pub fn compute_video_bitrate_kbps(&self, is_av1: bool) -> u32 {
        let fps = self.effective_fps() as f64;
        let t = (fps - 30.0) / 30.0;
        let (b30, b60) = match (self.quality.as_str(), is_av1) {
            ("light", false) => (3500.0, 5500.0),
            ("light", true) => (2000.0, 3200.0),
            ("standard", false) => (6000.0, 10000.0),
            ("standard", true) => (3500.0, 6000.0),
            ("high", false) => (12000.0, 18000.0),
            ("high", true) => (7000.0, 11000.0),
            ("custom", _) => return self.custom_bitrate_kbps.clamp(1000, 50000),
            (_, false) => (6000.0, 10000.0),
            (_, true) => (3500.0, 6000.0),
        };
        (b30 + (b60 - b30) * t).round() as u32
    }

    pub fn compute_audio_bitrate_kbps(&self) -> u32 {
        match self.quality.as_str() {
            "light" => 128,
            "high" => 256,
            _ => 192,
        }
    }

    pub fn resolve_output_dirs(&self, app_dir: &Path) -> (PathBuf, PathBuf) {
        let trimmed = self.output_dir.trim();
        let rec_dir = if trimmed.is_empty() {
            app_dir.join("recordings")
        } else {
            PathBuf::from(trimmed)
        };
        let replay_dir = rec_dir.join("replays");
        (rec_dir, replay_dir)
    }

    pub fn from_json(v: &Value) -> Self {
        let mut c = RecordingConfig::default();
        if !v.is_object() {
            return c;
        }
        if let Some(s) = v["duration_mode"].as_str() { c.duration_mode = Self::norm_duration_mode(s); }
        if let Some(n) = v["custom_duration_sec"].as_u64() { c.custom_duration_sec = (n as u32).clamp(61, 3600); }
        if let Some(n) = v["fps"].as_u64() { c.fps = (n as u32).clamp(30, 60); }
        if let Some(b) = v["override_game_fps_limit"].as_bool() { c.override_game_fps_limit = b; }
        if let Some(s) = v["codec"].as_str() { c.codec = Self::norm_codec(s); }
        if let Some(b) = v["fallback_to_h264"].as_bool() { c.fallback_to_h264 = b; }
        if let Some(s) = v["ffmpeg_path"].as_str() {
            let t = s.trim();
            c.ffmpeg_path = if t.is_empty() { None } else { Some(t.to_string()) };
        }
        if let Some(s) = v["quality"].as_str() { c.quality = Self::norm_quality(s); }
        if let Some(n) = v["custom_bitrate_kbps"].as_u64() { c.custom_bitrate_kbps = (n as u32).clamp(1000, 50000); }
        if let Some(b) = v["record_audio"].as_bool() { c.record_audio = b; }
        if let Some(s) = v["audio_scope"].as_str() { c.audio_scope = Self::norm_audio_scope(s); }
        if let Some(b) = v["capture_upscaled"].as_bool() { c.capture_upscaled = b; }
        if let Some(s) = v["output_dir"].as_str() { c.output_dir = s.trim().to_string(); }
        if let Some(n) = v["min_free_disk_mb"].as_u64() { c.min_free_disk_mb = n.clamp(128, 102400); }
        if let Some(s) = v["hotkey_record"].as_str() {
            let t = s.trim();
            if !t.is_empty() { c.hotkey_record = t.to_string(); }
        }
        if v["replay_buffer"].is_object() {
            c.replay_buffer = ReplayBufferConfig::from_json(&v["replay_buffer"]);
        }
        c
    }

    pub fn to_value(&self) -> Value {
        let mut m = Map::with_capacity(20);
        m.insert("duration_mode".into(), json!(Self::norm_duration_mode(&self.duration_mode)));
        m.insert("custom_duration_sec".into(), json!(self.custom_duration_sec.clamp(61, 3600)));
        m.insert("fps".into(), json!(self.effective_fps()));
        m.insert("override_game_fps_limit".into(), json!(self.override_game_fps_limit));
        m.insert("codec".into(), json!(Self::norm_codec(&self.codec)));
        m.insert("fallback_to_h264".into(), json!(self.fallback_to_h264));
        m.insert("ffmpeg_path".into(), match &self.ffmpeg_path {
            Some(p) if !p.trim().is_empty() => json!(p.trim()),
            _ => Value::Null,
        });
        m.insert("quality".into(), json!(Self::norm_quality(&self.quality)));
        m.insert("custom_bitrate_kbps".into(), json!(self.custom_bitrate_kbps.clamp(1000, 50000)));
        m.insert("record_audio".into(), json!(self.record_audio));
        m.insert("audio_scope".into(), json!(Self::norm_audio_scope(&self.audio_scope)));
        m.insert("capture_upscaled".into(), json!(self.capture_upscaled));
        m.insert("output_dir".into(), json!(self.output_dir.trim()));
        m.insert("min_free_disk_mb".into(), json!(self.min_free_disk_mb.clamp(128, 102400)));
        m.insert("hotkey_record".into(), json!(self.hotkey_record));
        m.insert("replay_buffer".into(), self.replay_buffer.to_value());
        Value::Object(m)
    }

    pub fn apply_patch(&mut self, v: &Value) -> bool {
        let mut ffmpeg_changed = false;
        if let Some(s) = v["duration_mode"].as_str() { self.duration_mode = Self::norm_duration_mode(s); }
        if let Some(n) = v["custom_duration_sec"].as_u64() { self.custom_duration_sec = (n as u32).clamp(61, 3600); }
        if let Some(n) = v["fps"].as_u64() { self.fps = (n as u32).clamp(30, 60); }
        if let Some(b) = v["override_game_fps_limit"].as_bool() { self.override_game_fps_limit = b; }
        if let Some(s) = v["codec"].as_str() { self.codec = Self::norm_codec(s); }
        if let Some(b) = v["fallback_to_h264"].as_bool() { self.fallback_to_h264 = b; }
        if v.get("ffmpeg_path").is_some() {
            let next = v["ffmpeg_path"].as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            if next != self.ffmpeg_path {
                self.ffmpeg_path = next;
                ffmpeg_changed = true;
            }
        }
        if let Some(s) = v["quality"].as_str() { self.quality = Self::norm_quality(s); }
        if let Some(n) = v["custom_bitrate_kbps"].as_u64() { self.custom_bitrate_kbps = (n as u32).clamp(1000, 50000); }
        if let Some(b) = v["record_audio"].as_bool() { self.record_audio = b; }
        if let Some(s) = v["audio_scope"].as_str() { self.audio_scope = Self::norm_audio_scope(s); }
        if let Some(b) = v["capture_upscaled"].as_bool() { self.capture_upscaled = b; }
        if let Some(s) = v["output_dir"].as_str() { self.output_dir = s.trim().to_string(); }
        if let Some(n) = v["min_free_disk_mb"].as_u64() { self.min_free_disk_mb = n.clamp(128, 102400); }
        if let Some(rb) = v.get("replay_buffer") {
            if rb.is_object() {
                if let Some(b) = rb["enabled"].as_bool() { self.replay_buffer.enabled = b; }
                if let Some(b) = rb["auto_start_on_game_launch"].as_bool() { self.replay_buffer.auto_start_on_game_launch = b; }
                if let Some(s) = rb["duration_mode"].as_str() {
                    self.replay_buffer.duration_mode = ReplayBufferConfig::norm_duration_mode(s);
                }
                if let Some(n) = rb["custom_duration_sec"].as_u64() {
                    self.replay_buffer.custom_duration_sec = (n as u32).clamp(10, 300);
                }
                if let Some(n) = rb["max_memory_mb"].as_u64() {
                    self.replay_buffer.max_memory_mb = (n as u32).clamp(64, 1024);
                }
                if let Some(b) = rb["clear_on_boss_key"].as_bool() {
                    self.replay_buffer.clear_on_boss_key = b;
                }
            }
        }
        ffmpeg_changed
    }
}

/// 4:2:0 (NV12) 要件のため解像度を 2 の倍数へ正規化する（最小 64x64）
pub fn normalize_even_dims(w: u32, h: u32) -> (u32, u32) {
    let ew = (w.max(64)) & !1;
    let eh = (h.max(64)) & !1;
    (ew.max(64), eh.max(64))
}

pub fn sanitize_game_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(32));
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
            if out.len() >= 32 {
                break;
            }
        }
    }
    if out.is_empty() {
        "game".to_string()
    } else {
        out
    }
}

/// 設計書 5.4:
/// 通常: {game_id}_{YYYYMMDD_HHMMSS}_{codec}_{fps}fps.mp4
/// リプレイ: {game_id}_{YYYYMMDD_HHMMSS}_replay{sec}s_{codec}_{fps}fps.mp4
pub fn build_recording_filename(
    game_id: &str,
    stamp_yyyymmdd_hhmmss: &str,
    codec_tag: &str,
    fps: u32,
    replay_secs: Option<u32>,
) -> String {
    let gid = sanitize_game_id(game_id);
    let fps = fps.clamp(30, 60);
    match replay_secs {
        Some(sec) => format!("{gid}_{stamp_yyyymmdd_hhmmss}_replay{sec}s_{codec_tag}_{fps}fps.mp4"),
        None => format!("{gid}_{stamp_yyyymmdd_hhmmss}_{codec_tag}_{fps}fps.mp4"),
    }
}

pub fn current_stamp_compact() -> String {
    unsafe {
        let st = windows::Win32::System::SystemInformation::GetLocalTime();
        format!(
            "{:04}{:02}{:02}_{:02}{:02}{:02}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_config_json_roundtrip_and_clamping() {
        let raw = json!({
            "duration_mode": "custom",
            "custom_duration_sec": 9999,
            "fps": 120,
            "override_game_fps_limit": false,
            "codec": "av1",
            "fallback_to_h264": false,
            "ffmpeg_path": " C:\\tools\\ffmpeg.exe ",
            "quality": "high",
            "custom_bitrate_kbps": 200,
            "record_audio": false,
            "capture_upscaled": false,
            "output_dir": "D:\\Videos",
            "min_free_disk_mb": 10,
            "replay_buffer": {
                "enabled": true,
                "auto_start_on_game_launch": true,
                "duration_mode": "unlimited",
                "custom_duration_sec": 900,
                "max_memory_mb": 4096,
                "clear_on_boss_key": false
            }
        });
        let cfg = RecordingConfig::from_json(&raw);
        assert_eq!(cfg.duration_mode, "custom");
        assert_eq!(cfg.custom_duration_sec, 3600);
        assert_eq!(cfg.fps, 60);
        assert_eq!(cfg.effective_fps(), 60);
        assert_eq!(cfg.gop_frames(), 120);
        assert_eq!(cfg.custom_bitrate_kbps, 1000);
        assert_eq!(cfg.min_free_disk_mb, 128);
        assert_eq!(cfg.ffmpeg_path.as_deref(), Some("C:\\tools\\ffmpeg.exe"));
        // replay_buffer は unlimited を拒否し preset_30s へフォールバック、custom は最大 300 秒
        assert_eq!(cfg.replay_buffer.duration_mode, "preset_30s");
        assert_eq!(cfg.replay_buffer.custom_duration_sec, 300);
        assert_eq!(cfg.replay_buffer.max_memory_mb, 1024);

        let rt = RecordingConfig::from_json(&cfg.to_value());
        assert_eq!(rt, cfg);

        let empty = RecordingConfig::from_json(&Value::Null);
        assert_eq!(empty, RecordingConfig::default());
        assert_eq!(empty.effective_fps(), 30);
        assert_eq!(empty.effective_duration_secs(), Some(30));
    }

    #[test]
    fn bitrate_interpolation_and_filenames() {
        let mut cfg = RecordingConfig::default();
        cfg.quality = "standard".into();
        cfg.fps = 30;
        assert_eq!(cfg.compute_video_bitrate_kbps(false), 6000);
        assert_eq!(cfg.compute_video_bitrate_kbps(true), 3500);
        cfg.fps = 45;
        assert_eq!(cfg.compute_video_bitrate_kbps(false), 8000);
        assert_eq!(cfg.compute_video_bitrate_kbps(true), 4750);
        cfg.fps = 60;
        assert_eq!(cfg.compute_video_bitrate_kbps(false), 10000);
        assert_eq!(cfg.compute_video_bitrate_kbps(true), 6000);
        assert_eq!(cfg.gop_frames(), 120);

        assert_eq!(normalize_even_dims(1281, 721), (1280, 720));
        assert_eq!(normalize_even_dims(15, 19), (64, 64));

        assert_eq!(
            build_recording_filename("aigis", "20261127_233015", "av1", 60, None),
            "aigis_20261127_233015_av1_60fps.mp4"
        );
        assert_eq!(
            build_recording_filename("aigis", "20261127_233520", "h264", 45, Some(30)),
            "aigis_20261127_233520_replay30s_h264_45fps.mp4"
        );
    }
}
