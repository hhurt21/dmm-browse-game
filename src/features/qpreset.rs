//! v1.4.0（B-02）画質プリセット：画質の一式（超解像・シャープ・フィルタ・整数倍・色味・バンディング除去・外部シェーダー 3 枠）に
//! 名前を付けて保存し、ワンクリックで当てる。JSON で書き出し・読み込みして人と共有できる（個人の情報は入らない）。

use serde_json::{json, Map, Value};

pub const MAX_PRESETS: usize = 20;

/// 保存・読み込みしてよい項目だけを、正しい形・範囲に直して残す（知らない項目・おかしな値は捨てる）
pub fn sanitize(v: &Value) -> Value {
    let mut m = Map::new();
    if let Some(s) = v["gpu_upscale"].as_str().filter(|s| matches!(*s, "off" | "fsr1" | "anime4k" | "cas" | "anime4k_cnn")) {
        m.insert("gpu_upscale".into(), json!(s));
    }
    if let Some(n) = v["gpu_sharpness"].as_u64() {
        m.insert("gpu_sharpness".into(), json!(n.min(100)));
    }
    if let Some(s) = v["css_filter"].as_str().filter(|s| matches!(*s, "off" | "pixelated")) {
        m.insert("css_filter".into(), json!(s));
    }
    for k in ["integer_scale", "deband", "stretch_fill"] {
        if let Some(b) = v[k].as_bool() {
            m.insert(k.into(), json!(b));
        }
    }
    for (k, lo, hi) in [("color_brightness", -30, 30), ("color_contrast", -30, 30), ("color_saturation", -50, 50), ("color_warmth", 0, 100)] {
        if let Some(n) = v[k].as_i64() {
            m.insert(k.into(), json!(n.clamp(lo, hi)));
        }
    }
    for k in ["external_shader_pre", "external_shader", "external_shader_down"] {
        if let Some(s) = v[k].as_str() {
            // ファイル名だけ（フォルダの指定・.. は受け付けない）
            let ok = s.is_empty() || (s.to_ascii_lowercase().ends_with(".hlsl") && !s.contains(['/', '\\', ':']) && !s.contains("..") && s.len() <= 120);
            if ok {
                m.insert(k.into(), json!(s));
            }
        }
    }
    Value::Object(m)
}

fn clean_name(s: &str) -> String {
    s.trim().chars().filter(|c| !c.is_control()).take(30).collect()
}

/// 名前で足す（同じ名前は上書き）。上限を超えたら古いものから消す
pub fn upsert(list: &mut Vec<(String, Value)>, name: &str, v: &Value) -> bool {
    let name = clean_name(name);
    if name.is_empty() {
        return false;
    }
    let v = sanitize(v);
    if v.as_object().map(|o| o.is_empty()).unwrap_or(true) {
        return false;
    }
    match list.iter_mut().find(|(n, _)| *n == name) {
        Some(x) => x.1 = v,
        None => list.push((name, v)),
    }
    while list.len() > MAX_PRESETS {
        list.remove(0);
    }
    true
}

pub fn to_json(list: &[(String, Value)]) -> Value {
    Value::Array(list.iter().map(|(n, v)| json!({ "name": n, "v": v })).collect())
}

pub fn from_json(v: &Value) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    for x in v.as_array().cloned().unwrap_or_default() {
        upsert(&mut out, x["name"].as_str().unwrap_or(""), &x["v"]);
    }
    out
}

/// 書き出すファイルの中身
pub fn export_text(list: &[(String, Value)]) -> String {
    serde_json::to_string_pretty(&json!({ "play_cockpit_quality_presets": 1, "presets": to_json(list) })).unwrap_or_default()
}

/// 読み込み：今の一覧へ足す（同じ名前は上書き）。足した数を返す
pub fn import_text(list: &mut Vec<(String, Value)>, text: &str) -> Result<usize, String> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| "JSON として読めませんでした".to_string())?;
    let arr = if v["presets"].is_array() { &v["presets"] } else { &v };
    let add = from_json(arr);
    if add.is_empty() {
        return Err("画質プリセットが入っていませんでした".into());
    }
    let n = add.len();
    for (name, val) in add {
        upsert(list, &name, &val);
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_known_safe_values() {
        let v = sanitize(&json!({
            "gpu_upscale": "anime4k_cnn", "gpu_sharpness": 250, "css_filter": "evil", "integer_scale": true,
            "color_brightness": -99, "external_shader": "..\\\\x.hlsl", "external_shader_down": "SSimDownscaler.hlsl",
            "cookie": "secret", "win_x": 10
        }));
        assert_eq!(v, json!({ "gpu_upscale": "anime4k_cnn", "gpu_sharpness": 100, "integer_scale": true, "color_brightness": -30, "external_shader_down": "SSimDownscaler.hlsl" }));
    }

    #[test]
    fn export_import_roundtrip() {
        let mut a = Vec::new();
        assert!(upsert(&mut a, " 2D くっきり ", &json!({ "gpu_upscale": "cas", "gpu_sharpness": 40 })));
        assert!(!upsert(&mut a, "空", &json!({ "x": 1 })));
        let text = export_text(&a);
        let mut b = Vec::new();
        assert_eq!(import_text(&mut b, &text), Ok(1));
        assert_eq!(b[0].0, "2D くっきり");
        assert_eq!(b[0].1["gpu_sharpness"], 40);
        assert!(import_text(&mut b, "{}").is_err());
    }
}
