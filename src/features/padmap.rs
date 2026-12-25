//! コントローラーとキーの割り当て（ゲームごと）。
//!
//! - キーやコントローラーのボタンに「ゲーム画面の決まった場所を押す」「決めた範囲のどこかをランダムに押す」
//!   「アプリの操作（F1〜F12）」を割り当てる。割り当てはゲームごとに settings.json の `padmap` へ保存する。
//! - コントローラーの左スティックでマウスカーソルを動かし、A で左クリック・B で右クリック・右スティックでスクロール
//!   （そのボタンに割り当てがあるときは割り当てを優先）。
//! - F9 の「コントローラーを使う」が OFF の間はコントローラーを一切見ない（キーの割り当てだけ動く）。
//! - 監視は専用スレッドで約 125 回／秒。アプリのウィンドウが前面にあるときだけ動く。
//! - 押す場所はゲーム画面（ページ側が知らせる表示範囲）に対する割合（0〜1）で持つので、窓の大きさが変わってもずれない。

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

/// コントローラーのボタン名（保存・表示に使う）と XInput のビット
pub const PAD_BUTTONS: &[(&str, &str, u16)] = &[
    ("A", "A ボタン", 0x1000),
    ("B", "B ボタン", 0x2000),
    ("X", "X ボタン", 0x4000),
    ("Y", "Y ボタン", 0x8000),
    ("LB", "LB（左上のボタン）", 0x0100),
    ("RB", "RB（右上のボタン）", 0x0200),
    ("BACK", "BACK / ビュー", 0x0020),
    ("START", "START / メニュー", 0x0010),
    ("LS", "左スティック押し込み", 0x0040),
    ("RS", "右スティック押し込み", 0x0080),
    ("UP", "十字キー 上", 0x0001),
    ("DOWN", "十字キー 下", 0x0002),
    ("LEFT", "十字キー 左", 0x0004),
    ("RIGHT", "十字キー 右", 0x0008),
    ("LT", "LT（左トリガー）", 0),
    ("RT", "RT（右トリガー）", 0),
];

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// ゲーム画面に対する割合。w・h が 0 より大きいときは、その範囲の中のどこかをランダムに押す
    Click { x: f64, y: f64, w: f64, h: f64 },
    /// アプリの操作（"F1"〜"F12"）
    App(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bind {
    /// "pad:A" や "key:65"（Windows の仮想キー番号）
    pub input: String,
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PadMap {
    /// コントローラーを使う。OFF の間はつながっているかも見ない（キーの割り当ては enabled のほう）
    pub pad: bool,
    pub enabled: bool,
    /// スティックでカーソルを動かす
    pub cursor: bool,
    /// スティックをいっぱいに倒したときに 1 秒で動く量（画面の点）
    pub speed: u32,
    pub games: BTreeMap<String, Vec<Bind>>,
}

impl Default for PadMap {
    fn default() -> Self {
        PadMap { pad: true, enabled: true, cursor: true, speed: 1400, games: BTreeMap::new() }
    }
}

fn num(v: &Value, k: &str) -> f64 {
    v[k].as_f64().filter(|x| x.is_finite()).unwrap_or(0.0)
}

impl Bind {
    pub fn from_json(v: &Value) -> Option<Bind> {
        let input = v["in"].as_str()?.to_string();
        if !valid_input(&input) {
            return None;
        }
        let action = match v["do"].as_str()? {
            "click" => Action::Click {
                x: num(v, "x").clamp(0.0, 1.0),
                y: num(v, "y").clamp(0.0, 1.0),
                w: num(v, "w").clamp(0.0, 1.0),
                h: num(v, "h").clamp(0.0, 1.0),
            },
            "app" => {
                let id = v["id"].as_str()?.to_string();
                fkey_vk(&id)?;
                Action::App(id)
            }
            _ => return None,
        };
        Some(Bind { input, action })
    }

    pub fn to_value(&self) -> Value {
        match &self.action {
            Action::Click { x, y, w, h } => json!({ "in": self.input, "do": "click", "x": x, "y": y, "w": w, "h": h }),
            Action::App(id) => json!({ "in": self.input, "do": "app", "id": id }),
        }
    }
}

pub fn binds_from_json(v: &Value) -> Vec<Bind> {
    let mut out: Vec<Bind> = Vec::new();
    for b in v.as_array().map(|a| a.as_slice()).unwrap_or(&[]).iter().filter_map(Bind::from_json) {
        // 同じ入力は 1 つだけ（後のものを使う）
        out.retain(|x| x.input != b.input);
        out.push(b);
    }
    out.truncate(64);
    out
}

impl PadMap {
    pub fn from_json(v: &Value) -> PadMap {
        let d = PadMap::default();
        let mut games = BTreeMap::new();
        if let Some(o) = v["games"].as_object() {
            for (k, list) in o {
                let binds = binds_from_json(list);
                if !binds.is_empty() {
                    games.insert(k.clone(), binds);
                }
            }
        }
        PadMap {
            pad: v["pad"].as_bool().unwrap_or(d.pad),
            enabled: v["enabled"].as_bool().unwrap_or(d.enabled),
            cursor: v["cursor"].as_bool().unwrap_or(d.cursor),
            speed: v["speed"].as_u64().map(|s| s.clamp(200, 4000) as u32).unwrap_or(d.speed),
            games,
        }
    }

    pub fn to_value(&self) -> Value {
        let games: serde_json::Map<String, Value> =
            self.games.iter().map(|(k, l)| (k.clone(), Value::Array(l.iter().map(Bind::to_value).collect()))).collect();
        json!({ "pad": self.pad, "enabled": self.enabled, "cursor": self.cursor, "speed": self.speed, "games": games })
    }

    pub fn binds(&self, game: &str) -> &[Bind] {
        self.games.get(game).map(|v| v.as_slice()).unwrap_or(&[])
    }

    pub fn set_binds(&mut self, game: &str, binds: Vec<Bind>) {
        if binds.is_empty() {
            self.games.remove(game);
        } else {
            self.games.insert(game.to_string(), binds);
        }
    }

    /// 書き出し用の JSON（ゲームごとの割り当てだけ。オン／オフやカーソルの設定は入れない）
    pub fn export_text(&self) -> String {
        let games: serde_json::Map<String, Value> =
            self.games.iter().map(|(k, l)| (k.clone(), Value::Array(l.iter().map(Bind::to_value).collect()))).collect();
        serde_json::to_string_pretty(&json!({ "padmap_export": 1, "games": games })).unwrap_or_default()
    }

    /// 読み込み。書き出したファイルのほか settings.json の padmap 欄そのままも受ける。
    /// 入っていたゲームの割り当てだけ置き換え、他のゲームは残す。戻り値は読み込んだゲームの数。
    pub fn import_text(&mut self, text: &str) -> Result<usize, String> {
        let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| "JSON として読めませんでした".to_string())?;
        let root = if v["games"].is_object() { &v } else { &v["padmap"] };
        let Some(o) = root["games"].as_object() else {
            return Err("キーの割り当てのファイルではありません".into());
        };
        let mut n = 0;
        for (k, list) in o.iter().take(500) {
            if k.is_empty() || k.len() > 200 {
                continue;
            }
            let binds = binds_from_json(list);
            if !binds.is_empty() {
                self.games.insert(k.clone(), binds);
                n += 1;
            }
        }
        if n == 0 {
            return Err("読み込める割り当てがありませんでした".into());
        }
        Ok(n)
    }
}

/// F1〜F12 の名前から仮想キー番号
pub fn fkey_vk(id: &str) -> Option<u32> {
    let n: u32 = id.strip_prefix('F')?.parse().ok()?;
    (1..=12).contains(&n).then_some(0x6F + n)
}

/// 割り当てに使ってよい入力か（F1〜F12・Esc・修飾キー・マウスボタンはアプリの操作と重なるので使わない）
pub fn valid_input(input: &str) -> bool {
    if let Some(p) = input.strip_prefix("pad:") {
        return PAD_BUTTONS.iter().any(|(n, _, _)| *n == p);
    }
    if let Some(k) = input.strip_prefix("key:") {
        let Ok(vk) = k.parse::<u32>() else { return false };
        return (0x08..=0xDF).contains(&vk)
            && !matches!(vk, 0x10..=0x12 | 0x14 | 0x1B | 0x5B | 0x5C | 0x5D | 0x70..=0x87 | 0x90 | 0x91 | 0xA0..=0xA5);
    }
    false
}

/// 入力の表示名（例：「A ボタン」「キー Q」）
#[allow(dead_code)] // 表示はページ側（padmap.js）。テストで表の抜けを見る
pub fn input_label(input: &str) -> String {
    if let Some(p) = input.strip_prefix("pad:") {
        return PAD_BUTTONS.iter().find(|(n, _, _)| *n == p).map(|(_, l, _)| l.to_string()).unwrap_or_else(|| p.to_string());
    }
    if let Some(vk) = input.strip_prefix("key:").and_then(|k| k.parse::<u32>().ok()) {
        let name = match vk {
            0x08 => "BackSpace".to_string(),
            0x09 => "Tab".to_string(),
            0x0D => "Enter".to_string(),
            0x20 => "スペース".to_string(),
            0x21 => "PageUp".to_string(),
            0x22 => "PageDown".to_string(),
            0x23 => "End".to_string(),
            0x24 => "Home".to_string(),
            0x25 => "←".to_string(),
            0x26 => "↑".to_string(),
            0x27 => "→".to_string(),
            0x28 => "↓".to_string(),
            0x2D => "Insert".to_string(),
            0x2E => "Delete".to_string(),
            0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk).map(|c| c.to_string()).unwrap_or_default(),
            0x60..=0x69 => format!("テンキー{}", vk - 0x60),
            _ => format!("#{vk}"),
        };
        return format!("キー {name}");
    }
    input.to_string()
}

// ---- いまの状態（監視スレッドと共有） ----

static ACTIVE: Mutex<Option<PadMap>> = Mutex::new(None);
static GAME: Mutex<String> = Mutex::new(String::new());
static STATE_VER: AtomicU64 = AtomicU64::new(1);
static CAPTURE: AtomicBool = AtomicBool::new(false);
static PAD_CONNECTED: AtomicBool = AtomicBool::new(false);
static TYPING: AtomicBool = AtomicBool::new(false);

pub fn set_active(m: &PadMap) {
    if let Ok(mut g) = ACTIVE.lock() {
        *g = Some(m.clone());
        STATE_VER.fetch_add(1, Ordering::Release);
    }
}

/// いま前に出ているゲーム（割り当ての対象）
pub fn set_game(key: &str) {
    if let Ok(mut g) = GAME.lock() {
        if *g != key {
            *g = key.to_string();
            // 前のゲームの入力欄にカーソルがあるまま移ると、割り当てが止まったままになる
            set_typing(false);
            STATE_VER.fetch_add(1, Ordering::Release);
        }
    }
}

/// 割り当て画面が開いている間は、割り当てを動かさずに押されたボタンを知らせる
pub fn set_capture(on: bool) {
    CAPTURE.store(on, Ordering::Relaxed);
}

/// ゲームの中の文字入力欄にカーソルがあるか（ページから知らせてもらう）
pub fn set_typing(on: bool) {
    TYPING.store(on, Ordering::Relaxed);
}

/// 文字を入力している最中か（ゲームの入力欄か、アプリの設定の入力欄）。このあいだはキーの割り当てを動かさない
fn typing_now() -> bool {
    if TYPING.load(Ordering::Relaxed) {
        return true;
    }
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, GUITHREADINFO};
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let tid = GetWindowThreadProcessId(fg, None);
        let mut gi = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        if GetGUIThreadInfo(tid, &mut gi).is_err() || gi.hwndFocus.0.is_null() {
            return false;
        }
        let mut buf = [0u16; 32];
        let n = GetClassNameW(gi.hwndFocus, &mut buf) as usize;
        String::from_utf16_lossy(&buf[..n.min(buf.len())]).eq_ignore_ascii_case("Edit")
    }
}

pub fn pad_connected() -> bool {
    PAD_CONNECTED.load(Ordering::Relaxed)
}

/// 監視スレッドからの知らせ
#[derive(Clone, Debug)]
pub enum PadOut {
    /// 割り当てを動かす
    Fire(Action),
    /// 割り当て画面用：押された入力
    Captured(String),
}

// ---- ランダムな位置 ----

fn next_u64() -> u64 {
    use std::cell::Cell;
    thread_local!(static S: Cell<u64> = const { Cell::new(0) });
    S.with(|s| {
        let mut x = s.get();
        if x == 0 {
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
            x = t ^ 0x9E37_79B9_7F4A_7C15 ^ (std::process::id() as u64).rotate_left(32);
        }
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        s.set(x);
        x
    })
}

fn rand01() -> f64 {
    (next_u64() >> 11) as f64 / (1u64 << 53) as f64
}

/// ゲーム画面（rect = 左, 上, 幅, 高さ。ページの点）の中で押す位置を決める。
/// 範囲がないときも 2 点だけ揺らして、毎回まったく同じ点にはならないようにする
pub fn pick_point(a: &Action, rect: (f64, f64, f64, f64)) -> Option<(f64, f64)> {
    let Action::Click { x, y, w, h } = *a else { return None };
    let (rx, ry, rw, rh) = rect;
    if rw < 8.0 || rh < 8.0 {
        return None;
    }
    let (px, py) = if w > 0.0 || h > 0.0 {
        // 範囲の端は避ける（内側 90%）
        let fx = x + w * (0.05 + 0.9 * rand01());
        let fy = y + h * (0.05 + 0.9 * rand01());
        (rx + fx * rw, ry + fy * rh)
    } else {
        (rx + x * rw + (rand01() * 4.0 - 2.0), ry + y * rh + (rand01() * 4.0 - 2.0))
    };
    Some((px.clamp(rx + 1.0, rx + rw - 1.0), py.clamp(ry + 1.0, ry + rh - 1.0)))
}

// ---- 監視スレッド ----

#[cfg(windows)]
fn our_window_is_foreground() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        pid == std::process::id()
    }
}

#[derive(Default, Clone, Copy)]
struct PadState {
    buttons: u16,
    lt: u8,
    rt: u8,
    lx: i16,
    ly: i16,
    ry: i16,
}

#[cfg(windows)]
fn read_pad() -> Option<PadState> {
    use windows::Win32::UI::Input::XboxController::{XInputGetState, XINPUT_STATE};
    for i in 0..4u32 {
        let mut st = XINPUT_STATE::default();
        if unsafe { XInputGetState(i, &mut st) } == 0 {
            let g = st.Gamepad;
            return Some(PadState {
                buttons: g.wButtons.0,
                lt: g.bLeftTrigger,
                rt: g.bRightTrigger,
                lx: g.sThumbLX,
                ly: g.sThumbLY,
                ry: g.sThumbRY,
            });
        }
    }
    None
}

fn pressed_pad(st: &PadState) -> HashSet<&'static str> {
    let mut s = HashSet::new();
    for (n, _, bit) in PAD_BUTTONS {
        let on = match *n {
            "LT" => st.lt > 100,
            "RT" => st.rt > 100,
            _ => st.buttons & bit != 0,
        };
        if on {
            s.insert(*n);
        }
    }
    s
}

/// スティックの値（-32768〜32767）を遊びを除いた -1〜1 へ
fn stick(v: i16) -> f64 {
    const DEAD: f64 = 7849.0;
    let f = v as f64;
    if f.abs() <= DEAD {
        0.0
    } else {
        (f.signum() * (f.abs() - DEAD) / (32767.0 - DEAD)).clamp(-1.0, 1.0)
    }
}

#[cfg(windows)]
fn send_mouse_button(left: bool, down: bool) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
        MOUSEINPUT,
    };
    let flags = match (left, down) {
        (true, true) => MOUSEEVENTF_LEFTDOWN,
        (true, false) => MOUSEEVENTF_LEFTUP,
        (false, true) => MOUSEEVENTF_RIGHTDOWN,
        (false, false) => MOUSEEVENTF_RIGHTUP,
    };
    let inp = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: flags, ..Default::default() } } };
    unsafe {
        SendInput(&[inp], std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(windows)]
fn send_wheel(delta: i32) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT};
    let inp = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: MOUSEEVENTF_WHEEL, mouseData: delta as u32, ..Default::default() } },
    };
    unsafe {
        SendInput(&[inp], std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(windows)]
fn move_cursor(dx: f64, dy: f64, carry: &mut (f64, f64)) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};
    carry.0 += dx;
    carry.1 += dy;
    let ix = carry.0.trunc() as i32;
    let iy = carry.1.trunc() as i32;
    if ix == 0 && iy == 0 {
        return;
    }
    carry.0 -= ix as f64;
    carry.1 -= iy as f64;
    let mut p = POINT::default();
    unsafe {
        if GetCursorPos(&mut p).is_ok() {
            let _ = SetCursorPos(p.x + ix, p.y + iy);
        }
    }
}

/// 監視スレッドを始める。`out` は割り当てを動かすとき・割り当て画面で入力を受けたときに呼ばれる
#[cfg(windows)]
pub fn spawn(out: impl Fn(PadOut) -> bool + Send + 'static) {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    std::thread::spawn(move || {
        let mut prev: HashSet<String> = HashSet::new();
        let mut cur: HashSet<String> = HashSet::new();
        let mut map = PadMap::default();
        let mut game = String::new();
        let mut seen_ver = 0u64;
        let mut held_mouse: [bool; 2] = [false, false];
        let mut carry = (0.0, 0.0);
        let mut wheel_carry = 0.0f64;
        let mut pad_present = false;
        let mut last_pad_probe: Option<std::time::Instant> = None;
        let mut last = std::time::Instant::now();
        loop {
            let ver = STATE_VER.load(Ordering::Acquire);
            if ver != seen_ver {
                map = ACTIVE.lock().ok().and_then(|g| g.clone()).unwrap_or_default();
                game = GAME.lock().map(|g| g.clone()).unwrap_or_default();
                seen_ver = ver;
            }
            let capture = CAPTURE.load(Ordering::Relaxed);
            let fg = our_window_is_foreground();
            let now = std::time::Instant::now();
            // つながっていないときは XInput を 1 秒に 1 回だけ見る（つなぐまで CPU を使わない）
            let should_probe = pad_present || last_pad_probe.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(1));
            let pad = if !map.pad {
                // 使わない設定：XInput を呼ばない。押したままだったクリックは下で離す
                pad_present = false;
                last_pad_probe = None;
                None
            } else if should_probe {
                let p = read_pad();
                pad_present = p.is_some();
                if !pad_present {
                    last_pad_probe = Some(now);
                }
                p
            } else {
                None
            };
            PAD_CONNECTED.store(pad_present, Ordering::Relaxed);
            let dt = now.saturating_duration_since(last).as_secs_f64().min(0.05);
            last = now;

            cur.clear();
            let binds = map.binds(&game);
            if fg && (map.enabled || capture) {
                if let Some(st) = pad.as_ref() {
                    for n in pressed_pad(st) {
                        cur.insert(format!("pad:{n}"));
                    }
                }
                // キーは割り当てのあるものだけ見る。Ctrl・Alt と一緒のときはアプリの操作なので動かさない
                let ctrl_alt = unsafe { (GetAsyncKeyState(0x11) as u16 & 0x8000) != 0 || (GetAsyncKeyState(0x12) as u16 & 0x8000) != 0 };
                if capture {
                    // 割り当て画面：押されたキーをそのまま知らせる（ゲームの枠に入力が向いていても拾えるように）
                    for vk in 0x08..=0xDEi32 {
                        if unsafe { GetAsyncKeyState(vk) as u16 & 0x8000 } != 0 {
                            let name = format!("key:{vk}");
                            if valid_input(&name) {
                                cur.insert(name);
                            }
                        }
                    }
                } else if !ctrl_alt && !binds.is_empty() && !typing_now() {
                    for b in binds {
                        if let Some(vk) = b.input.strip_prefix("key:").and_then(|k| k.parse::<i32>().ok()) {
                            if unsafe { GetAsyncKeyState(vk) as u16 & 0x8000 } != 0 {
                                cur.insert(b.input.clone());
                            }
                        }
                    }
                }
            }
            for inp in cur.difference(&prev) {
                if capture {
                    if !out(PadOut::Captured(inp.clone())) {
                        return;
                    }
                    continue;
                }
                if let Some(b) = binds.iter().find(|b| &b.input == inp) {
                    if !out(PadOut::Fire(b.action.clone())) {
                        return;
                    }
                }
            }

            // スティックでカーソル・A / B でクリック・右スティックでスクロール（割り当てがあるボタンは割り当て優先）
            let cursor_on = fg && map.enabled && map.cursor && !capture;
            if let (true, Some(st)) = (cursor_on, pad.as_ref()) {
                let (sx, sy) = (stick(st.lx), stick(st.ly));
                if sx != 0.0 || sy != 0.0 {
                    // 小さく倒すとゆっくり・大きく倒すと速く（2 乗）
                    let mag = (sx * sx + sy * sy).sqrt().min(1.0);
                    let k = map.speed as f64 * dt * mag;
                    move_cursor(sx * k, -sy * k, &mut carry);
                }
                let wy = stick(st.ry);
                if wy != 0.0 {
                    wheel_carry += wy * 900.0 * dt;
                    let steps = wheel_carry.trunc() as i32;
                    if steps != 0 {
                        wheel_carry -= steps as f64;
                        send_wheel(steps * 4);
                    }
                } else {
                    wheel_carry = 0.0;
                }
            }
            let free_a = !binds.iter().any(|b| b.input == "pad:A");
            let free_b = !binds.iter().any(|b| b.input == "pad:B");
            for (i, (key, left, free_btn)) in [("pad:A", true, free_a), ("pad:B", false, free_b)].into_iter().enumerate() {
                let down = cursor_on && free_btn && cur.contains(key);
                if down != held_mouse[i] {
                    held_mouse[i] = down;
                    send_mouse_button(left, down);
                }
            }
            std::mem::swap(&mut prev, &mut cur);
            let active = fg && (capture || (map.enabled && (pad_present || !binds.is_empty())));
            let sleep_ms = if active { 8 } else if fg { 120 } else { 150 };
            std::thread::sleep(Duration::from_millis(sleep_ms));
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn export_import_roundtrip() {
        let mut a = PadMap::default();
        a.set_binds("g1", binds_from_json(&json!([{ "in": "key:65", "do": "app", "id": "F5" }])));
        let text = a.export_text();
        let mut b = PadMap::default();
        b.set_binds("g2", binds_from_json(&json!([{ "in": "pad:A", "do": "click", "x": 0.5, "y": 0.5, "w": 0, "h": 0 }])));
        assert_eq!(b.import_text(&text), Ok(1));
        assert_eq!(b.binds("g1").len(), 1);
        assert_eq!(b.binds("g2").len(), 1, "他のゲームは残す");
        assert!(b.import_text("{}").is_err());
        assert!(b.import_text("not json").is_err());
        let wrapped = format!("{{\"padmap\": {}}}", a.to_value());
        assert_eq!(PadMap::default().import_text(&wrapped), Ok(1), "settings.json の形も読める");
    }

    use super::*;

    #[test]
    fn roundtrip_and_validation() {
        let v = json!({
            "enabled": true, "cursor": false, "speed": 999999,
            "games": {
                "g1": [
                    { "in": "pad:A", "do": "click", "x": 0.5, "y": 0.8, "w": 0, "h": 0 },
                    { "in": "key:81", "do": "click", "x": 0.1, "y": 0.2, "w": 0.3, "h": 0.1 },
                    { "in": "pad:START", "do": "app", "id": "F5" },
                    { "in": "key:112", "do": "app", "id": "F5" },
                    { "in": "pad:A", "do": "click", "x": 2.0, "y": -1, "w": 0, "h": 0 },
                    { "in": "pad:Z", "do": "click", "x": 0, "y": 0 },
                    { "in": "pad:B", "do": "app", "id": "F13" }
                ],
                "empty": []
            }
        });
        let m = PadMap::from_json(&v);
        assert!(!m.cursor);
        assert_eq!(m.speed, 4000);
        assert!(!m.games.contains_key("empty"));
        let b = m.binds("g1");
        // F1 キーの入力・存在しないボタン・F13 は捨てる。同じ入力は後のものだけ
        assert_eq!(b.len(), 3);
        assert_eq!(b[2].input, "pad:A");
        assert_eq!(b[2].action, Action::Click { x: 1.0, y: 0.0, w: 0.0, h: 0.0 });
        assert_eq!(PadMap::from_json(&m.to_value()), m);
    }

    #[test]
    fn pad_switch_defaults_on_and_is_kept() {
        // この項目がない前の版の設定は、これまでどおり使う
        assert!(PadMap::from_json(&json!({ "enabled": true, "cursor": true })).pad);
        assert!(PadMap::from_json(&Value::Null).pad);
        let mut m = PadMap { pad: false, ..PadMap::default() };
        assert!(!PadMap::from_json(&m.to_value()).pad);
        // キーの割り当てのオン／オフとは別。割り当ての読み込みでも変わらない
        assert!(PadMap::from_json(&m.to_value()).enabled);
        assert_eq!(m.import_text(r#"{"games":{"g1":[{"in":"key:65","do":"app","id":"F5"}]}}"#), Ok(1));
        assert!(!m.pad);
    }

    #[test]
    fn random_points_stay_inside_range() {
        let rect = (100.0, 50.0, 1000.0, 600.0);
        let a = Action::Click { x: 0.2, y: 0.3, w: 0.1, h: 0.2 };
        let mut seen = HashSet::new();
        for _ in 0..500 {
            let (px, py) = pick_point(&a, rect).unwrap();
            assert!((100.0 + 0.2 * 1000.0..=100.0 + 0.3 * 1000.0).contains(&px), "{px}");
            assert!((50.0 + 0.3 * 600.0..=50.0 + 0.5 * 600.0).contains(&py), "{py}");
            seen.insert((px as i64, py as i64));
        }
        assert!(seen.len() > 100, "ばらつきが少ない: {}", seen.len());
        let p = Action::Click { x: 0.5, y: 0.5, w: 0.0, h: 0.0 };
        let (px, py) = pick_point(&p, rect).unwrap();
        assert!((px - 600.0).abs() <= 2.0 && (py - 350.0).abs() <= 2.0);
        assert!(pick_point(&Action::App("F5".into()), rect).is_none());
        assert!(pick_point(&p, (0.0, 0.0, 0.0, 0.0)).is_none());
    }

    #[test]
    fn inputs_and_labels() {
        assert!(valid_input("pad:LT"));
        assert!(valid_input("key:65"));
        assert!(!valid_input("key:27"));
        assert!(!valid_input("key:116"));
        assert!(!valid_input("key:17"));
        assert_eq!(input_label("key:65"), "キー A");
        assert_eq!(input_label("pad:START"), "START / メニュー");
        assert_eq!(fkey_vk("F5"), Some(0x74));
        assert_eq!(fkey_vk("F13"), None);
        assert!((stick(0)).abs() < 1e-9);
        assert!((stick(32767) - 1.0).abs() < 1e-9);
        assert!((stick(-32768) + 1.0).abs() < 1e-6);
    }
}
