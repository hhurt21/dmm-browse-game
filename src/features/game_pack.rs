//! v1.5.0（D-04）ゲーム別の「推奨設定パック」：解像度・余白・ゲーム専用の画質・FPS 上限・Wiki の検索 URL・
//! そのゲームの毎日のタイマーを 1 つの JSON にして、人と共有する。
//! 個人の情報（メモ・タグ・プレイ時間・窓の位置・ログイン）は入れない。

use serde_json::{json, Value};

use crate::config::{GameEntry, HOST_DMM, HOST_FANZA};

pub fn export(g: &GameEntry, daily_timers: &[(String, u8, u8, String)]) -> Value {
    json!({
        "play_cockpit_game_pack": 1,
        "game": {
            "id": g.id, "host": g.host, "name": g.name,
            "width": g.width, "height": g.height, "offset_x": g.offset_x, "offset_y": g.offset_y,
            "gpu_upscale": g.gpu_upscale, "gpu_sharpness": g.gpu_sharpness, "css_filter": g.css_filter, "integer_scale": g.integer_scale,
            "fps_limit": g.fps_limit, "wiki_search": g.wiki_search,
        },
        "daily_timers": daily_timers.iter().map(|(l, h, m, a)| json!({ "label": l, "hour": h, "minute": m, "action": a })).collect::<Vec<_>>(),
    })
}

/// 読み込んだパック（確かめて整えたもの）
#[derive(Debug, PartialEq)]
pub struct Pack {
    pub id: String,
    pub host: String,
    pub name: String,
    pub size: (u32, u32, i32, i32),
    pub gpu_upscale: Option<String>,
    pub gpu_sharpness: Option<u8>,
    pub css_filter: Option<String>,
    pub integer_scale: Option<bool>,
    pub fps_limit: Option<u32>,
    pub wiki_search: String,
    pub timers: Vec<(String, u8, u8, String)>,
}

pub fn parse(text: &str) -> Result<Pack, String> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| "JSON として読めませんでした".to_string())?;
    if v["play_cockpit_game_pack"].as_u64().is_none()
        && v["dmm_gamedeck_game_pack"].as_u64().is_none()
        && v["dmm_fast_player_game_pack"].as_u64().is_none()
    {
        return Err("推奨設定パックではありませんでした".into());
    }
    let g = &v["game"];
    let id = g["id"].as_str().unwrap_or("").trim().to_string();
    if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err("ゲームの ID がありません".into());
    }
    let host = g["host"].as_str().unwrap_or("").to_string();
    if host != HOST_DMM && host != HOST_FANZA {
        return Err("DMM / FANZA のゲームではありませんでした".into());
    }
    let w = g["width"].as_u64().unwrap_or(0) as u32;
    let h = g["height"].as_u64().unwrap_or(0) as u32;
    let (w, h) = if (320..=2560).contains(&w) && (240..=1440).contains(&h) { (w, h) } else { (0, 0) };
    let timers = v["daily_timers"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .take(20)
        .filter_map(|t| {
            let label: String = t["label"].as_str()?.trim().chars().filter(|c| !c.is_control()).take(40).collect();
            let hour = t["hour"].as_u64()?.min(23) as u8;
            let minute = t["minute"].as_u64()?.min(59) as u8;
            (!label.is_empty()).then(|| (label, hour, minute, crate::timer::norm_timer_action(t["action"].as_str().unwrap_or(""))))
        })
        .collect();
    Ok(Pack {
        name: g["name"].as_str().unwrap_or(&id).trim().chars().filter(|c| !c.is_control()).take(60).collect(),
        id,
        host,
        size: (w, h, g["offset_x"].as_i64().unwrap_or(0).clamp(-100, 200) as i32, g["offset_y"].as_i64().unwrap_or(0).clamp(-100, 200) as i32),
        gpu_upscale: g["gpu_upscale"].as_str().filter(|s| matches!(*s, "off" | "fsr1" | "anime4k" | "cas" | "anime4k_cnn")).map(str::to_string),
        gpu_sharpness: g["gpu_sharpness"].as_u64().map(|n| n.min(100) as u8),
        css_filter: g["css_filter"].as_str().filter(|s| matches!(*s, "off" | "pixelated")).map(str::to_string),
        integer_scale: g["integer_scale"].as_bool(),
        fps_limit: g["fps_limit"].as_u64().filter(|n| matches!(*n, 0 | 15 | 30 | 60)).map(|n| n as u32),
        wiki_search: crate::features::ocr::sanitize_search_url(g["wiki_search"].as_str().unwrap_or("")),
        timers,
    })
}

/// パックをゲームに当てる（名前・メモ・プレイ時間などはそのまま）
pub fn apply(p: &Pack, g: &mut GameEntry) {
    if p.size.0 > 0 {
        g.width = p.size.0;
        g.height = p.size.1;
    }
    g.offset_x = p.size.2;
    g.offset_y = p.size.3;
    g.gpu_upscale = p.gpu_upscale.clone();
    g.gpu_sharpness = p.gpu_sharpness;
    g.css_filter = p.css_filter.clone();
    g.integer_scale = p.integer_scale;
    if p.fps_limit.is_some() {
        g.fps_limit = p.fps_limit;
    }
    if !p.wiki_search.is_empty() {
        g.wiki_search = p.wiki_search.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_without_personal_data() {
        let mut g = GameEntry::new_basic("aigis".into(), "千年戦争アイギス R".into(), HOST_FANZA.into(), 960, 640, 5);
        g.memo = "秘密のメモ".into();
        g.tags = "放置".into();
        g.play_secs_total = 9999;
        g.gpu_upscale = Some("cas".into());
        let v = export(&g, &[("遠征".into(), 4, 0, "notify".into())]);
        let text = v.to_string();
        assert!(!text.contains("秘密のメモ") && !text.contains("放置") && !text.contains("9999"));
        let p = parse(&text).unwrap();
        assert_eq!(p.id, "aigis");
        assert_eq!(p.size, (960, 640, 5, 0));
        assert_eq!(p.timers, vec![("遠征".to_string(), 4, 0, "notify".to_string())]);
        let mut h = GameEntry::new_basic("aigis".into(), "x".into(), HOST_FANZA.into(), 0, 0, 0);
        apply(&p, &mut h);
        assert_eq!((h.width, h.height, h.gpu_upscale.as_deref()), (960, 640, Some("cas")));
        assert!(parse("{\"game\":{}}").is_err());
        assert!(parse(&json!({ "play_cockpit_game_pack": 1, "game": { "id": "a/../b", "host": HOST_DMM } }).to_string()).is_err());
    }
}
