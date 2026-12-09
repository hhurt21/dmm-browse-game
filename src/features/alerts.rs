//! #6 画面・音声の変化アラート（周回完了・エラー・ボス出現の通知）。
//!
//! - 画面：ゲーム画面の指定範囲だけを小さく撮り（WebView2 の撮影 API）、平均色が最初と大きく変わったら通知
//! - 音声：WebView2 公式 API `IsDocumentPlayingAudio` で「無音 → 音が鳴った」を検知
//! - 通知：Windows の通知（タスクトレイ）と、設定したときだけ Discord Webhook
//!
//! ゲームの DOM・通信には一切触れない。

use serde_json::{json, Value};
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
}

impl AlertRule {
    pub fn from_json(v: &Value) -> Option<Self> {
        let kind = match v["kind"].as_str()? {
            "color" => "color",
            "audio" => "audio",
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
            kind,
            rect,
            threshold: v["threshold"].as_f64().map(|n| n as f32).unwrap_or(0.18).clamp(0.03, 0.9),
            label: v["label"].as_str().unwrap_or("").chars().take(60).collect(),
            enabled: v["enabled"].as_bool().unwrap_or(true),
            cooldown_sec: v["cooldown_sec"].as_u64().unwrap_or(60).clamp(10, 3600),
        })
    }

    pub fn to_value(&self) -> Value {
        json!({
            "game_key": self.game_key, "kind": self.kind, "rect": self.rect, "threshold": self.threshold,
            "label": self.label, "enabled": self.enabled, "cooldown_sec": self.cooldown_sec,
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
            .and_then(|s| serde_json::from_str::<Vec<f64>>(&s).ok())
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
                    if let Some((w, h, px_rgb)) = rgb {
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
    let agent: Vec<u16> = "PlayCockpit".encode_utf16().chain(Some(0)).collect();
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
