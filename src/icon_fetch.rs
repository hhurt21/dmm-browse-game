//! Web ページまたは公式詳細ページからタイトルとアイコン（og:image / favicon 等）をネイティブ WinHTTP で取得する。
//! 外部 HTTP クレート不要・未認証で取得できる公開メタデータのみを対象とする。

use std::ffi::c_void;
use std::path::Path;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE,
};

use crate::config::{self, GameEntry, HOST_FANZA};

const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
const MAX_ICON_BYTES: usize = 2 * 1024 * 1024;

struct WinHttpHandle(*mut c_void);
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn split_https_url(url: &str) -> Option<(String, u16, String, bool)> {
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else {
        let r = url.strip_prefix("http://")?;
        (false, r)
    };
    let (host_port, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match host_port.split_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>().ok()?),
        None => (host_port.to_string(), if secure { 443 } else { 80 }),
    };
    if host.is_empty() {
        return None;
    }
    Some((host, port, path.to_string(), secure))
}

pub(crate) fn http_get_bytes(url: &str, extra_headers: Option<&str>, max_bytes: usize) -> Option<Vec<u8>> {
    let (host, port, path, secure) = split_https_url(url)?;
    unsafe {
        let session = WinHttpHandle(WinHttpOpen(
            w!("PlayCockpit/0.1"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return None;
        }
        let h_host = HSTRING::from(&host);
        let conn = WinHttpHandle(WinHttpConnect(session.0, &h_host, port, 0));
        if conn.0.is_null() {
            return None;
        }
        let h_path = HSTRING::from(&path);
        let flags = if secure { WINHTTP_FLAG_SECURE } else { Default::default() };
        let req = WinHttpHandle(WinHttpOpenRequest(
            conn.0,
            w!("GET"),
            &h_path,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        ));
        if req.0.is_null() {
            return None;
        }

        let send_res = if let Some(hdr) = extra_headers {
            let wide: Vec<u16> = hdr.encode_utf16().collect();
            WinHttpSendRequest(req.0, Some(&wide), None, 0, 0, 0)
        } else {
            WinHttpSendRequest(req.0, None, None, 0, 0, 0)
        };
        if send_res.is_err() {
            return None;
        }
        if WinHttpReceiveResponse(req.0, std::ptr::null_mut()).is_err() {
            return None;
        }

        let mut status: u32 = 0;
        let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .is_err()
            || !(200..300).contains(&status)
        {
            return None;
        }

        let mut out = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req.0, &mut avail).is_err() || avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(64 * 1024);
            if out.len() + to_read > max_bytes {
                return None;
            }
            let start = out.len();
            out.resize(start + to_read, 0);
            let mut read: u32 = 0;
            if WinHttpReadData(req.0, out[start..].as_mut_ptr() as *mut c_void, to_read as u32, &mut read).is_err() {
                return None;
            }
            out.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }
        (!out.is_empty()).then_some(out)
    }
}

/// DMM / FANZA 詳細ページ HTML から、そのゲーム固有の公式正方形アイコン（400×400 PNG / 200×200 JPEG 等）を抽出する。
/// サイドバーのおすすめや横長バナー（banner.jpg）を誤拾いしないよう、`<link rel="preload" as="image">` と
/// `<meta property="og:image">` の中から `/200.` 系アイコンを最優先で採用する。
pub fn extract_official_icon_url(html: &str) -> Option<String> {
    let mut fallback: Option<String> = None;
    for needle in [
        "rel=\"preload\" as=\"image\" href=\"",
        "as=\"image\" rel=\"preload\" href=\"",
        "property=\"og:image\" content=\"",
    ] {
        let mut rest = html;
        while let Some(pos) = rest.find(needle) {
            let after = &rest[pos + needle.len()..];
            if let Some(end) = after.find('"') {
                let raw = &after[..end];
                let clean = raw.split('?').next().unwrap_or(raw);
                if is_valid_game_icon_url(clean) {
                    if is_square_app_icon_url(clean) {
                        return Some(clean.to_string());
                    }
                    if fallback.is_none() {
                        fallback = Some(clean.to_string());
                    }
                }
            }
            rest = &rest[pos + needle.len()..];
        }
    }
    fallback
}

fn is_square_app_icon_url(url: &str) -> bool {
    let lc = url.to_ascii_lowercase();
    let file = lc.rsplit('/').next().unwrap_or("");
    file.starts_with("200.") || file.starts_with("200-") || file.starts_with("400.") || file.starts_with("icon.")
}

fn is_valid_game_icon_url(url: &str) -> bool {
    let lc = url.to_ascii_lowercase();
    let file = lc.rsplit('/').next().unwrap_or("");
    if file.starts_with("banner.") || file.contains("sp_") || file.contains("logo_") {
        return false;
    }
    (lc.starts_with("https://media.games.dmm.com/freegame/app/")
        || lc.starts_with("https://media.games.dmm.co.jp/freegame/app/"))
        && (lc.ends_with(".gif")
            || lc.ends_with(".jpg")
            || lc.ends_with(".jpeg")
            || lc.ends_with(".png")
            || lc.ends_with(".webp"))
}

fn detect_ext(bytes: &[u8], url: &str) -> Option<&'static str> {
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF89a" || &bytes[..6] == b"GIF87a") {
        return Some("gif");
    }
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("jpg");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    let lc = url.to_ascii_lowercase();
    if lc.ends_with(".gif") { Some("gif") }
    else if lc.ends_with(".png") { Some("png") }
    else if lc.ends_with(".jpg") || lc.ends_with(".jpeg") { Some("jpg") }
    else if lc.ends_with(".webp") { Some("webp") }
    else { None }
}

pub struct FetchedMeta {
    pub icon_url: Option<String>,
    pub title: Option<String>,
}

fn decode_html_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';').filter(|&n| n > 0 && n <= 12) {
            let ent = &after[..semi];
            let rep = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" | "#x27" | "#X27" => Some('\''),
                "nbsp" => Some(' '),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32),
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = rep {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn extract_attr_ci(tag: &str, attr_name: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let needle = attr_name.to_ascii_lowercase();
    let mut idx = 0usize;
    while let Some(pos) = low[idx..].find(&needle) {
        let start = idx + pos;
        let prev_ok = start == 0 || !low.as_bytes()[start - 1].is_ascii_alphanumeric();
        let after = &tag[start + needle.len()..];
        let after_trim = after.trim_start();
        if prev_ok && after_trim.starts_with('=') {
            let val_part = after_trim[1..].trim_start();
            let q = val_part.chars().next()?;
            if q == '"' || q == '\'' {
                let inner = &val_part[1..];
                if let Some(end) = inner.find(q) {
                    return Some(inner[..end].to_string());
                }
            }
        }
        idx = start + needle.len();
    }
    None
}

fn find_tag_attr(html: &str, tag_prefix: &str, match_attr: &str, expected: &str, out_attr: &str, token_match: bool) -> Option<String> {
    let low = html.to_ascii_lowercase();
    let mut idx = 0usize;
    while let Some(pos) = low[idx..].find(tag_prefix) {
        let start = idx + pos;
        let Some(end) = html[start..].find('>') else { break };
        let tag = &html[start..start + end + 1];
        if let Some(val) = extract_attr_ci(tag, match_attr) {
            let matched = if token_match {
                val.split_whitespace().any(|tok| tok.eq_ignore_ascii_case(expected))
            } else {
                val.eq_ignore_ascii_case(expected)
            };
            if matched {
                if let Some(res) = extract_attr_ci(tag, out_attr) {
                    return Some(res);
                }
            }
        }
        idx = start + end + 1;
    }
    None
}

pub fn extract_page_title(html: &str) -> Option<String> {
    let check = |raw: &str| {
        let cleaned = config::simplify_game_title(&decode_html_entities(raw));
        (!config::is_placeholder_title(&cleaned)).then_some(cleaned)
    };
    for (k, v) in [("property", "og:title"), ("name", "twitter:title")] {
        if let Some(c) = find_tag_attr(html, "<meta", k, v, "content", false).as_deref().and_then(check) {
            return Some(c);
        }
    }
    let low = html.to_ascii_lowercase();
    let t_start = low.find("<title")?;
    let body_start = t_start + html[t_start..].find('>')? + 1;
    let t_end = low[body_start..].find("</title>")?;
    check(&html[body_start..body_start + t_end])
}

fn resolve_url(raw: &str, base_url: &str) -> Option<String> {
    let r = raw.trim();
    if r.is_empty() || r.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    if r.starts_with("https://") || r.starts_with("http://") {
        return Some(r.to_string());
    }
    let (scheme, rest) = base_url.split_once("://")?;
    let host_port = rest.split(['/', '?', '#']).next().filter(|h| !h.is_empty())?;
    let origin = format!("{scheme}://{host_port}");
    if let Some(tail) = r.strip_prefix("//") {
        return Some(format!("{scheme}://{tail}"));
    }
    if r.starts_with('/') {
        return Some(format!("{origin}{r}"));
    }
    let path_base = base_url.split(['?', '#']).next().unwrap_or(base_url);
    let prefix = path_base.rsplit_once('/').map(|(d, _)| d).unwrap_or(&origin);
    Some(format!("{prefix}/{r}"))
}

pub fn extract_web_icon_url(html: &str, page_url: &str) -> Option<String> {
    let valid_icon = |raw: &str| -> Option<String> {
        let abs = resolve_url(&decode_html_entities(raw), page_url)?;
        let path_low = abs.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
        (!path_low.ends_with(".svg")).then_some(abs)
    };
    for (k, v) in [("property", "og:image"), ("name", "twitter:image")] {
        if let Some(u) = find_tag_attr(html, "<meta", k, v, "content", false).as_deref().and_then(valid_icon) {
            return Some(u);
        }
    }
    for rel in ["apple-touch-icon", "apple-touch-icon-precomposed", "icon", "shortcut"] {
        if let Some(u) = find_tag_attr(html, "<link", "rel", rel, "href", true).as_deref().and_then(valid_icon) {
            return Some(u);
        }
    }
    None
}

/// DMM / FANZA 詳細ページまたは外部 Web ページから、タイトルとアイコンをネイティブ WinHTTP で取得する。
pub fn fetch_game_meta(dir: &Path, entry: &GameEntry) -> FetchedMeta {
    let need_title = entry.name.trim().is_empty()
        || entry.name == entry.id
        || entry.name == entry.host
        || config::is_placeholder_title(&entry.name);
    let is_dmm = entry.is_dmm();
    let page_url = if is_dmm {
        let dh = if entry.host == HOST_FANZA { "games.dmm.co.jp" } else { "games.dmm.com" };
        format!("https://{dh}/detail/{}", entry.id)
    } else {
        entry.url()
    };
    let preset_icon = if is_dmm {
        is_valid_game_icon_url(&entry.icon_url)
    } else {
        entry.icon_url.starts_with("https://") || entry.icon_url.starts_with("http://")
    };
    let html = if !preset_icon || need_title {
        http_get_bytes(&page_url, None, MAX_HTML_BYTES).map(|b| String::from_utf8_lossy(&b).into_owned())
    } else {
        None
    };
    let title = html.as_deref().and_then(extract_page_title);
    let icon_cand = if preset_icon {
        Some(entry.icon_url.clone())
    } else if is_dmm {
        html.as_deref().and_then(extract_official_icon_url)
    } else {
        html.as_deref().and_then(|h| extract_web_icon_url(h, &page_url))
    };
    let icon_url = icon_cand.and_then(|iu| {
        let img_bytes = http_get_bytes(&iu, None, MAX_ICON_BYTES)?;
        let ext = detect_ext(&img_bytes, &iu)?;
        config::save_game_icon_bytes(dir, entry, ext, &img_bytes).then_some(iu)
    });
    FetchedMeta { icon_url, title }
}

fn parse_semver(s: &str) -> Option<(u32, u32, u32)> {
    let clean = s.trim().trim_start_matches(['v', 'V']);
    let core = clean.split(['-', '+']).next().unwrap_or("");
    let mut it = core.split('.');
    let maj = it.next()?.parse::<u32>().ok()?;
    let min = it.next().unwrap_or("0").parse::<u32>().ok()?;
    let pat = it.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((maj, min, pat))
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(c), Some(l)) => l > c,
        _ => false,
    }
}

/// GitHub Releases の最新版を確認し、現在バージョンより新しければ `(tag, html_url)` を返す
pub fn check_latest_github_release(current_ver: &str) -> Option<(String, String)> {
    let bytes = http_get_bytes(
        "https://api.github.com/repos/hhurt21/play-cockpit/releases/latest",
        Some("Accept: application/vnd.github+json\r\n"),
        256 * 1024,
    )?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let tag = v["tag_name"].as_str()?.trim().to_string();
    let html_url = v["html_url"].as_str()?.trim().to_string();
    if is_newer_version(current_ver, &tag) {
        Some((tag, html_url))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_fanza_preload_and_dmm_og_icon_ignoring_generic_logo() {
        let fanza_html = r#"
            <meta property="og:image" content="https://media.games.dmm.co.jp/p/netgame/sns/share/logo_r.png?123"/>
            <link rel="preload" as="image" href="https://media.games.dmm.co.jp/freegame/app/156462/200.gif"/>
        "#;
        assert_eq!(
            extract_official_icon_url(fanza_html).as_deref(),
            Some("https://media.games.dmm.co.jp/freegame/app/156462/200.gif")
        );

        let dmm_html = r#"
            <meta property="og:image" content="https://media.games.dmm.com/freegame/app/854854/200.jpg?999"/>
        "#;
        assert_eq!(
            extract_official_icon_url(dmm_html).as_deref(),
            Some("https://media.games.dmm.com/freegame/app/854854/200.jpg")
        );
    }

    #[test]
    fn skips_wide_banner_and_picks_square_400px_icon() {
        let html = r#"
            <link rel="preload" as="image" href="https://media.games.dmm.com/freegame/app/777106/banner.jpg"/>
            <link rel="preload" as="image" href="https://media.games.dmm.com/freegame/app/777106/200.gif"/>
            <link rel="preload" as="image" href="https://media.games.dmm.com/freegame/app/777106/777106jp-1.jpg"/>
        "#;
        assert_eq!(
            extract_official_icon_url(html).as_deref(),
            Some("https://media.games.dmm.com/freegame/app/777106/200.gif")
        );
    }

    #[test]
    fn ignores_sidebar_images_when_no_preload_or_og() {
        let sidebar_only = r#"<img src="https://media.games.dmm.co.jp/freegame/app/156462/200.gif">"#;
        assert_eq!(extract_official_icon_url(sidebar_only), None);
    }

    #[test]
    fn semver_comparison_detects_newer_releases() {
        assert!(is_newer_version("0.3.19", "v0.3.20"));
        assert!(is_newer_version("0.3.19", "v0.4.0"));
        assert!(is_newer_version("0.3.19", "1.0.0"));
        assert!(!is_newer_version("0.3.19", "v0.3.19"));
        assert!(!is_newer_version("0.3.19", "v0.3.18"));
        assert!(!is_newer_version("0.3.19", "invalid"));
    }

    #[test]
    fn extracts_page_title_and_web_icons_rejecting_loading_placeholders() {
        assert_eq!(extract_page_title("<title>Now Loading...</title>"), None);
        assert_eq!(extract_page_title("<title>読み込み中…</title>"), None);

        let dmm_html = r#"
            <meta content="千年戦争アイギス R - FANZA GAMES" property="og:title">
            <title>Now Loading</title>
        "#;
        assert_eq!(extract_page_title(dmm_html).as_deref(), Some("千年戦争アイギス R"));

        let ext_html = r#"
            <html><head>
            <title>Shadowverse &amp; Friends</title>
            <link rel="apple-touch-icon" href="/assets/icon-192.png">
            </head></html>
        "#;
        assert_eq!(extract_page_title(ext_html).as_deref(), Some("Shadowverse & Friends"));
        assert_eq!(
            extract_web_icon_url(ext_html, "https://example.com/play/index.html").as_deref(),
            Some("https://example.com/assets/icon-192.png")
        );
    }
}
