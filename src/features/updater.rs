//! 更新チェックの補助と SHA-256 ハッシュ計算（Windows CNG）。
//!
//! セキュリティ上の理由（未署名バイナリの自動差し替え防止）から、一般公開版ではアプリ内での
//! `.exe` 自動ダウンロード・自己置換は行わず、GitHub Releases ページを既定ブラウザで開く案内のみを行う。

pub const RELEASES_PAGE_URL: &str = "https://github.com/hhurt21/dmm-browse-game/releases";

/// リリースの案内先として開いてよい安全な HTTPS URL かどうかを検証する
pub fn is_allowed_release_url(url: &str) -> bool {
    let t = url.trim();
    // リポジトリは play-cockpit から dmm-browse-game へ改名済み。GitHub は新しい名前の URL を返す
    (t == RELEASES_PAGE_URL
        || t.starts_with("https://github.com/hhurt21/dmm-browse-game/releases/")
        || t.starts_with("https://github.com/hhurt21/play-cockpit/releases/"))
        && !t.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// SHA-256（Windows の CNG）。小文字 16 進 64 文字
pub fn sha256_hex(data: &[u8]) -> Option<String> {
    use windows::Win32::Security::Cryptography::{
        BCryptCloseAlgorithmProvider, BCryptHash, BCryptOpenAlgorithmProvider, BCRYPT_ALG_HANDLE,
        BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_SHA256_ALGORITHM,
    };
    unsafe {
        let mut alg = BCRYPT_ALG_HANDLE::default();
        if BCryptOpenAlgorithmProvider(
            &mut alg,
            BCRYPT_SHA256_ALGORITHM,
            None,
            BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
        )
        .is_err()
        {
            return None;
        }
        let mut out = [0u8; 32];
        let ok = BCryptHash(alg, None, data, &mut out).is_ok();
        let _ = BCryptCloseAlgorithmProvider(alg, 0);
        ok.then(|| out.iter().map(|b| format!("{b:02x}")).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_value() {
        assert_eq!(
            sha256_hex(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn release_url_is_strictly_scoped_to_repo() {
        assert!(is_allowed_release_url("https://github.com/hhurt21/dmm-browse-game/releases"));
        assert!(is_allowed_release_url("https://github.com/hhurt21/play-cockpit/releases/tag/v0.2.0"));
        assert!(is_allowed_release_url("https://github.com/hhurt21/dmm-browse-game/releases/tag/v0.1.2"));
        assert!(is_allowed_release_url(RELEASES_PAGE_URL));
        assert!(!is_allowed_release_url("https://github.com/other/repo/releases"));
        assert!(!is_allowed_release_url("https://evil.example.com/"));
        assert!(!is_allowed_release_url("http://github.com/hhurt21/play-cockpit/releases"));
    }
}
