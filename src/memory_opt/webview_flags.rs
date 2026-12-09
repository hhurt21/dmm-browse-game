//! 施策1・施策4：DPI 1.0 描画 / V8 ヒープ上限 / スペアレンダラー抑止 / 非表示スロットリングの引数とAPI。
//!
//! DPI 1.0 は `--force-device-scale-factor=1`（環境全体・ランチャーの文字まで小さくなり、
//! 別枠ウィンドウの子プロセスと引数が食い違うと起動に失敗する）ではなく、
//! ゲームの WebView2 だけに公式 API `ICoreWebView2Controller3::RasterizationScale = 1.0` を当てる。
//! 効果（Canvas 内部バッファが devicePixelRatio=1 で確保される）は同じで、ゲーム別に即時切り替えられる。

use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller3;
use windows::core::Interface;
use wry::{WebView, WebViewExtWindows};

use super::config::MemoryOptConfig;

/// 既存の `--disable-features=` に足すフィーチャー名
pub fn extra_disabled_features(cfg: &MemoryOptConfig) -> Vec<&'static str> {
    if cfg.disable_spare_renderer {
        vec!["SpareRendererForSitePerProcess"]
    } else {
        Vec::new()
    }
}

/// `--js-flags=--max-old-space-size=<MB>`（0 のときは付けない）
pub fn js_flags_arg(cfg: &MemoryOptConfig) -> Option<String> {
    let mb = super::config::clamp_v8_heap_mb(cfg.v8_max_old_space_mb as u64);
    (mb > 0).then(|| format!("--js-flags=--max-old-space-size={mb}"))
}

/// 裏で放置周回を止めない（keep_bg_active）ゲームが 1 つも無いときだけ、
/// Chromium 標準の「隠れた窓の描画を休ませる」を活かす
pub fn keep_occluded_unthrottled(global_keep_bg: bool, any_game_keeps_bg: bool) -> bool {
    global_keep_bg || any_game_keeps_bg
}

/// ゲームの WebView2 の描画倍率を設定する。`factor` は OS の倍率に対する倍数
/// （0.0 = 1.0 固定の省メモリ・1.0 = OS の倍率・1.5 / 2.0 = 高 DPI スーパーサンプリング）。
/// 戻り値は「ページの CSS px ÷ ウィンドウの論理 px」（ゲーム側の拡大率・UI 倍率の補正に使う）。
pub fn apply_rasterization(webview: &WebView, factor: f64, window_dpi: f64) -> f64 {
    let dpi = window_dpi.max(0.5);
    let target = if factor <= 0.0 { 1.0 } else { dpi * factor };
    let want_force = (target - dpi).abs() > 0.001;
    unsafe {
        if let Ok(c3) = webview.controller().cast::<ICoreWebView2Controller3>() {
            if want_force {
                if c3.SetShouldDetectMonitorScaleChanges(false).is_ok() && c3.SetRasterizationScale(target).is_ok() {
                    return dpi / target;
                }
                // 失敗したら OS 任せへ戻す（表示倍率が食い違わないように）
                let _ = c3.SetShouldDetectMonitorScaleChanges(true);
                let _ = c3.SetRasterizationScale(dpi);
            } else {
                let _ = c3.SetShouldDetectMonitorScaleChanges(true);
                let _ = c3.SetRasterizationScale(dpi);
            }
        }
    }
    1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_flags_respect_floor_and_unlimited() {
        let mut c = MemoryOptConfig::default();
        assert_eq!(js_flags_arg(&c).as_deref(), Some("--js-flags=--max-old-space-size=1536"));
        c.v8_max_old_space_mb = 300;
        assert_eq!(js_flags_arg(&c).as_deref(), Some("--js-flags=--max-old-space-size=1024"));
        c.v8_max_old_space_mb = 0;
        assert!(js_flags_arg(&c).is_none());
    }

    #[test]
    fn spare_renderer_feature_toggle() {
        let mut c = MemoryOptConfig::default();
        assert_eq!(extra_disabled_features(&c), vec!["SpareRendererForSitePerProcess"]);
        c.disable_spare_renderer = false;
        assert!(extra_disabled_features(&c).is_empty());
    }
}
