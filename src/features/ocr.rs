//! #5 Windows 標準 OCR（Windows.Media.Ocr）で、選んだ範囲の文字を読み取ってクリップボードへ入れる。
//! 外部のモデルは使わない。日本語の読み取りには Windows の日本語 OCR（言語パック）が必要。

use windows::core::HSTRING;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};

const CF_UNICODETEXT: u32 = 13;

/// WinRT（MTA）をプロセスが終わるまで生かしておく。
/// これが無いと、ある呼び出しの RoUninitialize で MTA が最後の利用者を失って片付けられ、
/// キャッシュ済みの OcrEngine ファクトリが解放済みの DLL を指したまま残り、次の OCR が 0xC0000005 で落ちる。
fn keep_mta_alive() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let _ = CoIncrementMTAUsage();
    });
}

/// RGB（幅×高さ×3）から文字を読む。小さい範囲は 2 倍に拡大してから読む（細かい数字の読み落とし対策）
pub fn recognize_rgb(w: u32, h: u32, rgb: &[u8]) -> Result<String, String> {
    let Some(min_bytes) = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(3)) else {
        return Err("画像サイズが大きすぎます".into());
    };
    if w < 4 || h < 4 || rgb.len() < min_bytes {
        return Err("範囲が小さすぎます".into());
    }
    let (w2, h2, src) = if w < 600 {
        upscale2_checked(w, h, rgb).ok_or_else(|| "画像サイズが大きすぎます".to_string())?
    } else {
        (w, h, rgb[..min_bytes].to_vec())
    };
    let Some(bgra_len) = (w2 as usize).checked_mul(h2 as usize).and_then(|n| n.checked_mul(4)) else {
        return Err("画像サイズが大きすぎます".into());
    };
    let mut bgra = Vec::with_capacity(bgra_len);
    for p in src.as_chunks::<3>().0 {
        bgra.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    keep_mta_alive();
    unsafe {
        let inited = RoInitialize(RO_INIT_MULTITHREADED).is_ok();
        let r = (|| -> windows::core::Result<String> {
            let writer = DataWriter::new()?;
            writer.WriteBytes(&bgra)?;
            let buf = writer.DetachBuffer()?;
            let bmp = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(&buf, BitmapPixelFormat::Bgra8, w2 as i32, h2 as i32, BitmapAlphaMode::Premultiplied)?;
            let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
            let res = engine.RecognizeAsync(&bmp)?.join()?;
            let mut lines = Vec::new();
            for line in res.Lines()? {
                lines.push(join_words(&line.Text()?.to_string_lossy()));
            }
            Ok(lines.join("\n"))
        })();
        if inited {
            RoUninitialize();
        }
        r.map_err(|e| format!("OCR に失敗しました（日本語 OCR が入っていない可能性があります）: {e}"))
    }
}

/// 日本語は単語の間に空白が入って返るので、日本語どうしの間の空白を詰める
pub fn join_words(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let is_cjk = |c: char| ('\u{3040}'..='\u{30ff}').contains(&c) || ('\u{4e00}'..='\u{9fff}').contains(&c) || ('\u{ff01}'..='\u{ff9f}').contains(&c);
    let mut out = String::with_capacity(s.len());
    for (i, c) in chars.iter().enumerate() {
        if *c == ' ' && i > 0 && i + 1 < chars.len() && (is_cjk(chars[i - 1]) || is_cjk(chars[i + 1])) {
            continue;
        }
        out.push(*c);
    }
    out
}

fn upscale2_checked(w: u32, h: u32, rgb: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let w2 = w.checked_mul(2)?;
    let h2 = h.checked_mul(2)?;
    let out_len = (w2 as usize).checked_mul(h2 as usize)?.checked_mul(3)?;
    let mut out = vec![0u8; out_len];
    for y in 0..h2 {
        for x in 0..w2 {
            let s = ((y / 2) as usize * w as usize + (x / 2) as usize) * 3;
            let d = (y as usize * w2 as usize + x as usize) * 3;
            out[d..d + 3].copy_from_slice(&rgb[s..s + 3]);
        }
    }
    Some((w2, h2, out))
}

#[cfg(test)]
fn upscale2(w: u32, h: u32, rgb: &[u8]) -> (u32, u32, Vec<u8>) {
    upscale2_checked(w, h, rgb).expect("upscale2 overflow")
}

pub fn copy_text_to_clipboard(text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let ok = (|| -> Option<()> {
            let h: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2).ok()?;
            let p = GlobalLock(h) as *mut u16;
            if p.is_null() {
                let _ = GlobalFree(Some(h));
                return None;
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
            let _ = GlobalUnlock(h);
            if SetClipboardData(CF_UNICODETEXT, Some(HANDLE(h.0))).is_err() {
                let _ = GlobalFree(Some(h));
                return None;
            }
            Some(())
        })()
        .is_some();
        let _ = CloseClipboard();
        ok
    }
}

/// 使える OCR 言語（最初の 1 回だけ調べて覚える）
pub fn languages_cached() -> &'static [String] {
    static L: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    L.get_or_init(available_languages)
}

/// 使える OCR 言語（設定画面の表示用）
pub fn available_languages() -> Vec<String> {
    keep_mta_alive();
    unsafe {
        let inited = RoInitialize(RO_INIT_MULTITHREADED).is_ok();
        let r = (|| -> windows::core::Result<Vec<String>> {
            let mut v = Vec::new();
            for l in OcrEngine::AvailableRecognizerLanguages()? {
                v.push(l.DisplayName().unwrap_or_else(|_| HSTRING::new()).to_string_lossy());
            }
            Ok(v)
        })();
        if inited {
            RoUninitialize();
        }
        r.unwrap_or_default()
    }
}

/// ページ全体を撮り、選んだ範囲（CSS px）だけを切り出して別スレッドで読む。結果は FeatureEvent::OcrText
pub fn capture_and_recognize(
    core: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
    view_rect: [f64; 4],
    view_w: f64,
    proxy: tao::event_loop::EventLoopProxy<crate::session::UserEvent>,
) {
    use webview2_com::CallDevToolsProtocolMethodCompletedHandler;
    let h = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |res, json| {
        if res.is_err() {
            let _ = proxy.send_event(crate::session::UserEvent::Feature(super::FeatureEvent::OcrText(Err("画面を撮れませんでした".into()))));
            return Ok(());
        }
        std::thread::spawn(move || {
            let r = (|| -> Result<String, String> {
                let v: serde_json::Value = serde_json::from_str(&json).map_err(|_| "撮影結果を読めませんでした".to_string())?;
                let bytes = crate::codec::base64_decode(v["data"].as_str().unwrap_or("")).ok_or("撮影結果を読めませんでした")?;
                let (iw, ih, rgb) = crate::codec::decode_png_rgb(&bytes).ok_or("撮影結果を読めませんでした")?;
                let expected = (iw as usize).checked_mul(ih as usize).and_then(|n| n.checked_mul(3)).ok_or("撮影結果を読めませんでした")?;
                if iw == 0 || ih == 0 || rgb.len() < expected {
                    return Err("撮影結果を読めませんでした".into());
                }
                let k = if view_w > 1.0 { iw as f64 / view_w } else { 1.0 };
                let x0 = ((view_rect[0] * k).max(0.0) as u32).min(iw - 1);
                let y0 = ((view_rect[1] * k).max(0.0) as u32).min(ih - 1);
                let w = ((view_rect[2] * k).max(0.0) as u32).clamp(1, iw - x0);
                let h = ((view_rect[3] * k).max(0.0) as u32).clamp(1, ih - y0);
                let row_bytes = (w as usize).checked_mul(3).ok_or("撮影結果を読めませんでした")?;
                let crop_len = (h as usize).checked_mul(row_bytes).ok_or("撮影結果を読めませんでした")?;
                let mut crop = Vec::with_capacity(crop_len);
                for y in y0..y0 + h {
                    let st = (y as usize * iw as usize + x0 as usize) * 3;
                    let end = st.checked_add(row_bytes).ok_or("撮影結果を読めませんでした")?;
                    let slice = rgb.get(st..end).ok_or("撮影結果を読めませんでした")?;
                    crop.extend_from_slice(slice);
                }
                recognize_rgb(w, h, &crop)
            })();
            let _ = proxy.send_event(crate::session::UserEvent::Feature(super::FeatureEvent::OcrText(r)));
        });
        Ok(())
    }));
    unsafe {
        let _ = core.CallDevToolsProtocolMethod(
            &HSTRING::from("Page.captureScreenshot"),
            &HSTRING::from(r#"{"format":"png","fromSurface":true}"#),
            &h,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn japanese_spaces_are_joined() {
        assert_eq!(join_words("周 回 完 了"), "周回完了");
        assert_eq!(join_words("HP 120 / 300"), "HP 120 / 300");
        assert_eq!(join_words("石 300 個"), "石300個");
    }

    #[test]
    fn upscale_doubles() {
        let (w, h, px) = upscale2(2, 1, &[1, 2, 3, 4, 5, 6]);
        assert_eq!((w, h), (4, 2));
        assert_eq!(&px[0..6], &[1, 2, 3, 1, 2, 3]);
    }

    #[test]
    fn languages_query_does_not_crash() {
        let _ = available_languages();
    }
}

// ---- v1.4.0（C-03）読み取った文字で調べる ----

/// URL に入れる文字（UTF-8 をパーセントで）
pub fn url_q(s: &str) -> String {
    let mut out = String::new();
    for b in s.trim().as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// ゲーム別の Wiki 検索 URL：https で始まるものだけ（空や http・javascript: などは捨てる）
pub fn sanitize_search_url(s: &str) -> String {
    let s = s.trim();
    if s.starts_with("https://") && !s.contains(char::is_whitespace) && s.len() <= 300 {
        s.to_string()
    } else {
        String::new()
    }
}

/// 読み取った文字から（ボタンの名前, 開く URL）を 3 つ：Google・Wiki・翻訳。文字は長すぎれば 120 文字まで
pub fn lookup_links(text: &str, game_name: &str, wiki_search: &str) -> Vec<(String, String)> {
    let t: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect();
    if t.is_empty() {
        return Vec::new();
    }
    let q = url_q(&t);
    let clean_wiki = sanitize_search_url(wiki_search);
    let wiki = if clean_wiki.contains("{q}") {
        clean_wiki.replace("{q}", &q)
    } else {
        format!("https://www.google.com/search?q={}+{}+wiki", url_q(game_name), q)
    };
    vec![
        ("🔍 Google".into(), format!("https://www.google.com/search?q={q}")),
        ("📖 Wiki".into(), wiki),
        ("🌐 翻訳".into(), format!("https://translate.google.com/?sl=auto&tl=ja&text={q}&op=translate")),
    ]
}

#[cfg(test)]
mod lookup_tests {
    use super::*;

    #[test]
    fn links_are_escaped_and_https_only() {
        let l = lookup_links("ブレイブ  スキル\n強化", "アイギス", "https://wikiwiki.jp/aigiswiki/?cmd=search&word={q}");
        assert_eq!(l.len(), 3);
        assert!(l.iter().all(|(_, u)| u.starts_with("https://")));
        assert!(l[1].1.starts_with("https://wikiwiki.jp/aigiswiki/?cmd=search&word=%E3%83%96"));
        assert!(!l[0].1.contains(' ') && !l[0].1.contains('\n'));
        // Wiki が未設定なら Google で「ゲーム名 wiki」
        assert!(lookup_links("abc", "Game", "")[1].1.ends_with("Game+abc+wiki"));
        assert_eq!(sanitize_search_url("javascript:alert(1)"), "");
        assert_eq!(sanitize_search_url("http://x/?q={q}"), "");
        assert!(lookup_links("  ", "g", "").is_empty());
    }
}
