//! v1.1.1 診断レポート（不具合の相談用に 1 つのテキストへまとめる）
//!
//! - ログイン情報（Cookie・トークン・合言葉）は入れない：その語を含む行・設定の項目は落とす
//! - 利用者名が入るフォルダ（%USERPROFILE%）は `%USERPROFILE%` に置き換える

use serde_json::Value;

/// 秘密になりうる項目名・行の目印（小文字で比べる）
const SECRET_WORDS: [&str; 8] = ["cookie", "token", "secret", "password", "passwd", "auth", "session_key", "webhook"];

fn is_secret_key(k: &str) -> bool {
    let k = k.to_ascii_lowercase();
    SECRET_WORDS.iter().any(|w| k.contains(w))
}

/// 利用者のフォルダを伏せる（\ と / のどちらの書き方も・JSON の \\ も）
pub fn mask_profile(text: &str, profile: &str) -> String {
    if profile.len() < 4 {
        return text.to_string();
    }
    let mut s = text.to_string();
    let variants = [profile.to_string(), profile.replace('\\', "/"), profile.replace('\\', "\\\\")];
    for v in variants {
        // 大文字小文字の違い（c:\users と C:\Users）も伏せる
        let low = s.to_ascii_lowercase();
        let vl = v.to_ascii_lowercase();
        let mut out = String::with_capacity(s.len());
        let mut i = 0;
        while let Some(p) = low[i..].find(&vl) {
            out.push_str(&s[i..i + p]);
            out.push_str("%USERPROFILE%");
            i += p + vl.len();
        }
        out.push_str(&s[i..]);
        s = out;
    }
    s
}

/// Discord Webhook URL（認証トークンを含む）を強制マスクする
pub fn mask_webhooks(text: &str) -> String {
    const PREFIXES: [&str; 2] = [
        "https://discord.com/api/webhooks/",
        "https://discordapp.com/api/webhooks/",
    ];
    let mut s = text.to_string();
    for pfx in PREFIXES {
        let low = s.to_ascii_lowercase();
        let mut out = String::with_capacity(s.len());
        let mut i = 0;
        while let Some(pos) = low[i..].find(pfx) {
            out.push_str(&s[i..i + pos]);
            out.push_str("[REDACTED_WEBHOOK_URL]");
            let mut end = i + pos + pfx.len();
            let bytes = s.as_bytes();
            while end < bytes.len()
                && !bytes[end].is_ascii_whitespace()
                && !matches!(bytes[end], b'"' | b'\'' | b'<' | b'>' | b')' | b']' | b'\\')
            {
                end += 1;
            }
            i = end;
        }
        out.push_str(&s[i..]);
        s = out;
    }
    s
}

/// 設定の JSON から秘密の項目を落とす（入れ子も）
pub fn strip_secrets(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.retain(|k, _| !is_secret_key(k));
            for x in m.values_mut() {
                strip_secrets(x);
            }
        }
        Value::Array(a) => {
            for x in a {
                strip_secrets(x);
            }
        }
        _ => {}
    }
}

/// ログの末尾 n 行（秘密の語を含む行は落とす）
pub fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| {
        let low = l.to_ascii_lowercase();
        !SECRET_WORDS.iter().any(|w| low.contains(w))
    }).collect();
    let from = lines.len().saturating_sub(n);
    lines[from..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn masks_user_folder_in_all_spellings() {
        let p = "C:\\Users\\taro";
        let t = "a C:\\Users\\taro\\x b c:/users/taro/y c {\"d\":\"C:\\\\Users\\\\taro\\\\z\"}";
        let m = mask_profile(t, p);
        assert!(!m.to_lowercase().contains("taro"), "{m}");
        assert_eq!(m.matches("%USERPROFILE%").count(), 3);
    }

    #[test]
    fn drops_secret_keys_and_lines() {
        let mut v = json!({
            "volume": 50,
            "discord": { "bot_token": "x", "app": 1 },
            "cookies_path": "c",
            "v08_features": { "alert_webhook_url": "https://discord.com/api/webhooks/123/secret" },
            "list": [{ "auth": 1, "ok": 2 }]
        });
        strip_secrets(&mut v);
        assert_eq!(v, json!({ "volume": 50, "discord": { "app": 1 }, "v08_features": {}, "list": [{ "ok": 2 }] }));
        let t = tail_lines("a\nSet-Cookie: x\nwebhook=https://discord.com/api/webhooks/1/2\nb\nc", 2);
        assert_eq!(t, "b\nc");
    }

    #[test]
    fn masks_discord_webhook_urls() {
        let raw = "ok https://example.com/ok url=\"https://discord.com/api/webhooks/12345/abc_DEF-9\" and https://discordapp.com/api/webhooks/999/xyz\nnext";
        let masked = mask_webhooks(raw);
        assert!(!masked.contains("12345/abc_DEF-9"));
        assert!(!masked.contains("999/xyz"));
        assert!(masked.contains("https://example.com/ok"));
        assert_eq!(masked.matches("[REDACTED_WEBHOOK_URL]").count(), 2);
    }
}
