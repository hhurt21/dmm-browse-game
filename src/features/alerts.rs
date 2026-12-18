//! #6 画面・音声の変化アラート（周回完了・エラー・ボス出現の通知）。
//!
//! - 画面：ゲーム画面の指定範囲だけを小さく撮り（WebView2 の撮影 API）、平均色が最初と大きく変わったら通知
//! - 音声：WebView2 公式 API `IsDocumentPlayingAudio` で「無音 → 音が鳴った」を検知
//! - 通知：Windows の通知（タスクトレイ）と、設定したときだけ Discord Webhook
//!
//! ゲームの DOM・通信には一切触れない。

use serde_json::Value;
use tao::event_loop::EventLoopProxy;
use webview2_com::CallDevToolsProtocolMethodCompletedHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use windows::core::HSTRING;

use crate::session::UserEvent;

#[derive(Clone, Debug, PartialEq)]
pub struct AlertRule {
    /// GameEntry::key()。"*" なら全ゲーム
    pub game_key: String,
    /// "color" / "audio"
    pub kind: String,
    /// color のときの範囲（ゲーム画面に対する割合）
    pub rect: [f32; 4],
    /// 色の変化の大きさ（0〜1。RGB 距離 / √3）
    pub threshold: f32,
    pub label: String,
    pub enabled: bool,
    pub cooldown_sec: u64,
    /// 改善案：image のときの見本（GRID×GRID×RGB。空なら最初に撮った見た目を覚える）
    pub reference: Vec<u8>,
}

/// 改善案：見た目の見張りで比べる細かさ（16×16 の平均色）
pub const GRID: usize = 16;

/// 撮った画像を GRID×GRID の平均色にする
pub fn grid_of(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let mut out = vec![0u8; GRID * GRID * 3];
    if w == 0 || h == 0 || rgb.len() < w * h * 3 {
        return out;
    }
    for gy in 0..GRID {
        for gx in 0..GRID {
            let (x0, x1) = (gx * w / GRID, ((gx + 1) * w / GRID).max(gx * w / GRID + 1).min(w));
            let (y0, y1) = (gy * h / GRID, ((gy + 1) * h / GRID).max(gy * h / GRID + 1).min(h));
            let mut s = [0u64; 3];
            let mut n = 0u64;
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * w + x) * 3;
                    s[0] += rgb[i] as u64;
                    s[1] += rgb[i + 1] as u64;
                    s[2] += rgb[i + 2] as u64;
                    n += 1;
                }
            }
            let o = (gy * GRID + gx) * 3;
            for c in 0..3 {
                out[o + c] = (s[c] / n.max(1)) as u8;
            }
        }
    }
    out
}

/// 2 つの見た目の違い（0 = 同じ 〜 1 = まったく違う）
pub fn grid_diff(a: &[u8], b: &[u8]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 1.0;
    }
    let s: u64 = a.iter().zip(b).map(|(x, y)| (*x as i32 - *y as i32).unsigned_abs() as u64).sum();
    s as f32 / (a.len() as f32 * 255.0)
}

/// 見た目：見本と同じになった瞬間だけ知らせる（最初の 1 回は今の状態を覚えるだけ）
#[derive(Debug, Default, Clone)]
pub struct ImageWatch {
    pub matched: Option<bool>,
    pub last_fire_secs: Option<u64>,
}

impl ImageWatch {
    pub fn feed(&mut self, diff: f32, threshold: f32, now_secs: u64, cooldown: u64) -> bool {
        let m = diff <= threshold;
        let prev = self.matched.replace(m);
        let cool = self.last_fire_secs.map(|t| now_secs.saturating_sub(t) >= cooldown).unwrap_or(true);
        if prev == Some(false) && m && cool {
            self.last_fire_secs = Some(now_secs);
            return true;
        }
        false
    }
}

impl AlertRule {
    pub fn from_json(v: &Value) -> Option<Self> {
        let kind = match v["kind"].as_str()? {
            "color" => "color",
            "audio" => "audio",
            "image" => "image",
            _ => return None,
        }
        .to_string();
        let game_key = v["game_key"].as_str().unwrap_or("*").trim().to_string();
        let r: Vec<f32> = v["rect"].as_array().map(|a| a.iter().filter_map(|x| x.as_f64().map(|n| n as f32)).collect()).unwrap_or_default();
        let rect = if r.len() == 4 {
            [r[0].clamp(0.0, 1.0), r[1].clamp(0.0, 1.0), r[2].clamp(0.01, 1.0), r[3].clamp(0.01, 1.0)]
        } else {
            [0.0, 0.0, 1.0, 1.0]
        };
        Some(AlertRule {
            game_key: if game_key.is_empty() { "*".into() } else { game_key },
            rect,
            threshold: v["threshold"].as_f64().map(|n| n as f32).unwrap_or(if kind == "image" { 0.08 } else { 0.18 }).clamp(0.02, 0.9),
            label: v["label"].as_str().unwrap_or("").chars().take(60).collect(),
            enabled: v["enabled"].as_bool().unwrap_or(true),
            cooldown_sec: v["cooldown_sec"].as_u64().unwrap_or(60).clamp(10, 3600),
            reference: v["ref"].as_str().and_then(crate::codec::base64_decode).filter(|b| b.len() == GRID * GRID * 3).unwrap_or_default(),
            kind,
        })
    }

    pub fn to_value(&self) -> Value {
        json!({
            "game_key": self.game_key, "kind": self.kind, "rect": self.rect, "threshold": self.threshold,
            "label": self.label, "enabled": self.enabled, "cooldown_sec": self.cooldown_sec,
            "ref": if self.reference.is_empty() { Value::Null } else { json!(crate::codec::base64_encode(&self.reference)) },
        })
    }

    pub fn applies_to(&self, game_key: &str) -> bool {
        self.enabled && (self.game_key == "*" || self.game_key == game_key)
    }
}

/// Discord の Webhook URL だけを受け付ける（他の宛先へ送らない）
pub fn sanitize_webhook(s: &str) -> String {
    let t = s.trim();
    let ok = (t.starts_with("https://discord.com/api/webhooks/") || t.starts_with("https://discordapp.com/api/webhooks/"))
        && t.len() < 300
        && !t.contains(char::is_whitespace);
    if ok { t.to_string() } else { String::new() }
}

pub fn color_distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
    d / 3f32.sqrt()
}

/// ルール 1 つ分の状態：最初の色を基準にし、変わったら 1 回通知 → 元に戻るまで次は出さない
#[derive(Debug, Default, Clone)]
pub struct ColorWatch {
    pub baseline: Option<[f32; 3]>,
    pub fired: bool,
    pub last_fire_secs: Option<u64>,
}

impl ColorWatch {
    pub fn feed(&mut self, rgb: [f32; 3], threshold: f32, now_secs: u64, cooldown: u64) -> bool {
        let Some(base) = self.baseline else {
            self.baseline = Some(rgb);
            return false;
        };
        let changed = color_distance(base, rgb) >= threshold;
        if !changed {
            self.fired = false;
            return false;
        }
        let cool = self.last_fire_secs.map(|t| now_secs.saturating_sub(t) >= cooldown).unwrap_or(true);
        if !self.fired && cool {
            self.fired = true;
            self.last_fire_secs = Some(now_secs);
            return true;
        }
        false
    }
}

/// 音：無音 → 音ありの立ち上がりだけを拾う
#[derive(Debug, Default, Clone)]
pub struct AudioWatch {
    pub last: Option<bool>,
    pub last_fire_secs: Option<u64>,
}

impl AudioWatch {
    pub fn feed(&mut self, playing: bool, now_secs: u64, cooldown: u64) -> bool {
        let prev = self.last.replace(playing);
        let rising = prev == Some(false) && playing;
        let cool = self.last_fire_secs.map(|t| now_secs.saturating_sub(t) >= cooldown).unwrap_or(true);
        if rising && cool {
            self.last_fire_secs = Some(now_secs);
            return true;
        }
        false
    }
}

pub fn is_playing_audio(core: &ICoreWebView2) -> Option<bool> {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_8;
    use windows::core::{Interface, BOOL};
    unsafe {
        let c8 = core.cast::<ICoreWebView2_8>().ok()?;
        let mut b = BOOL(0);
        c8.IsDocumentPlayingAudio(&mut b).ok()?;
        Some(b.as_bool())
    }
}

/// ゲーム画面（[data-ap-game] の表示位置）の中の指定範囲を縮小して撮り、平均色を別スレッドで求める
pub fn probe_color(core: &ICoreWebView2, sid: usize, rule: usize, rect: [f32; 4], proxy: EventLoopProxy<UserEvent>) {
    probe_region(core, sid, rule, rect, proxy, false);
}

/// 改善案：見た目の見張り。範囲を GRID×GRID の平均色にして返す
pub fn probe_image(core: &ICoreWebView2, sid: usize, rule: usize, rect: [f32; 4], proxy: EventLoopProxy<UserEvent>) {
    probe_region(core, sid, rule, rect, proxy, true);
}

fn probe_region(core: &ICoreWebView2, sid: usize, rule: usize, rect: [f32; 4], proxy: EventLoopProxy<UserEvent>, as_grid: bool) {
    let expr = r#"(()=>{const g=document.querySelector('[data-ap-game]');if(!g)return null;const r=g.getBoundingClientRect();return JSON.stringify([r.left,r.top,r.width,r.height]);})()"#;
    let core2 = core.clone();
    let px = proxy.clone();
    let h = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |res, json| {
        if res.is_err() {
            return Ok(());
        }
        let Some(gr) = serde_json::from_str::<Value>(&json)
            .ok()
            .and_then(|v| v["result"]["value"].as_str().map(str::to_string))
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_f64()).collect::<Vec<f64>>()))
            .filter(|a| a.len() == 4 && a[2] > 8.0 && a[3] > 8.0)
        else {
            return Ok(());
        };
        let x = gr[0] + gr[2] * rect[0] as f64;
        let y = gr[1] + gr[3] * rect[1] as f64;
        let w = (gr[2] * rect[2] as f64).max(4.0);
        let hh = (gr[3] * rect[3] as f64).max(4.0);
        let scale = (64.0 / w.max(hh)).clamp(0.02, 1.0);
        let params = json!({
            "format": "png", "fromSurface": true,
            "clip": { "x": x, "y": y, "width": w, "height": hh, "scale": scale }
        })
        .to_string();
        let px2 = px.clone();
        let h2 = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |res2, json2| {
            if res2.is_ok() {
                std::thread::spawn(move || {
                    let rgb = serde_json::from_str::<Value>(&json2)
                        .ok()
                        .and_then(|v| crate::codec::base64_decode(v["data"].as_str()?))
                        .and_then(|png| crate::codec::decode_png_rgb(&png));
                    if let Some((w, h, px_rgb)) = rgb.as_ref().filter(|_| as_grid) {
                        let grid = grid_of(*w, *h, px_rgb);
                        let _ = px2.send_event(UserEvent::Feature(super::FeatureEvent::AlertImage { sid, rule, grid }));
                    } else if let Some((w, h, px_rgb)) = rgb {
                        let n = (w * h).max(1) as f32;
                        let mut s = [0f32; 3];
                        for p in px_rgb.as_chunks::<3>().0 {
                            s[0] += p[0] as f32;
                            s[1] += p[1] as f32;
                            s[2] += p[2] as f32;
                        }
                        let avg = [s[0] / n / 255.0, s[1] / n / 255.0, s[2] / n / 255.0];
                        let _ = px2.send_event(UserEvent::Feature(super::FeatureEvent::AlertColor { sid, rule, rgb: avg }));
                    }
                });
            }
            Ok(())
        }));
        unsafe {
            let _ = core2.CallDevToolsProtocolMethod(&HSTRING::from("Page.captureScreenshot"), &HSTRING::from(params), &h2);
        }
        Ok(())
    }));
    let p = json!({ "expression": expr, "returnByValue": true }).to_string();
    unsafe {
        let _ = core.CallDevToolsProtocolMethod(&HSTRING::from("Runtime.evaluate"), &HSTRING::from(p), &h);
    }
}

/// Discord Webhook へ短い文を送る（別スレッド・失敗しても何もしない）
pub fn post_webhook(url: String, content: String) {
    if sanitize_webhook(&url).is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let body = json!({ "content": content.chars().take(1800).collect::<String>() }).to_string();
        let _ = winhttp_post_json(&url, &body);
    });
}

fn winhttp_post_json(url: &str, body: &str) -> Result<u32, String> {
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::*;
    let rest = url.strip_prefix("https://").ok_or("https only")?;
    let (host, path) = rest.split_once('/').ok_or("bad url")?;
    let host_w: Vec<u16> = host.encode_utf16().chain(Some(0)).collect();
    let path_w: Vec<u16> = format!("/{path}").encode_utf16().chain(Some(0)).collect();
    let verb: Vec<u16> = "POST".encode_utf16().chain(Some(0)).collect();
    let agent: Vec<u16> = "BrowserGameLauncher".encode_utf16().chain(Some(0)).collect();
    let headers: Vec<u16> = "Content-Type: application/json\r\n".encode_utf16().collect();
    unsafe {
        let ses = WinHttpOpen(PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0);
        if ses.is_null() {
            return Err("open".into());
        }
        let con = WinHttpConnect(ses, PCWSTR(host_w.as_ptr()), INTERNET_DEFAULT_HTTPS_PORT, 0);
        let mut status = 0u32;
        if !con.is_null() {
            let req = WinHttpOpenRequest(con, PCWSTR(verb.as_ptr()), PCWSTR(path_w.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE);
            if !req.is_null() {
                let ok = WinHttpSendRequest(req, Some(&headers), Some(body.as_ptr() as *const _), body.len() as u32, body.len() as u32, 0).is_ok()
                    && WinHttpReceiveResponse(req, std::ptr::null_mut()).is_ok();
                if ok {
                    let mut len = std::mem::size_of::<u32>() as u32;
                    let _ = WinHttpQueryHeaders(
                        req,
                        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                        PCWSTR::null(),
                        Some(&mut status as *mut u32 as *mut _),
                        &mut len,
                        std::ptr::null_mut(),
                    );
                }
                let _ = WinHttpCloseHandle(req);
            }
            let _ = WinHttpCloseHandle(con);
        }
        let _ = WinHttpCloseHandle(ses);
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_watch_fires_when_look_returns() {
        let red: Vec<u8> = (0..32 * 32).flat_map(|_| [200u8, 20, 20]).collect();
        let blue: Vec<u8> = (0..32 * 32).flat_map(|_| [20u8, 20, 200]).collect();
        let gr = grid_of(32, 32, &red);
        let gb = grid_of(32, 32, &blue);
        assert_eq!(gr.len(), GRID * GRID * 3);
        assert!(grid_diff(&gr, &gr) < 0.001);
        assert!(grid_diff(&gr, &gb) > 0.3);
        let mut w = ImageWatch::default();
        assert!(!w.feed(grid_diff(&gr, &gr), 0.08, 0, 60), "最初は覚えるだけ");
        assert!(!w.feed(grid_diff(&gr, &gb), 0.08, 10, 60));
        assert!(w.feed(grid_diff(&gr, &gr), 0.08, 20, 60), "見本の見た目に戻ったら知らせる");
        assert!(!w.feed(grid_diff(&gr, &gr), 0.08, 30, 60), "同じ見た目のままは 1 回だけ");
        let r = AlertRule::from_json(&json!({ "kind": "image", "rect": [0, 0, 0.5, 0.5] })).unwrap();
        assert!((r.threshold - 0.08).abs() < 1e-6);
        let mut r2 = r.clone();
        r2.reference = gr.clone();
        assert_eq!(AlertRule::from_json(&r2.to_value()).unwrap().reference, gr);
    }

    #[test]
    fn webhook_only_discord() {
        assert_eq!(sanitize_webhook(" https://discord.com/api/webhooks/1/abc "), "https://discord.com/api/webhooks/1/abc");
        assert_eq!(sanitize_webhook("https://evil.example/api/webhooks/1"), "");
        assert_eq!(sanitize_webhook("http://discord.com/api/webhooks/1/a"), "");
    }

    #[test]
    fn color_watch_fires_once_until_back_to_baseline() {
        let mut w = ColorWatch::default();
        assert!(!w.feed([0.1, 0.1, 0.1], 0.18, 0, 60), "最初は基準を覚えるだけ");
        assert!(!w.feed([0.12, 0.1, 0.1], 0.18, 2, 60));
        assert!(w.feed([0.9, 0.9, 0.9], 0.18, 4, 60));
        assert!(!w.feed([0.9, 0.9, 0.9], 0.18, 6, 60), "変わったままなら 1 回だけ");
        assert!(!w.feed([0.1, 0.1, 0.1], 0.18, 8, 60));
        assert!(!w.feed([0.9, 0.9, 0.9], 0.18, 10, 60), "クールダウン中");
        w.feed([0.1, 0.1, 0.1], 0.18, 70, 60);
        assert!(w.feed([0.9, 0.9, 0.9], 0.18, 72, 60));
    }

    #[test]
    fn audio_watch_rising_edge() {
        let mut a = AudioWatch::default();
        assert!(!a.feed(true, 0, 30), "起動時に鳴っていても通知しない");
        assert!(!a.feed(false, 2, 30));
        assert!(a.feed(true, 4, 30));
        assert!(!a.feed(false, 6, 30));
        assert!(!a.feed(true, 8, 30), "クールダウン");
    }

    #[test]
    fn rule_json() {
        let r = AlertRule::from_json(&json!({"kind":"color","rect":[0.1,0.2,0.3,0.4],"label":"周回完了"})).unwrap();
        assert_eq!(r.game_key, "*");
        assert!(r.applies_to("any"));
        assert_eq!(AlertRule::from_json(&r.to_value()), Some(r));
        assert!(AlertRule::from_json(&json!({"kind":"smell"})).is_none());
    }
}
