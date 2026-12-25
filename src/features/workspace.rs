//! #7 ワークスペース配置＆マルチモニタ記憶。
//!
//! 「周回用（サブモニタ 4 分割）」「攻略用（メイン拡大＋分離タブ窓）」のような配置を名前を付けて保存し、
//! ワンクリックで戻す。保存するのは、メインウィンドウの位置・大きさ・表示モード・Multi-View のレイアウト、
//! メインに置くゲーム、分離ウィンドウごとの位置・大きさ・タブ（ゲーム）・前面タブ。
//! 位置は物理 px のスクリーン座標なので、モニタの並びが同じならそのモニタに戻る。

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct DetachedLayout {
    /// [x, y, w, h]（物理 px）
    pub bounds: [i32; 4],
    pub tabs: Vec<String>,
    pub active: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Workspace {
    pub name: String,
    pub main_bounds: Option<[i32; 4]>,
    pub main_maximized: bool,
    /// "launcher" / "multi" / "single"
    pub view: String,
    pub mv_layout: String,
    pub main_games: Vec<String>,
    pub single_game: Option<String>,
    pub detached: Vec<DetachedLayout>,
    pub volumes: BTreeMap<String, u8>,
}

fn keys(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).filter(|s| !s.is_empty()).take(16).collect())
        .unwrap_or_default()
}

fn bounds(v: &Value) -> Option<[i32; 4]> {
    let a: Vec<i32> = v.as_array()?.iter().filter_map(|x| x.as_i64().map(|n| n as i32)).collect();
    (a.len() == 4 && a[2] >= 200 && a[3] >= 150).then(|| [a[0], a[1], a[2], a[3]])
}

impl Workspace {
    pub fn from_json(v: &Value) -> Option<Self> {
        let name: String = v["name"].as_str()?.trim().chars().take(40).collect();
        if name.is_empty() {
            return None;
        }
        let view = match v["view"].as_str().unwrap_or("multi") {
            "launcher" => "launcher",
            "single" => "single",
            _ => "multi",
        }
        .to_string();
        Some(Workspace {
            name,
            main_bounds: bounds(&v["main_bounds"]),
            main_maximized: v["main_maximized"].as_bool().unwrap_or(false),
            view,
            mv_layout: v["mv_layout"].as_str().unwrap_or("auto").to_string(),
            main_games: keys(&v["main_games"]),
            single_game: v["single_game"].as_str().map(str::to_string),
            detached: v["detached"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|d| {
                            let tabs = keys(&d["tabs"]);
                            (!tabs.is_empty()).then(|| DetachedLayout {
                                bounds: bounds(&d["bounds"]).unwrap_or([100, 100, 960, 676]),
                                active: d["active"].as_str().map(str::to_string),
                                tabs,
                            })
                        })
                        .take(8)
                        .collect()
                })
                .unwrap_or_default(),
            volumes: v["volumes"]
                .as_object()
                .map(|m| m.iter().filter_map(|(k, x)| x.as_u64().map(|n| (k.clone(), n.min(100) as u8))).collect())
                .unwrap_or_default(),
        })
    }

    pub fn to_value(&self) -> Value {
        json!({
            "name": self.name,
            "main_bounds": self.main_bounds,
            "main_maximized": self.main_maximized,
            "view": self.view,
            "mv_layout": self.mv_layout,
            "main_games": self.main_games,
            "single_game": self.single_game,
            "detached": self.detached.iter().map(|d| json!({ "bounds": d.bounds, "tabs": d.tabs, "active": d.active })).collect::<Vec<_>>(),
            "volumes": self.volumes,
        })
    }

    /// このワークスペースで使うゲームの一覧（重複なし・登場順）
    /// #53 遅延復元で最初に開く 1 本：1 枚表示ならそのゲーム、なければメインの先頭、なければ全体の先頭
    pub fn first_to_open(&self) -> Option<String> {
        if self.view == "single" {
            if let Some(k) = self.single_game.clone() {
                return Some(k);
            }
        }
        self.main_games.first().cloned().or_else(|| self.all_games().into_iter().next())
    }

    pub fn all_games(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for k in self.main_games.iter().chain(self.detached.iter().flat_map(|d| d.tabs.iter())) {
            if !out.contains(k) {
                out.push(k.clone());
            }
        }
        out
    }
}

pub fn load(dir: &Path) -> Vec<Workspace> {
    let Some(v) = crate::config::read_json(&dir.join("workspaces.json")) else {
        return Vec::new();
    };
    v.as_array().map(|a| a.iter().filter_map(Workspace::from_json).collect()).unwrap_or_default()
}

pub fn save(dir: &Path, list: &[Workspace]) {
    let v = Value::Array(list.iter().map(Workspace::to_value).collect());
    if let Ok(text) = serde_json::to_string_pretty(&v) {
        crate::bg_worker::write(dir.join("workspaces.json"), text.into_bytes());
    }
}

/// 同じ名前なら上書き、無ければ末尾に足す
pub fn upsert(list: &mut Vec<Workspace>, ws: Workspace) {
    if let Some(slot) = list.iter_mut().find(|w| w.name == ws.name) {
        *slot = ws;
    } else {
        list.push(ws);
    }
}

const LAST_SESSION_FILE: &str = "last_session.json";

pub fn save_last_session(dir: &Path, ws: &Workspace) {
    if let Ok(text) = serde_json::to_string_pretty(&ws.to_value()) {
        let _ = crate::config_store::write_atomic(&dir.join(LAST_SESSION_FILE), text.as_bytes());
    }
}

pub fn load_last_session(dir: &Path) -> Option<Workspace> {
    let v = crate::config::read_json(&dir.join(LAST_SESSION_FILE))?;
    Workspace::from_json(&v)
}

pub fn last_session_count(dir: &Path) -> usize {
    static LAST: std::sync::Mutex<Option<(crate::config::FileStamp, usize)>> = std::sync::Mutex::new(None);
    crate::config::cached_by_file(&LAST, &dir.join(LAST_SESSION_FILE), || load_last_session(dir).map(|w| w.all_games().len()).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Workspace {
        Workspace {
            name: "周回用".into(),
            main_bounds: Some([1920, 0, 1920, 1040]),
            main_maximized: true,
            view: "multi".into(),
            mv_layout: "grid2".into(),
            main_games: vec!["h:aigis".into(), "h:mist".into()],
            single_game: None,
            detached: vec![DetachedLayout { bounds: [0, 0, 1280, 756], tabs: vec!["h:twinkle".into(), "h:aigis".into()], active: Some("h:twinkle".into()) }],
            volumes: BTreeMap::new(),
        }
    }

    #[test]
    fn roundtrip_and_game_list() {
        let w = sample();
        assert_eq!(Workspace::from_json(&w.to_value()), Some(w.clone()));
        assert_eq!(w.all_games(), vec!["h:aigis", "h:mist", "h:twinkle"]);
        assert!(Workspace::from_json(&json!({"name":"  "})).is_none());
        let odd = Workspace::from_json(&json!({"name":"x","view":"???","detached":[{"tabs":[]}]})).unwrap();
        assert_eq!(odd.view, "multi");
        assert!(odd.detached.is_empty());
    }

    #[test]
    fn lazy_restore_opens_the_game_that_was_in_front() {
        let mut w = sample();
        assert_eq!(w.first_to_open().as_deref(), Some("h:aigis"));
        w.view = "single".into();
        w.single_game = Some("h:mist".into());
        assert_eq!(w.first_to_open().as_deref(), Some("h:mist"));
        w.main_games.clear();
        w.view = "multi".into();
        assert_eq!(w.first_to_open().as_deref(), Some("h:twinkle"));
        w.detached.clear();
        assert_eq!(w.first_to_open(), None);
    }

    #[test]
    fn upsert_replaces_same_name() {
        let mut list = vec![sample()];
        let mut w2 = sample();
        w2.view = "single".into();
        upsert(&mut list, w2);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].view, "single");
        let mut w3 = sample();
        w3.name = "攻略用".into();
        upsert(&mut list, w3);
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn many_workspaces_survive_restart() {
        let dir = crate::test_util::TestTempDir::new("dfp_ws_many");
        let mut list = Vec::new();
        for i in 0..25 {
            let mut w = sample();
            w.name = format!("配置{i}");
            upsert(&mut list, w);
        }
        std::fs::write(dir.join("workspaces.json"), Value::Array(list.iter().map(Workspace::to_value).collect()).to_string()).unwrap();
        assert_eq!(load(&dir).len(), 25);
    }

    #[test]
    fn last_session_roundtrip_with_volumes() {
        let dir = crate::test_util::TestTempDir::new("dfp_last_sess");
        let _ = std::fs::create_dir_all(&dir);
        let mut w = sample();
        w.volumes.insert("h:aigis".into(), 65);
        save_last_session(&dir, &w);
        assert_eq!(last_session_count(&dir), 3);
        let back = load_last_session(&dir).unwrap();
        assert_eq!(back.volumes.get("h:aigis"), Some(&65));
    }
}
