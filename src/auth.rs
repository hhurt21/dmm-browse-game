//! PlayCockpit 用のログイン状態をバージョン共通で保持するモジュール。
//!
//! - `%LOCALAPPDATA%\DmmSharedAuth\cookies.dpapi`（ポータブル時は `data\cookies.dpapi`）に
//!   Windows DPAPI（現在ユーザー専用暗号化）で保存する。
//! - 配布用の `.exe` には一切含まれず、別 PC / 別ユーザーへ `.exe` を渡したときは必ず新規ログインが必要。
//! - PlayCockpit のアップデートでバイナリが入れ替わってもログイン状態を維持する。

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2Cookie, ICoreWebView2CookieManager, ICoreWebView2_2,
    COREWEBVIEW2_COOKIE_SAME_SITE_KIND,
};
use webview2_com::{take_pwstr, GetCookiesCompletedHandler};
use windows::core::{Interface, BOOL, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

const DPAPI_ENTROPY: &[u8] = b"DmmSharedAuth-CookieStore-v1";

#[derive(Clone, Debug, PartialEq)]
pub struct SavedCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub expires: f64,
    pub is_session: bool,
    pub http_only: bool,
    pub secure: bool,
    pub same_site: i32,
}

impl SavedCookie {
    fn to_json(&self) -> Value {
        json!({
            "n": self.name,
            "v": self.value,
            "d": self.domain,
            "p": self.path,
            "e": self.expires,
            "s": self.is_session,
            "h": self.http_only,
            "x": self.secure,
            "ss": self.same_site,
        })
    }

    fn from_json(v: &Value) -> Option<Self> {
        let name = v["n"].as_str()?.to_string();
        let value = v["v"].as_str()?.to_string();
        let domain = v["d"].as_str()?.to_string();
        let path = v["p"].as_str().unwrap_or("/").to_string();
        if name.is_empty() || domain.is_empty() {
            return None;
        }
        Some(Self {
            name,
            value,
            domain,
            path,
            expires: v["e"].as_f64().unwrap_or(-1.0),
            is_session: v["s"].as_bool().unwrap_or(false),
            http_only: v["h"].as_bool().unwrap_or(false),
            secure: v["x"].as_bool().unwrap_or(false),
            same_site: v["ss"].as_i64().unwrap_or(0) as i32,
        })
    }

    fn is_expired(&self, now_unix: f64) -> bool {
        !self.is_session && self.expires > 0.0 && self.expires < now_unix
    }
}

pub fn shared_auth_path() -> PathBuf {
    // v1.5.0（D-03）ポータブルではログインも data の中へ（DPAPI はこの PC・このユーザー専用なので、別の PC では入り直し）
    if let Some(d) = crate::winutil::portable_dir() {
        return d.join("cookies.dpapi");
    }
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("DmmSharedAuth")
        .join("cookies.dpapi")
}

pub fn has_saved_auth_at(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
}

#[allow(dead_code)]
pub fn has_saved_auth() -> bool {
    has_saved_auth_at(&shared_auth_path())
}

pub fn is_dmm_domain(domain: &str) -> bool {
    let d = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    d == "dmm.com"
        || d.ends_with(".dmm.com")
        || d == "dmm.co.jp"
        || d.ends_with(".dmm.co.jp")
}

pub fn has_dmm_login_cookies(cookies: &[SavedCookie]) -> bool {
    const AUTH_NAMES: &[&str] = &[
        "login_secure_id",
        "login_session_id",
        "secid",
        "has_logged_in",
        "int_sesid",
        "cks",
        "cdp",
        "l_id",
        "dmm_session",
        "session_id",
    ];
    cookies.iter().any(|c| {
        if !is_dmm_domain(&c.domain) || c.value.is_empty() {
            return false;
        }
        let lower = c.name.to_ascii_lowercase();
        AUTH_NAMES.contains(&lower.as_str()) || (c.http_only && c.value.len() >= 12)
    })
}

pub fn merge_cookies(
    existing: Vec<SavedCookie>,
    incoming: Vec<SavedCookie>,
    now_unix: f64,
) -> Vec<SavedCookie> {
    let mut map: HashMap<(String, String, String), SavedCookie> = HashMap::new();
    for c in existing.into_iter().chain(incoming) {
        if !is_dmm_domain(&c.domain) || c.is_expired(now_unix) {
            continue;
        }
        let key = (c.domain.to_ascii_lowercase(), c.path.clone(), c.name.clone());
        map.insert(key, c);
    }
    let mut out: Vec<SavedCookie> = map.into_values().collect();
    out.ssort_by(|a, b| {
        a.domain
            .cmp(&b.domain)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

fn now_unix_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn dpapi_protect(plain: &[u8]) -> Option<Vec<u8>> {
    if plain.is_empty() {
        return None;
    }
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(plain.len()).ok()?,
        pbData: plain.as_ptr() as *mut u8,
    };
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &in_blob,
            PCWSTR::null(),
            Some(&entropy_blob),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .ok()?;
        if out_blob.pbData.is_null() {
            return None;
        }
        if out_blob.cbData == 0 {
            let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut core::ffi::c_void)));
            return None;
        }
        let res = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut core::ffi::c_void)));
        Some(res)
    }
}

pub fn dpapi_unprotect(cipher: &[u8]) -> Option<Vec<u8>> {
    if cipher.is_empty() {
        return None;
    }
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(cipher.len()).ok()?,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            Some(&entropy_blob),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .ok()?;
        if out_blob.pbData.is_null() {
            return None;
        }
        if out_blob.cbData == 0 {
            let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut core::ffi::c_void)));
            return None;
        }
        let res = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut core::ffi::c_void)));
        Some(res)
    }
}

fn load_cookies_from_path(path: &Path) -> Vec<SavedCookie> {
    let Ok(cipher) = std::fs::read(path) else {
        return Vec::new();
    };
    let Some(plain) = dpapi_unprotect(&cipher) else {
        return Vec::new();
    };
    let Some(val) = std::str::from_utf8(&plain).ok().and_then(|s| serde_json::from_str::<Value>(s).ok()) else {
        return Vec::new();
    };
    let Some(arr) = val["cookies"].as_array() else {
        return Vec::new();
    };
    arr.iter().filter_map(SavedCookie::from_json).collect()
}

static AUTH_STORE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn save_cookies_to_path_unlocked(path: &Path, cookies: &[SavedCookie]) -> bool {
    let payload = json!({
        "ver": 1,
        "saved_at": now_unix_secs().round() as i64,
        "cookies": cookies.iter().map(SavedCookie::to_json).collect::<Vec<_>>(),
    });
    let Ok(plain) = serde_json::to_vec(&payload) else {
        return false;
    };
    let Some(cipher) = dpapi_protect(&plain) else {
        return false;
    };
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("dpapi.tmp.{}.{seq}", std::process::id()));
    if std::fs::write(&tmp, &cipher).is_err() {
        return false;
    }
    if std::fs::rename(&tmp, path).is_err() {
        let copied = std::fs::copy(&tmp, path).is_ok();
        let _ = std::fs::remove_file(&tmp);
        if !copied {
            return false;
        }
    }
    true
}

fn cookie_manager(core: &ICoreWebView2) -> Option<ICoreWebView2CookieManager> {
    unsafe { core.cast::<ICoreWebView2_2>().ok()?.CookieManager().ok() }
}

fn extract_cookie(cookie: &ICoreWebView2Cookie) -> Option<SavedCookie> {
    unsafe {
        let mut name_ptr = PWSTR::null();
        let mut val_ptr = PWSTR::null();
        let mut dom_ptr = PWSTR::null();
        let mut path_ptr = PWSTR::null();
        let name_ok = cookie.Name(&mut name_ptr).is_ok();
        let name = take_pwstr(name_ptr);
        if !name_ok {
            return None;
        }
        let val_ok = cookie.Value(&mut val_ptr).is_ok();
        let value = take_pwstr(val_ptr);
        if !val_ok {
            return None;
        }
        let dom_ok = cookie.Domain(&mut dom_ptr).is_ok();
        let domain = take_pwstr(dom_ptr);
        if !dom_ok {
            return None;
        }
        let path_ok = cookie.Path(&mut path_ptr).is_ok();
        let path = take_pwstr(path_ptr);
        if !path_ok {
            return None;
        }
        if name.is_empty() || domain.is_empty() {
            return None;
        }
        let mut expires = -1.0f64;
        let _ = cookie.Expires(&mut expires);
        let mut is_session = BOOL(0);
        let _ = cookie.IsSession(&mut is_session);
        let mut http_only = BOOL(0);
        let _ = cookie.IsHttpOnly(&mut http_only);
        let mut secure = BOOL(0);
        let _ = cookie.IsSecure(&mut secure);
        let mut same_site = COREWEBVIEW2_COOKIE_SAME_SITE_KIND::default();
        let _ = cookie.SameSite(&mut same_site);

        Some(SavedCookie {
            name,
            value,
            domain,
            path: if path.is_empty() { "/".to_string() } else { path },
            expires,
            is_session: is_session.as_bool(),
            http_only: http_only.as_bool(),
            secure: secure.as_bool(),
            same_site: same_site.0,
        })
    }
}

/// 指定パスの DPAPI ストアから DMM / FANZA の Cookie を同期復元する。
pub fn restore_dmm_cookies_at(core: &ICoreWebView2, path: &Path) -> usize {
    let cookies = load_cookies_from_path(path);
    if cookies.is_empty() {
        return 0;
    }
    let Some(mgr) = cookie_manager(core) else {
        return 0;
    };
    let now = now_unix_secs();
    let mut restored = 0usize;
    unsafe {
        for c in cookies {
            if !is_dmm_domain(&c.domain) || c.is_expired(now) {
                continue;
            }
            let Ok(cookie) = mgr.CreateCookie(
                &HSTRING::from(&c.name),
                &HSTRING::from(&c.value),
                &HSTRING::from(&c.domain),
                &HSTRING::from(&c.path),
            ) else {
                continue;
            };
            if !c.is_session && c.expires > 0.0 {
                let _ = cookie.SetExpires(c.expires);
            }
            let _ = cookie.SetIsHttpOnly(c.http_only);
            let _ = cookie.SetIsSecure(c.secure);
            let _ = cookie.SetSameSite(COREWEBVIEW2_COOKIE_SAME_SITE_KIND(c.same_site));
            if mgr.AddOrUpdateCookie(&cookie).is_ok() {
                restored += 1;
            }
        }
    }
    restored
}

/// 共有 DPAPI ストアから DMM / FANZA の Cookie を同期復元する。
/// WebView2 の初回 DMM 遷移前に呼ぶことで、両アプリ・全バージョン間でログイン状態を維持する。
#[allow(dead_code)]
pub fn restore_dmm_cookies(core: &ICoreWebView2) -> usize {
    restore_dmm_cookies_at(core, &shared_auth_path())
}

/// 現在の WebView2 から DMM / FANZA のログイン Cookie を非同期取得し、
/// 指定ストアとマージして DPAPI 暗号化保存する（未ログイン時は上書きしない）。
pub fn save_dmm_cookies_async_at(core: &ICoreWebView2, path: PathBuf) {
    let Some(mgr) = cookie_manager(core) else {
        return;
    };
    let handler = GetCookiesCompletedHandler::create(Box::new(move |hr, list| {
        if hr.is_err() {
            return Ok(());
        }
        let Some(list) = list else {
            return Ok(());
        };
        let mut incoming = Vec::new();
        unsafe {
            let mut count = 0u32;
            if list.Count(&mut count).is_ok() {
                for i in 0..count {
                    if let Ok(c) = list.GetValueAtIndex(i) {
                        if let Some(sc) = extract_cookie(&c) {
                            if is_dmm_domain(&sc.domain) {
                                incoming.push(sc);
                            }
                        }
                    }
                }
            }
        }
        if !has_dmm_login_cookies(&incoming) {
            return Ok(());
        }
        std::thread::spawn(move || {
            let _guard = AUTH_STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let existing = load_cookies_from_path(&path);
            let merged = merge_cookies(existing, incoming, now_unix_secs());
            if !merged.is_empty() {
                let _ = save_cookies_to_path_unlocked(&path, &merged);
            }
        });
        Ok(())
    }));
    unsafe {
        let _ = mgr.GetCookies(PCWSTR::null(), &handler);
    }
}

#[allow(dead_code)]
pub fn save_dmm_cookies_async(core: &ICoreWebView2) {
    save_dmm_cookies_async_at(core, shared_auth_path());
}

/// 指定ストアのログイン情報を削除し、現在の WebView2 の DMM / FANZA Cookie も消去する。
pub fn clear_saved_auth_at(core: Option<&ICoreWebView2>, path: &Path) {
    {
        let _guard = AUTH_STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = std::fs::remove_file(path);
    }
    let Some(core) = core else {
        return;
    };
    let Some(mgr) = cookie_manager(core) else {
        return;
    };
    let mgr_del = mgr.clone();
    let handler = GetCookiesCompletedHandler::create(Box::new(move |hr, list| {
        if hr.is_err() {
            return Ok(());
        }
        let Some(list) = list else {
            return Ok(());
        };
        unsafe {
            let mut count = 0u32;
            if list.Count(&mut count).is_ok() {
                for i in 0..count {
                    if let Ok(c) = list.GetValueAtIndex(i) {
                        let mut dom_ptr = PWSTR::null();
                        if c.Domain(&mut dom_ptr).is_ok() {
                            let dom = take_pwstr(dom_ptr);
                            if is_dmm_domain(&dom) {
                                let _ = mgr_del.DeleteCookie(&c);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }));
    unsafe {
        let _ = mgr.GetCookies(PCWSTR::null(), &handler);
    }
}

#[allow(dead_code)]
pub fn clear_saved_auth(core: Option<&ICoreWebView2>) {
    clear_saved_auth_at(core, &shared_auth_path());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(domain: &str, name: &str, value: &str, expires: f64, is_session: bool, http_only: bool) -> SavedCookie {
        SavedCookie {
            name: name.into(),
            value: value.into(),
            domain: domain.into(),
            path: "/".into(),
            expires,
            is_session,
            http_only,
            secure: true,
            same_site: 1,
        }
    }

    #[test]
    fn dmm_domain_filter_is_strict() {
        assert!(is_dmm_domain(".dmm.co.jp"));
        assert!(is_dmm_domain("play.games.dmm.co.jp"));
        assert!(is_dmm_domain("accounts.dmm.com"));
        assert!(is_dmm_domain("dmm.com"));
        assert!(!is_dmm_domain("notdmm.com"));
        assert!(!is_dmm_domain("dmm.co.jp.evil.example"));
        assert!(!is_dmm_domain("google.com"));
    }

    #[test]
    fn login_cookie_detection_guards_against_empty_overwrite() {
        let guest = vec![mk(".dmm.co.jp", "guest_flag", "1", 0.0, true, false)];
        assert!(!has_dmm_login_cookies(&guest));

        let logged_in = vec![
            mk(".dmm.co.jp", "guest_flag", "1", 0.0, true, false),
            mk(".dmm.co.jp", "login_secure_id", "abcdef123456", 0.0, true, true),
        ];
        assert!(has_dmm_login_cookies(&logged_in));

        let httponly_fallback = vec![mk("accounts.dmm.com", "custom_auth_tok", "0123456789abcdef", 0.0, true, true)];
        assert!(has_dmm_login_cookies(&httponly_fallback));
    }

    #[test]
    fn merge_keeps_both_dmm_and_fanza_and_drops_expired() {
        let existing = vec![
            mk(".dmm.com", "login_secure_id", "old_com", 2000.0, false, true),
            mk(".dmm.co.jp", "login_secure_id", "old_jp", 2000.0, false, true),
            mk(".dmm.co.jp", "expired_tok", "dead", 500.0, false, true),
        ];
        let incoming = vec![
            mk(".dmm.co.jp", "login_secure_id", "new_jp", 3000.0, false, true),
            mk(".dmm.co.jp", "session_tok", "sess_val", -1.0, true, true),
            mk("google.com", "NID", "ignored", 3000.0, false, true),
        ];
        let merged = merge_cookies(existing, incoming, 1000.0);
        assert_eq!(merged.len(), 3);
        assert!(merged.iter().any(|c| c.domain == ".dmm.com" && c.value == "old_com"));
        assert!(merged.iter().any(|c| c.domain == ".dmm.co.jp" && c.value == "new_jp"));
        assert!(merged.iter().any(|c| c.domain == ".dmm.co.jp" && c.name == "session_tok"));
    }

    #[test]
    fn dpapi_roundtrip_works_on_windows() {
        let secret = br#"{"ver":1,"cookies":[{"n":"secid","v":"tok_1234567890"}]}"#;
        let enc = dpapi_protect(secret).expect("DPAPI protect should succeed");
        assert_ne!(enc.as_slice(), secret);
        let dec = dpapi_unprotect(&enc).expect("DPAPI unprotect should succeed");
        assert_eq!(dec.as_slice(), secret);
    }
}
