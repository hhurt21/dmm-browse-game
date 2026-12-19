//! #2 ホットキー完全カスタマイズ（衝突回避＆無効化設定）。
//! settings.json の `hotkeys` にアクション別のキー割り当てを保存し、実行中のバックグラウンド監視から参照する。

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde_json::Value;

pub const MOD_CTRL: u8 = 1;
pub const MOD_SHIFT: u8 = 2;
pub const MOD_ALT: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotkeyBind {
    pub mods: u8,
    pub vk: u32,
}

impl HotkeyBind {
    pub const fn new(mods: u8, vk: u32) -> Self {
        Self { mods, vk }
    }

    pub fn is_disabled(self) -> bool {
        self.vk == 0
    }
}

pub struct HotkeyDef {
    pub id: &'static str,
    pub label: &'static str,
    pub global: bool,
    pub def_mods: u8,
    pub def_vk: u32,
}

pub const ACTIONS: &[HotkeyDef] = &[
    HotkeyDef { id: "boss_key", label: "ボスキー（即時消音＋トレイ退避・復帰・全体有効）", global: true, def_mods: MOD_CTRL | MOD_SHIFT, def_vk: 0x42 },
    HotkeyDef { id: "click_through", label: "クリック透過 ON / OFF（全体有効）", global: true, def_mods: MOD_CTRL | MOD_SHIFT, def_vk: 0x54 },
    HotkeyDef { id: "hard_reload", label: "キャッシュ無視で強制再読込", global: false, def_mods: MOD_SHIFT, def_vk: 0x74 },
    HotkeyDef { id: "clip_rec", label: "GIF クリップ録画の開始 / 停止", global: false, def_mods: MOD_CTRL, def_vk: 0x79 },
    HotkeyDef { id: "video_rec", label: "MP4 動画録画の開始 / 停止", global: false, def_mods: MOD_SHIFT, def_vk: 0x79 },
    HotkeyDef { id: "save_replay", label: "リプレイバッファ即保存", global: false, def_mods: MOD_ALT, def_vk: 0x79 },
    HotkeyDef { id: "replay_buf", label: "リプレイバッファ待機 ON / OFF", global: false, def_mods: MOD_CTRL | MOD_SHIFT, def_vk: 0x79 },
    HotkeyDef { id: "multi_view", label: "全体管理ビュー（Multi-View）切替", global: false, def_mods: MOD_CTRL, def_vk: 0x4D },
    HotkeyDef { id: "redock_all", label: "分離ウィンドウをすべて全体管理ビューへ戻す", global: false, def_mods: MOD_CTRL | MOD_SHIFT, def_vk: 0x4D },
    HotkeyDef { id: "palette", label: "コマンドパレットを開く", global: false, def_mods: MOD_CTRL, def_vk: 0x4B },
    HotkeyDef { id: "lap_add", label: "周回カウント ＋1", global: false, def_mods: MOD_CTRL | MOD_SHIFT, def_vk: 0x4C },
    HotkeyDef { id: "input_lock", label: "誤爆防止ロック ON / OFF", global: false, def_mods: MOD_CTRL | MOD_SHIFT, def_vk: 0x58 },
    HotkeyDef { id: "mark", label: "録画・リプレイ中のしおり", global: false, def_mods: MOD_CTRL | MOD_SHIFT, def_vk: 0x4A },
    HotkeyDef { id: "recent_game", label: "直前に遊んでいたゲームへ切り替え（押すたびに 2 本を行き来）", global: false, def_mods: MOD_ALT, def_vk: 0x51 },
    HotkeyDef { id: "summon", label: "全体管理ビューで選んでいるゲームを一時的に大きく（もう一度押すと元の並びへ）", global: false, def_mods: MOD_ALT, def_vk: 0x53 },
    HotkeyDef { id: "next_still", label: "画面が止まって操作を待っているゲームへ順番に切り替え", global: false, def_mods: MOD_ALT, def_vk: 0x57 },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotkeyMap {
    pub binds: BTreeMap<String, HotkeyBind>,
}

impl Default for HotkeyMap {
    fn default() -> Self {
        let mut binds = BTreeMap::new();
        for a in ACTIONS {
            binds.insert(a.id.to_string(), HotkeyBind::new(a.def_mods, a.def_vk));
        }
        Self { binds }
    }
}

impl HotkeyMap {
    pub fn get(&self, id: &str) -> HotkeyBind {
        self.binds.get(id).copied().unwrap_or_else(|| {
            ACTIONS
                .iter()
                .find(|a| a.id == id)
                .map(|a| HotkeyBind::new(a.def_mods, a.def_vk))
                .unwrap_or(HotkeyBind::new(0, 0))
        })
    }

    pub fn set(&mut self, id: &str, bind: HotkeyBind) {
        if ACTIONS.iter().any(|a| a.id == id) {
            self.binds.insert(id.to_string(), HotkeyBind::new(bind.mods & 7, bind.vk));
        }
    }

    pub fn reset_one(&mut self, id: &str) {
        if let Some(a) = ACTIONS.iter().find(|a| a.id == id) {
            self.binds.insert(id.to_string(), HotkeyBind::new(a.def_mods, a.def_vk));
        }
    }

    pub fn from_json(v: &Value) -> Self {
        let mut m = Self::default();
        if let Some(obj) = v.as_object() {
            for a in ACTIONS {
                if let Some(e) = obj.get(a.id) {
                    if let (Some(mods), Some(vk)) = (e["mods"].as_u64(), e["vk"].as_u64()) {
                        m.binds.insert(a.id.to_string(), HotkeyBind::new((mods as u8) & 7, vk as u32));
                    }
                }
            }
            // 更新で増えた操作（保存に無いもの）の初期のキーが、ユーザーの割り当てと同じなら無効で始める
            for a in ACTIONS.iter().filter(|a| obj.get(a.id).is_none()) {
                let def = HotkeyBind::new(a.def_mods, a.def_vk);
                if ACTIONS.iter().any(|o| obj.get(o.id).is_some() && m.get(o.id) == def) {
                    m.binds.insert(a.id.to_string(), HotkeyBind::new(0, 0));
                }
            }
        }
        m
    }

    pub fn to_value(&self) -> Value {
        let mut obj = serde_json::Map::new();
        for a in ACTIONS {
            let b = self.get(a.id);
            obj.insert(a.id.to_string(), json!({ "mods": b.mods, "vk": b.vk }));
        }
        Value::Object(obj)
    }

    pub fn conflicts(&self) -> Vec<(&'static str, &'static str)> {
        let mut out = Vec::new();
        for (i, a) in ACTIONS.iter().enumerate() {
            let ba = self.get(a.id);
            if ba.is_disabled() {
                continue;
            }
            for b in ACTIONS.iter().skip(i + 1) {
                if ba == self.get(b.id) {
                    out.push((a.label, b.label));
                }
            }
        }
        out
    }

    pub fn matches(&self, id: &str, cur_mods: u8, vk_down: impl Fn(u32) -> bool) -> bool {
        let b = self.get(id);
        !b.is_disabled() && cur_mods == b.mods && vk_down(b.vk)
    }
}

pub fn format_vk(vk: u32) -> String {
    match vk {
        0 => "無効".into(),
        0x09 => "Tab".into(),
        0x1B => "Esc".into(),
        0x20 => "Space".into(),
        0x25 => "←".into(),
        0x26 => "↑".into(),
        0x27 => "→".into(),
        0x28 => "↓".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x24 => "Home".into(),
        0x23 => "End".into(),
        0x21 => "PgUp".into(),
        0x22 => "PgDn".into(),
        0x30..=0x39 => format!("{}", (vk as u8) as char),
        0x41..=0x5A => format!("{}", (vk as u8) as char),
        0x60..=0x69 => format!("Num{}", vk - 0x60),
        0x70..=0x7B => format!("F{}", vk - 0x6F),
        0xBA => ";".into(),
        0xBB => "=".into(),
        0xBC => ",".into(),
        0xBD => "-".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        0xC0 => "`".into(),
        0xDB => "[".into(),
        0xDC => "\\".into(),
        0xDD => "]".into(),
        0xDE => "'".into(),
        _ => format!("VK_{vk:02X}"),
    }
}

pub fn format_bind(b: HotkeyBind) -> String {
    if b.is_disabled() {
        return "無効".into();
    }
    let mut parts: Vec<&str> = Vec::new();
    if b.mods & MOD_CTRL != 0 {
        parts.push("Ctrl");
    }
    if b.mods & MOD_SHIFT != 0 {
        parts.push("Shift");
    }
    if b.mods & MOD_ALT != 0 {
        parts.push("Alt");
    }
    let key = format_vk(b.vk);
    if parts.is_empty() {
        key
    } else {
        format!("{}+{key}", parts.join("+"))
    }
}

static ACTIVE: Mutex<Option<HotkeyMap>> = Mutex::new(None);

pub fn set_active(m: &HotkeyMap) {
    if let Ok(mut g) = ACTIVE.lock() {
        *g = Some(m.clone());
    }
}

pub fn with_active<R>(f: impl FnOnce(&HotkeyMap) -> R) -> R {
    if let Ok(mut g) = ACTIVE.lock() {
        let map = g.get_or_insert_with(HotkeyMap::default);
        f(map)
    } else {
        f(&HotkeyMap::default())
    }
}

/// 変更待ち UI 用：いま押されている修飾キー＋通常キーを読み取る
pub fn capture_pressed_combo() -> Option<HotkeyBind> {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    unsafe {
        let mut mods = 0u8;
        if (GetAsyncKeyState(0x11) as u16 & 0x8000) != 0 {
            mods |= MOD_CTRL;
        }
        if (GetAsyncKeyState(0x10) as u16 & 0x8000) != 0 {
            mods |= MOD_SHIFT;
        }
        if (GetAsyncKeyState(0x12) as u16 & 0x8000) != 0 {
            mods |= MOD_ALT;
        }
        for vk in (0x08u32..=0xDF).filter(|v| !matches!(*v, 0x10..=0x12 | 0xA0..=0xA5 | 0x01..=0x06 | 0x5B | 0x5C)) {
            if (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 {
                return Some(HotkeyBind::new(mods, vk));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_action_does_not_steal_a_user_key() {
        let (new, user) = (&ACTIONS[ACTIONS.len() - 1], &ACTIONS[0]);
        let mut old = HotkeyMap::default();
        old.set(user.id, HotkeyBind::new(new.def_mods, new.def_vk));
        let mut v = old.to_value();
        v.as_object_mut().unwrap().remove(new.id);
        let m = HotkeyMap::from_json(&v);
        assert!(m.get(new.id).is_disabled());
        assert_eq!(m.get(user.id), HotkeyBind::new(new.def_mods, new.def_vk));
        // ぶつからなければ初期のキーのまま
        let mut v = HotkeyMap::default().to_value();
        v.as_object_mut().unwrap().remove(new.id);
        assert_eq!(HotkeyMap::from_json(&v), HotkeyMap::default());
    }

    #[test]
    fn roundtrip_conflict_and_disable() {
        let mut m = HotkeyMap::default();
        assert!(m.conflicts().is_empty());
        assert_eq!(format_bind(m.get("boss_key")), "Ctrl+Shift+B");
        m.set("lap_add", HotkeyBind::new(MOD_CTRL | MOD_SHIFT, 0x42));
        assert_eq!(m.conflicts().len(), 1);
        m.set("lap_add", HotkeyBind::new(0, 0));
        assert_eq!(format_bind(m.get("lap_add")), "無効");
        assert!(!m.matches("lap_add", 0, |_| true));
        let back = HotkeyMap::from_json(&m.to_value());
        assert_eq!(back, m);
    }
}
