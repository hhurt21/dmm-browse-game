//! #59-b 広告・計測ブロック（GameDeck・aigis-player・ブラゲランチャーの共通ファイル。1 字も変えずに全部へ置く）。
//!
//! 前の作り（block.rs：一覧の形ごとに WebView2 のフィルタを登録して全部 204 を返す＋CDP の
//! Network.setBlockedURLs の二重）を、ここの 1 つの同期ハンドラにまとめた。
//!
//! - 外部の広告・計測：既定で止める。止めないのは起動オプション `--no-block` のときだけ（起動時に決まる）
//! - DMM 自社の広告・計測：既定で止める。F9 の切り替えは `set_dmm_block` で開いている全画面へすぐ効く
//! - `--no-block` のときはハンドラを付けない（設定ファイルは書き換えない）
//!
//! 判定の順番：① 常に通す一覧（ログイン・決済・ゲーム本体）→ ② 外部 → ③ DMM 自社。
//! WebView2 へのフィルタ登録は一覧に載ったドメインの形だけにしている（全部の通信を
//! ハンドラに回すと、通信のたびにアプリとの行き来が増えてゲームの読み込みが遅くなるため）。
//! フィルタはおおまかな当たりで、最後に決めるのはこのファイルの `decide`。

use std::sync::atomic::{AtomicBool, Ordering};

use crate::adblock_rules::{ALLOW_DOMAINS, DMM_BLOCK_DOMAINS, DMM_BLOCK_PATH_RULES, EXTERNAL_BLOCK_DOMAINS};

/// DMM 自社の広告・計測を止めるか（F9 で切り替え・全画面で共有）
static DMM_BLOCK: AtomicBool = AtomicBool::new(true);

pub fn set_dmm_block(on: bool) {
    DMM_BLOCK.store(on, Ordering::Relaxed);
}

pub fn dmm_block() -> bool {
    DMM_BLOCK.load(Ordering::Relaxed)
}

/// 起動オプション `--no-block` が付いているか（F9 に「--no-block 優先中」と出すため。起動時に 1 回だけ決める）
static NO_BLOCK_FLAG: AtomicBool = AtomicBool::new(false);

pub fn set_no_block_flag(on: bool) {
    NO_BLOCK_FLAG.store(on, Ordering::Relaxed);
}

pub fn no_block_flag() -> bool {
    NO_BLOCK_FLAG.load(Ordering::Relaxed)
}

/// F9 の「DMM 外枠の不要なサブ枠・広告計測を止める」の下に出す一言（`--no-block` のときだけ）
pub fn f9_note() -> Option<&'static str> {
    no_block_flag().then_some("--no-block 優先中：起動オプションで広告・計測のブロックをすべて止めています（この項目の広告計測の部分は効きません）")
}

/// ホスト名の長さの上限（DNS の上限 253 より少し大きく取る）。これより長いものは判定せずに通す
const HOST_MAX: usize = 256;
/// パスはこの長さまで見れば足りる（一覧のパスの頭は短い）
const PATH_MAX: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    BlockExternal,
    BlockDmm,
}

/// 止めた通信に返す中身を選ぶための、通信の種類のおおまかな分け方
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Script,
    Style,
    Image,
    /// fetch / XMLHttpRequest
    Fetch,
    /// ping・iframe・そのほか
    Other,
}

/// 止めた通信に返す応答（WebView2 に渡す前の形）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: i32,
    pub reason: &'static str,
    pub headers: &'static str,
    pub body: &'static [u8],
}

/// 1×1 の透明 GIF（画像を空で返すと onerror でゲームが止まることがあるため）
const GIF_1X1: &[u8] = &[
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x21,
    0xF9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44,
    0x01, 0x00, 0x3B,
];

/// 一覧のどれかが host そのもの、または host の親ドメインに当たるか（`a.b.c` → `a.b.c`・`b.c`・`c` の順に引く）
fn suffix_hit(list: &[&str], host: &str) -> bool {
    let mut h = host;
    loop {
        if list.binary_search(&h).is_ok() {
            return true;
        }
        match h.find('.') {
            Some(i) => h = &h[i + 1..],
            None => return false,
        }
    }
}

/// host が base のサブドメインか（base そのものは含めない）
fn is_subdomain_of(host: &str, base: &str) -> bool {
    host.len() > base.len() + 1 && host.ends_with(base) && host.as_bytes()[host.len() - base.len() - 1] == b'.'
}

/// 小文字のホスト名とパスから、止めるかどうかを決める
pub fn decide(host: &str, path: &str, block_external: bool, block_dmm: bool) -> Verdict {
    if host.is_empty() || suffix_hit(ALLOW_DOMAINS, host) {
        return Verdict::Allow;
    }
    if block_external && suffix_hit(EXTERNAL_BLOCK_DOMAINS, host) {
        return Verdict::BlockExternal;
    }
    if block_dmm
        && (suffix_hit(DMM_BLOCK_DOMAINS, host)
            || DMM_BLOCK_PATH_RULES.iter().any(|(base, head)| is_subdomain_of(host, base) && path.starts_with(head)))
    {
        return Verdict::BlockDmm;
    }
    Verdict::Allow
}

/// URL（UTF-16）からホスト名とパスの頭を、小文字の ASCII で手元のバッファへ写す（ヒープを使わない）。
/// http / https 以外・ホストが ASCII でない・長すぎるときは None（＝判定せずに通す）
pub fn split_url<'a>(url: &[u16], host_buf: &'a mut [u8; HOST_MAX], path_buf: &'a mut [u8; PATH_MAX]) -> Option<(&'a str, &'a str)> {
    let lower = |c: u16| -> Option<u8> {
        if c < 0x80 {
            Some((c as u8).to_ascii_lowercase())
        } else {
            None
        }
    };
    // スキーム
    let sep = url.windows(3).position(|w| w == [b':' as u16, b'/' as u16, b'/' as u16])?;
    let mut scheme = [0u8; 5];
    if sep == 0 || sep > scheme.len() {
        return None;
    }
    for (i, &c) in url[..sep].iter().enumerate() {
        scheme[i] = lower(c)?;
    }
    if &scheme[..sep] != b"http" && &scheme[..sep] != b"https" {
        return None;
    }
    // 権限部（ユーザー情報@ホスト:ポート）
    let rest = &url[sep + 3..];
    let auth_end = rest.iter().position(|&c| c == b'/' as u16 || c == b'?' as u16 || c == b'#' as u16).unwrap_or(rest.len());
    let auth = &rest[..auth_end];
    let host_start = auth.iter().rposition(|&c| c == b'@' as u16).map(|i| i + 1).unwrap_or(0);
    let hostport = &auth[host_start..];
    if hostport.first() == Some(&(b'[' as u16)) {
        return None; // IPv6 の直書きは一覧に無いので見ない
    }
    let host_end = hostport.iter().position(|&c| c == b':' as u16).unwrap_or(hostport.len());
    let mut host = &hostport[..host_end];
    while host.last() == Some(&(b'.' as u16)) {
        host = &host[..host.len() - 1];
    }
    if host.is_empty() || host.len() > HOST_MAX {
        return None;
    }
    for (i, &c) in host.iter().enumerate() {
        host_buf[i] = lower(c)?;
    }
    // パス（? と # の手前まで・頭の PATH_MAX 文字だけ）
    let after = &rest[auth_end..];
    let path_end = after.iter().position(|&c| c == b'?' as u16 || c == b'#' as u16).unwrap_or(after.len());
    let mut plen = 0;
    for &c in after[..path_end].iter().take(PATH_MAX) {
        // パスの ASCII 以外は '?' にしておく（一覧のパスは ASCII だけなので当たらない）
        path_buf[plen] = lower(c).unwrap_or(b'?');
        plen += 1;
    }
    let host_s = std::str::from_utf8(&host_buf[..host.len()]).ok()?;
    let path_s = std::str::from_utf8(&path_buf[..plen]).ok()?;
    Some((host_s, path_s))
}

/// 止めた通信への応答。スクリプト・CSS・画像は「200 の空」で返し、onerror からゲームが止まるのを防ぐ
pub fn reply_for(v: Verdict, kind: Kind) -> Option<Reply> {
    if v == Verdict::Allow {
        return None;
    }
    let r = match kind {
        Kind::Script => Reply { status: 200, reason: "OK", headers: "Content-Type: application/javascript; charset=utf-8", body: b"" },
        Kind::Style => Reply { status: 200, reason: "OK", headers: "Content-Type: text/css; charset=utf-8", body: b"" },
        Kind::Image => Reply { status: 200, reason: "OK", headers: "Content-Type: image/gif", body: GIF_1X1 },
        Kind::Fetch if v == Verdict::BlockDmm => {
            Reply { status: 200, reason: "OK", headers: "Content-Type: application/json; charset=utf-8", body: b"{}" }
        }
        Kind::Fetch | Kind::Other => Reply { status: 204, reason: "No Content", headers: "", body: b"" },
    };
    Some(r)
}

/// WebView2 に登録するフィルタの形（一覧のドメインとそのサブドメイン・DMM のパス）。
/// `dmm_rules` が false（DMM 以外の外部ゲームの画面）のときは DMM 自社の分を入れない
pub fn filter_patterns(dmm_rules: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_domains = |list: &[&str]| {
        for d in list {
            out.push(format!("*://{d}/*"));
            out.push(format!("*://*.{d}/*"));
        }
    };
    push_domains(EXTERNAL_BLOCK_DOMAINS);
    if dmm_rules {
        push_domains(DMM_BLOCK_DOMAINS);
        for (base, head) in DMM_BLOCK_PATH_RULES {
            out.push(format!("*://*.{base}{head}*"));
        }
    }
    out
}

/// WebView2 にブロックのハンドラを付ける。`dmm_rules` は DMM 自社の一覧を使う画面か
/// （GameDeck の外部ゲームの画面では使わない）。`--no-block` のときは呼ばない
#[cfg(windows)]
pub fn install(core: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2, dmm_rules: bool) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Environment, ICoreWebView2_2, COREWEBVIEW2_WEB_RESOURCE_CONTEXT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST,
    };
    use webview2_com::WebResourceRequestedEventHandler;
    use windows::core::{Interface, HSTRING, PWSTR};

    let env: Option<ICoreWebView2Environment> = unsafe { core.cast::<ICoreWebView2_2>().ok().and_then(|c2| c2.Environment().ok()) };
    let Some(env) = env else { return };
    for pat in filter_patterns(dmm_rules) {
        let h = HSTRING::from(&pat);
        unsafe {
            let _ = core.AddWebResourceRequestedFilter(&h, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL);
        }
    }
    let handler = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut host_buf = [0u8; HOST_MAX];
        let mut path_buf = [0u8; PATH_MAX];
        let verdict = unsafe {
            let Ok(req) = args.Request() else { return Ok(()) };
            let mut uri = PWSTR::null();
            if req.Uri(&mut uri).is_err() || uri.is_null() {
                return Ok(());
            }
            let v = match split_url(uri.as_wide(), &mut host_buf, &mut path_buf) {
                Some((host, path)) => decide(host, path, true, dmm_rules && dmm_block()),
                None => Verdict::Allow,
            };
            windows::Win32::System::Com::CoTaskMemFree(Some(uri.0 as *const _));
            v
        };
        if verdict == Verdict::Allow {
            return Ok(());
        }
        let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
        unsafe {
            let _ = args.ResourceContext(&mut ctx);
        }
        let kind = match ctx {
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => Kind::Script,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => Kind::Style,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => Kind::Image,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST => Kind::Fetch,
            _ => Kind::Other,
        };
        let Some(r) = reply_for(verdict, kind) else { return Ok(()) };
        unsafe {
            let body = if r.body.is_empty() { None } else { windows::Win32::UI::Shell::SHCreateMemStream(Some(r.body)) };
            if let Ok(resp) = env.CreateWebResourceResponse(body.as_ref(), r.status, &HSTRING::from(r.reason), &HSTRING::from(r.headers)) {
                let _ = args.SetResponse(&resp);
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        if core.add_WebResourceRequested(&handler, &mut token).is_ok() {
            crate::session::keep_hook(core, crate::session::Hook::WebResourceRequested(token));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(url: &str, ext: bool, dmm: bool) -> Verdict {
        let w: Vec<u16> = url.encode_utf16().collect();
        let mut hb = [0u8; HOST_MAX];
        let mut pb = [0u8; PATH_MAX];
        match split_url(&w, &mut hb, &mut pb) {
            Some((h, p)) => decide(h, p, ext, dmm),
            None => Verdict::Allow,
        }
    }

    /// ① どの一覧も昇順・重複なし・小文字。ほかの行のサブドメインになっている行も無い
    #[test]
    fn lists_are_sorted_unique_lowercase_and_minimal() {
        for list in [ALLOW_DOMAINS, EXTERNAL_BLOCK_DOMAINS, DMM_BLOCK_DOMAINS] {
            for w in list.windows(2) {
                assert!(w[0] < w[1], "昇順・重複なしになっていない：{} / {}", w[0], w[1]);
            }
            for x in list {
                assert_eq!(*x, x.to_ascii_lowercase(), "{x}");
                assert!(!x.starts_with('.') && !x.ends_with('.') && !x.contains(['*', '/', ' ']), "{x}");
                for y in list {
                    assert!(!is_subdomain_of(x, y), "{x} は {y} で足りる");
                }
            }
        }
        for w in DMM_BLOCK_PATH_RULES.windows(2) {
            assert!(w[0] < w[1]);
        }
        for (base, head) in DMM_BLOCK_PATH_RULES {
            assert_eq!(*base, base.to_ascii_lowercase());
            assert!(head.starts_with('/') && head.ends_with('/'), "{head}");
        }
    }

    /// ② （--no-block, F9）の 4 通り。--no-block のときはハンドラ自体を付けないので、ここでは ext=false・dmm=false と同じ
    #[test]
    fn four_state_matrix() {
        let ext = "https://securepubads.g.doubleclick.net/tag/js/gpt.js";
        let dmm = "https://beacon.dmm.com/b.gif";
        // --no-block なし・F9 ON（既定）
        assert_eq!(d(ext, true, true), Verdict::BlockExternal);
        assert_eq!(d(dmm, true, true), Verdict::BlockDmm);
        // --no-block なし・F9 OFF
        assert_eq!(d(ext, true, false), Verdict::BlockExternal);
        assert_eq!(d(dmm, true, false), Verdict::Allow);
        // --no-block あり：ハンドラを付けないので F9 が ON でも OFF でも何も止めない。
        // 付けたとしても外部を止めない形（block_external=false）で、DMM 側だけが F9 に従う
        assert_eq!(d(ext, false, false), Verdict::Allow);
        assert_eq!(d(dmm, false, false), Verdict::Allow);
        assert_eq!(d(ext, false, true), Verdict::Allow);
        // 切り替えはすぐ効く
        set_dmm_block(false);
        assert!(!dmm_block());
        set_dmm_block(true);
        assert!(dmm_block());
    }

    /// ③ 常に通す一覧がいちばん先（DMM のパスの規則にも勝つ）
    #[test]
    fn allowlist_wins() {
        assert_eq!(d("https://games.dmm.com/ad/banner.png", true, true), Verdict::Allow);
        assert_eq!(d("https://pc-play.games.dmm.co.jp/ads/x.js", true, true), Verdict::Allow);
        assert_eq!(d("https://www.gstatic.com/recaptcha/api.js", true, true), Verdict::Allow);
        // 同じパスでも、常に通す一覧に無い DMM のホストでは止める
        assert_eq!(d("https://www.dmm.com/ad/banner.png", true, true), Verdict::BlockDmm);
    }

    /// ④ ログイン・決済・ゲーム API は止めない
    #[test]
    fn login_payment_and_osapi_pass() {
        for u in [
            "https://accounts.dmm.com/service/login/password",
            "https://accounts.dmm.co.jp/service/login/password",
            "https://login.dmm.com/",
            "https://point.dmm.com/choice/pay",
            "https://payment.dmm.com/3ds/",
            "https://osapi.dmm.com/gadgets/ifr?x=1",
            "https://osapi.dmm.co.jp/gadgets/makeRequest",
            "https://pc-play.games.dmm.com/play/aigis/",
            "https://hcaptcha.com/1/api.js",
            "https://challenges.cloudflare.com/turnstile/v0/api.js",
        ] {
            assert_eq!(d(u, true, true), Verdict::Allow, "{u}");
        }
    }

    /// ⑤ 外部の広告・計測はサブドメインも止める
    #[test]
    fn external_ads_and_subdomains_blocked() {
        for u in [
            "https://doubleclick.net/x",
            "https://ad.doubleclick.net/ddm/x",
            "https://www.googletagmanager.com/gtm.js?id=1",
            "https://connect.facebook.net/en_US/fbevents.js",
            "https://t.co/i/adsct",
            "https://a.b.c.criteo.com/pixel",
        ] {
            assert_eq!(d(u, true, true), Verdict::BlockExternal, "{u}");
        }
        // 外部の一覧に無いもの・同じ親でも別のホスト
        assert_eq!(d("https://www.google.com/recaptcha/api.js", true, true), Verdict::Allow);
        assert_eq!(d("https://ssl.twitter.com/", true, true), Verdict::Allow);
    }

    /// ⑥ DMM 自社の広告・計測（ドメインとパスの規則）
    #[test]
    fn dmm_own_ads_blocked() {
        for u in [
            "https://ad.dmm.com/x.js",
            "https://x.ads.dmm.co.jp/y",
            "https://cdj.dap.dmm.com/z",
            "https://rcv.ixd.dmm.com/c",
            "https://www.dmm.co.jp/img/ad/top.jpg",
            "https://www.dmm.com/banner/b.png",
        ] {
            assert_eq!(d(u, true, true), Verdict::BlockDmm, "{u}");
        }
        // パスの規則はサブドメインだけ（dmm.com そのものと、似たパスは通す）
        assert_eq!(d("https://dmm.com/ad/x", true, true), Verdict::Allow);
        assert_eq!(d("https://www.dmm.com/address/", true, true), Verdict::Allow);
        assert_eq!(d("https://www.dmm.com/x/ad/y", true, true), Verdict::Allow);
    }

    /// ⑦ 文字の部分一致では止めない
    #[test]
    fn no_partial_match_false_positive() {
        assert_eq!(d("https://notdoubleclick.net/x", true, true), Verdict::Allow);
        assert_eq!(d("https://osapi.dmm.com.evil.example/x", true, true), Verdict::Allow);
        assert_eq!(d("https://doubleclick.net.evil.example/x", true, true), Verdict::Allow);
        assert_eq!(d("https://games.dmm.com/?u=https://ad.doubleclick.net/", true, true), Verdict::Allow);
        assert_eq!(d("https://xt.co/", true, true), Verdict::Allow);
        assert_eq!(d("https://evil.example/ad.dmm.com/x", true, true), Verdict::Allow);
    }

    /// ⑧ 大文字・ポート・ユーザー情報・末尾の点・http 以外・壊れた URL
    #[test]
    fn odd_urls() {
        assert_eq!(d("HTTPS://AD.DoubleClick.NET:443/x", true, true), Verdict::BlockExternal);
        assert_eq!(d("https://user:pw@ad.doubleclick.net/x", true, true), Verdict::BlockExternal);
        assert_eq!(d("https://ad.doubleclick.net./x", true, true), Verdict::BlockExternal);
        assert_eq!(d("http://WWW.DMM.COM/AD/x", true, true), Verdict::BlockDmm);
        assert_eq!(d("https://ad.doubleclick.net", true, true), Verdict::BlockExternal);
        assert_eq!(d("https://ad.doubleclick.net?x#y", true, true), Verdict::BlockExternal);
        assert_eq!(d("wss://ad.doubleclick.net/x", true, true), Verdict::Allow);
        assert_eq!(d("data:text/html,https://ad.doubleclick.net/", true, true), Verdict::Allow);
        assert_eq!(d("blob:https://ad.doubleclick.net/uuid", true, true), Verdict::Allow);
        assert_eq!(d("https://[::1]/ad/", true, true), Verdict::Allow);
        assert_eq!(d("https:///x", true, true), Verdict::Allow);
        assert_eq!(d("", true, true), Verdict::Allow);
        assert_eq!(d("https://広告.example/ad/", true, true), Verdict::Allow);
        let long = format!("https://{}.doubleclick.net/", "a".repeat(300));
        assert_eq!(d(&long, true, true), Verdict::Allow);
    }

    #[test]
    fn replies_by_kind() {
        assert_eq!(reply_for(Verdict::Allow, Kind::Script), None);
        let s = reply_for(Verdict::BlockExternal, Kind::Script).unwrap();
        assert_eq!((s.status, s.body.len()), (200, 0));
        assert!(s.headers.contains("javascript"));
        let i = reply_for(Verdict::BlockDmm, Kind::Image).unwrap();
        assert_eq!(i.status, 200);
        assert!(i.body.starts_with(b"GIF89a") && i.body.ends_with(b";"));
        assert_eq!(reply_for(Verdict::BlockExternal, Kind::Fetch).unwrap().status, 204);
        assert_eq!(reply_for(Verdict::BlockDmm, Kind::Fetch).unwrap().body, b"{}");
        assert_eq!(reply_for(Verdict::BlockDmm, Kind::Other).unwrap().status, 204);
    }

    #[test]
    fn filters_cover_every_rule() {
        let all = filter_patterns(true);
        let ext_only = filter_patterns(false);
        assert_eq!(ext_only.len(), EXTERNAL_BLOCK_DOMAINS.len() * 2);
        assert_eq!(all.len(), (EXTERNAL_BLOCK_DOMAINS.len() + DMM_BLOCK_DOMAINS.len()) * 2 + DMM_BLOCK_PATH_RULES.len());
        assert!(all.contains(&"*://*.doubleclick.net/*".to_string()));
        assert!(all.contains(&"*://doubleclick.net/*".to_string()));
        assert!(all.contains(&"*://*.dmm.com/img/ad/*".to_string()));
        assert!(!ext_only.iter().any(|p| p.contains("dmm")));
    }
}
