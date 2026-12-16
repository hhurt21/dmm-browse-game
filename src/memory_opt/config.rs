//! 省メモリ＆低負荷チューニング（v0.7.0）の設定とプリセット展開・安全下限クランプ。

use serde_json::Value;

/// V8 ヒープ上限の安全下限（これ未満は演出中の Stop-the-World GC 連発を招くため絞らない）
pub const V8_HEAP_MIN_MB: u32 = 1024;
pub const V8_HEAP_RECOMMENDED_MB: u32 = 2048;
pub const V8_HEAP_LOW_MEM_MB: u32 = 1280;
const V8_HEAP_MAX_MB: u32 = 8192;

/// 裏へ回したゲームのメモリを Windows へ返すまでの秒数。
/// 返したメモリは表に戻したときに読み戻すので、すぐ戻す使い方でクリックが重くならないよう長めにする
pub const TRIM_DELAY_DEFAULT_SECS: u64 = 120;
pub const TRIM_DELAY_MIN_SECS: u64 = 60;

/// 裏ゲームを完全一時停止（Stage 2）するまでの非表示継続時間
pub const SUSPEND_AFTER_SECS: u64 = 30;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryOptConfig {
    /// ゲーム画面だけ描画倍率 1.0 で描く（高 DPI 環境で Canvas の内部バッファ膨張を防ぐ）
    pub force_dpi_1x: bool,
    /// 0 = 未指定（V8 既定に任せる）。それ以外は 1024 以上にクランプ
    pub v8_max_old_space_mb: u32,
    pub disable_spare_renderer: bool,
    pub background_trim_working_set: bool,
    pub background_trim_delay_sec: u64,
    pub background_eco_qos: bool,
    /// #57：Windows がメモリ不足を知らせたら、裏のゲームを待たずに省メモリにする（既定 OFF）
    pub low_memory_watchdog: bool,
    pub multiview_inactive_eco_qos: bool,
    pub ondemand_ui_webview: bool,
    /// F9 設定は各ページ内に描くため専用 WebView2 はない。互換のため値だけ保持する
    pub ondemand_f9_dispose_sec: u64,
    pub ondemand_launcher_dispose_sec: u64,
    /// Multi-View で 2 タイル以上表示中にリプレイバッファを始めるときの FPS 上限（0 = 制限なし）
    pub multiview_replay_fps_cap: u32,
}

impl Default for MemoryOptConfig {
    fn default() -> Self {
        MemoryOptConfig {
            force_dpi_1x: true,
            v8_max_old_space_mb: V8_HEAP_RECOMMENDED_MB,
            disable_spare_renderer: true,
            background_trim_working_set: true,
            background_trim_delay_sec: TRIM_DELAY_DEFAULT_SECS,
            background_eco_qos: true,
            low_memory_watchdog: false,
            multiview_inactive_eco_qos: false,
            ondemand_ui_webview: true,
            ondemand_f9_dispose_sec: 10,
            ondemand_launcher_dispose_sec: 30,
            multiview_replay_fps_cap: 30,
        }
    }
}

pub fn clamp_v8_heap_mb(n: u64) -> u32 {
    if n == 0 {
        0
    } else {
        (n.min(V8_HEAP_MAX_MB as u64) as u32).max(V8_HEAP_MIN_MB)
    }
}

impl MemoryOptConfig {
    pub fn from_json(v: &Value) -> Self {
        let mut c = MemoryOptConfig::default();
        if !v.is_object() {
            return c;
        }
        if let Some(b) = v["force_dpi_1x"].as_bool() { c.force_dpi_1x = b; }
        if let Some(n) = v["v8_max_old_space_mb"].as_u64() { c.v8_max_old_space_mb = clamp_v8_heap_mb(n); }
        if let Some(b) = v["disable_spare_renderer"].as_bool() { c.disable_spare_renderer = b; }
        if let Some(b) = v["background_trim_working_set"].as_bool() { c.background_trim_working_set = b; }
        if let Some(n) = v["background_trim_delay_sec"].as_u64() { c.background_trim_delay_sec = n.clamp(TRIM_DELAY_MIN_SECS, 600); }
        if let Some(b) = v["background_eco_qos"].as_bool() { c.background_eco_qos = b; }
        if let Some(b) = v["low_memory_watchdog"].as_bool() { c.low_memory_watchdog = b; }
        if let Some(b) = v["multiview_inactive_eco_qos"].as_bool() { c.multiview_inactive_eco_qos = b; }
        if let Some(b) = v["ondemand_ui_webview"].as_bool() { c.ondemand_ui_webview = b; }
        if let Some(n) = v["ondemand_f9_dispose_sec"].as_u64() { c.ondemand_f9_dispose_sec = n.clamp(5, 3600); }
        if let Some(n) = v["ondemand_launcher_dispose_sec"].as_u64() { c.ondemand_launcher_dispose_sec = n.clamp(10, 3600); }
        if let Some(n) = v["multiview_replay_fps_cap"].as_u64() {
            c.multiview_replay_fps_cap = if n == 0 { 0 } else { n.clamp(15, 60) as u32 };
        }
        c
    }

    pub fn to_value(&self) -> Value {
        json!({
            "force_dpi_1x": self.force_dpi_1x,
            "v8_max_old_space_mb": self.v8_max_old_space_mb,
            "disable_spare_renderer": self.disable_spare_renderer,
            "background_trim_working_set": self.background_trim_working_set,
            "background_trim_delay_sec": self.background_trim_delay_sec,
            "background_eco_qos": self.background_eco_qos,
            "low_memory_watchdog": self.low_memory_watchdog,
            "multiview_inactive_eco_qos": self.multiview_inactive_eco_qos,
            "ondemand_ui_webview": self.ondemand_ui_webview,
            "ondemand_f9_dispose_sec": self.ondemand_f9_dispose_sec,
            "ondemand_launcher_dispose_sec": self.ondemand_launcher_dispose_sec,
            "multiview_replay_fps_cap": self.multiview_replay_fps_cap,
        })
    }

    /// 設計書 5.1 の表どおりに F9 プリセットへ連動させる
    pub fn apply_preset(&mut self, name: &str) {
        match name {
            "recommended" => {
                self.force_dpi_1x = true;
                self.v8_max_old_space_mb = V8_HEAP_RECOMMENDED_MB;
                self.disable_spare_renderer = true;
                self.background_trim_working_set = true;
                self.background_eco_qos = true;
                self.ondemand_ui_webview = true;
                self.multiview_inactive_eco_qos = false;
            }
            "low_mem" => {
                self.force_dpi_1x = true;
                self.v8_max_old_space_mb = V8_HEAP_LOW_MEM_MB;
                self.disable_spare_renderer = true;
                self.background_trim_working_set = true;
                self.background_eco_qos = true;
                self.ondemand_ui_webview = true;
                self.multiview_inactive_eco_qos = false;
            }
            "ultra_light" => {
                self.force_dpi_1x = true;
                self.v8_max_old_space_mb = 0;
                self.disable_spare_renderer = true;
                self.background_trim_working_set = false;
                self.background_eco_qos = false;
                self.ondemand_ui_webview = true;
                self.multiview_inactive_eco_qos = false;
            }
            _ => {}
        }
    }

    pub fn background_light_enabled(&self) -> bool {
        self.background_trim_working_set || self.background_eco_qos
    }
}

/// ゲーム個別の上書き（games.json の `memory_opt`）
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameMemoryOpt {
    pub force_dpi_1x: Option<bool>,
    /// Stage 2（非表示 30 秒後の TrySuspend）を許可する。周回放置系があるため既定 false
    pub allow_background_suspend: bool,
}

impl GameMemoryOpt {
    #[cfg(test)]
    pub fn is_default(&self) -> bool {
        self.force_dpi_1x.is_none() && !self.allow_background_suspend
    }

    pub fn from_json(v: &Value) -> Self {
        GameMemoryOpt {
            force_dpi_1x: v["force_dpi_1x"].as_bool(),
            allow_background_suspend: v["allow_background_suspend"].as_bool().unwrap_or(false),
        }
    }

    pub fn to_value(&self) -> Value {
        json!({
            "force_dpi_1x": self.force_dpi_1x,
            "allow_background_suspend": self.allow_background_suspend,
        })
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v8_heap_is_clamped_to_safe_floor() {
        assert_eq!(clamp_v8_heap_mb(0), 0);
        assert_eq!(clamp_v8_heap_mb(256), V8_HEAP_MIN_MB);
        assert_eq!(clamp_v8_heap_mb(1023), V8_HEAP_MIN_MB);
        assert_eq!(clamp_v8_heap_mb(1280), 1280);
        assert_eq!(clamp_v8_heap_mb(99_999), 8192);
        let c = MemoryOptConfig::from_json(&json!({ "v8_max_old_space_mb": 512 }));
        assert_eq!(c.v8_max_old_space_mb, V8_HEAP_MIN_MB);
    }

    #[test]
    fn missing_or_old_json_falls_back_to_defaults() {
        assert_eq!(MemoryOptConfig::from_json(&Value::Null), MemoryOptConfig::default());
        let c = MemoryOptConfig::from_json(&json!({ "background_eco_qos": false, "unknown_future_key": 1 }));
        assert!(!c.background_eco_qos);
        assert!(c.force_dpi_1x);
        assert_eq!(c.background_trim_delay_sec, TRIM_DELAY_DEFAULT_SECS);
    }

    #[test]
    fn roundtrip_json() {
        let mut c = MemoryOptConfig::default();
        c.v8_max_old_space_mb = 1280;
        c.multiview_inactive_eco_qos = true;
        c.background_trim_delay_sec = 1;
        let back = MemoryOptConfig::from_json(&c.to_value());
        assert_eq!(back.v8_max_old_space_mb, 1280);
        assert!(back.multiview_inactive_eco_qos);
        // 短すぎると、表に戻した直後のクリックがメモリの読み戻しで重くなるため下限へ戻す
        assert_eq!(back.background_trim_delay_sec, TRIM_DELAY_MIN_SECS);
    }

    #[test]
    fn presets_follow_design_table() {
        let mut c = MemoryOptConfig::default();
        c.apply_preset("low_mem");
        assert_eq!(c.v8_max_old_space_mb, 1280);
        assert!(c.background_light_enabled());
        c.apply_preset("ultra_light");
        assert_eq!(c.v8_max_old_space_mb, 0);
        assert!(!c.background_light_enabled());
        assert!(c.force_dpi_1x && c.disable_spare_renderer && c.ondemand_ui_webview);
        c.apply_preset("recommended");
        assert_eq!(c.v8_max_old_space_mb, 2048);
        assert!(!c.multiview_inactive_eco_qos);
    }

    #[test]
    fn game_override_roundtrip() {
        let g = GameMemoryOpt { force_dpi_1x: Some(false), allow_background_suspend: true };
        assert_eq!(GameMemoryOpt::from_json(&g.to_value()), g);
        assert!(GameMemoryOpt::from_json(&Value::Null).is_default());
    }
}
