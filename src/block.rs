//! DMM / FANZA のゲームページに載っている広告・解析・SNS 計測通信を止める。
//! dmm.co.jp / dmm.com 本体、ゲーム CDN・API、Google reCAPTCHA（ログインのロボット確認）は止めない。

pub fn blocked_urls(extra_dmm: bool) -> Vec<String> {
    let raw = crate::codec::asset_str(crate::codec::ASSET_BLOCKED_PATTERNS_TXT);
    let mut urls = Vec::new();
    let mut in_extra = false;
    for l in raw.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if l == "---" {
            in_extra = true;
            if !extra_dmm {
                break;
            }
            continue;
        }
        if !in_extra || extra_dmm {
            urls.push(format!("*://{l}/*"));
        }
    }
    urls
}

pub fn set_blocked_urls_params(extra_dmm: bool) -> String {
    serde_json::json!({ "urls": blocked_urls(extra_dmm) }).to_string()
}
