//! ゲームのサーバーを、近い所から引く。
//!
//! Windows の DNS が 8.8.8.8 などのとき、WebView2 は自動で dns.google の DNS over HTTPS に切り替える。
//! その答えは台湾の CloudFront になることがあり、画像 1 枚が 58 ms → 222 ms と遅い（2026-12-26 に大阪と比べて計測）。
//! ゲームは画像を 1 枚ずつ取るので、初めて開く画面で 60 秒ほど操作が効かなくなっていた。
//! そこで自動の切り替えだけを止め、Windows の DNS にそのまま従わせる。
//!
//! WebView2 はこの選択を、起動するときに `EBWebView\Local State` から読む。

use std::path::Path;

const PREF: &str = "\"dns_over_https\"";
const OFF: &str = r#""dns_over_https":{"mode":"off","templates":""}"#;

/// ブラウザを起動する前に呼ぶ。書くのは初回だけ（ブラウザが値を持ち続ける）
pub fn prepare(udf: &Path) {
    let dir = udf.join("EBWebView");
    let file = dir.join("Local State");
    let now = match std::fs::read_to_string(&file) {
        Ok(s) => Some(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return,
    };
    let Some(text) = with_auto_off(now.as_deref()) else { return };
    // 動いているブラウザの下では書かない（終わるときに上書きされるため）。次の起動で書く
    if in_use(&dir.join("lockfile")) || windows_encrypts() {
        return;
    }
    // ログインの鍵も入っているファイルなので、丸ごと入れ替えるか、何もしないか
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = crate::config_store::write_atomic(&file, text.as_bytes());
    }
}

/// 書き換えた中身。変える必要が無い・読めない形のときは None。ほかの値は 1 文字も変えない
fn with_auto_off(now: Option<&str>) -> Option<String> {
    let text = now.unwrap_or("{}");
    if text.contains(PREF) {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let empty = v.as_object()?.is_empty();
    let rest = text.trim_start().strip_prefix('{')?;
    Some(format!("{{{OFF}{}{rest}", if empty { "" } else { "," }))
}

fn in_use(lock: &Path) -> bool {
    lock.exists() && std::fs::OpenOptions::new().write(true).open(lock).is_err()
}

/// Windows の設定で DNS の暗号化を選んでいるか（そのときはユーザーの選択を優先する）。
/// 選ぶと `DohInterfaceSettings\Doh`（IPv6 は `Doh6`）の下にサーバーごとのキーができる。やめると空のキーだけが残る
fn windows_encrypts() -> bool {
    use windows::Win32::System::Registry::{RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ};
    let mut root = HKEY::default();
    let path = windows::core::w!("SYSTEM\\CurrentControlSet\\Services\\Dnscache\\InterfaceSpecificParameters");
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path, None, KEY_READ, &mut root) }.is_err() {
        return false;
    }
    let found = (0..256)
        .map_while(|i| sub_key(root, i))
        .any(|card| ["Doh", "Doh6"].iter().any(|k| has_servers(root, &format!("{card}\\DohInterfaceSettings\\{k}"))));
    let _ = unsafe { windows::Win32::System::Registry::RegCloseKey(root) };
    found
}

fn sub_key(key: windows::Win32::System::Registry::HKEY, index: u32) -> Option<String> {
    let mut name = [0u16; 256];
    let mut len = name.len() as u32;
    let r = unsafe {
        windows::Win32::System::Registry::RegEnumKeyExW(key, index, Some(windows::core::PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None)
    };
    r.is_ok().then(|| String::from_utf16_lossy(&name[..len as usize]))
}

fn has_servers(root: windows::Win32::System::Registry::HKEY, path: &str) -> bool {
    use windows::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, HKEY, KEY_READ};
    let mut key = HKEY::default();
    if unsafe { RegOpenKeyExW(root, &windows::core::HSTRING::from(path), None, KEY_READ, &mut key) }.is_err() {
        return false;
    }
    let any = sub_key(key, 0).is_some();
    let _ = unsafe { RegCloseKey(key) };
    any
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_dns_choice_is_added() {
        let before = r#"{"os_crypt":{"encrypted_key":"abc="},"n":13411111111111111.5}"#;
        let after = with_auto_off(Some(before)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&after).unwrap();
        assert_eq!(v["dns_over_https"]["mode"], "off");
        assert!(after.ends_with(&before[1..]));
        assert_eq!(with_auto_off(Some(&after)), None);
    }

    #[test]
    fn new_and_broken_files() {
        for t in [None, Some("{}"), Some(" { } ")] {
            assert!(serde_json::from_str::<serde_json::Value>(&with_auto_off(t).unwrap()).is_ok());
        }
        assert_eq!(with_auto_off(Some("{\"os_crypt\":")), None);
        assert_eq!(with_auto_off(Some("[]")), None);
        assert_eq!(with_auto_off(Some("")), None);
    }

    #[test]
    fn a_running_browser_is_left_alone() {
        use std::os::windows::fs::OpenOptionsExt;
        let udf = std::env::temp_dir().join(format!("near-dns-{}", std::process::id()));
        let dir = udf.join("EBWebView");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("Local State");
        std::fs::write(&state, r#"{"a":1}"#).unwrap();
        let held = std::fs::OpenOptions::new().write(true).create(true).truncate(true).share_mode(1).open(dir.join("lockfile")).unwrap();
        prepare(&udf);
        assert_eq!(std::fs::read_to_string(&state).unwrap(), r#"{"a":1}"#);
        drop(held);
        assert!(!in_use(&dir.join("lockfile")));
        let _ = std::fs::remove_dir_all(&udf);
    }
}
