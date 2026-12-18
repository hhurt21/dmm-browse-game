//! 共通ウィジェット（設計書 3.3）：パネル・ラベル・ボタン／ピル・スライダー（2 点レンジ）・チェック・セグメント・
//! スクロール・テキスト入力（日本語 IME のため Win32 標準 EDIT）。
//! 即時モード：毎回の描画で当たり判定もする。ボタンには必ず文字を付ける（記号だけのボタンにしない）。

use serde_json::Value;
use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1HwndRenderTarget, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{DWRITE_MEASURING_MODE_NATURAL, DWRITE_TEXT_METRICS};

use super::layout::Rect;
use super::theme::{self, Rgba};
use super::{Action, Gfx, Surface};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Btn {
    Normal,
    Primary,
    Green,
    Danger,
    On,
    Rec,
    Warn,
}

pub struct SliderOut {
    /// 表示用の今の値（ドラッグ中は指の位置）
    pub value: f64,
    /// 指を離した・クリックしたときに確定した値
    pub committed: Option<f64>,
}

pub struct Ui<'a> {
    pub rt: &'a ID2D1HwndRenderTarget,
    pub g: &'a Gfx,
    pub surface: &'a mut Surface,
    pub size: (f32, f32),
    pub out: &'a mut Vec<Action>,
    pub redraw: bool,
    pub close: bool,
    clip: Vec<Rect>,
    /// この画面からの操作の対象ゲーム（分離ウィンドウのキーバーなど）
    pub sid: Option<usize>,
}

fn rgba_key(c: Rgba) -> u32 {
    ((c.0 * 255.0) as u32) << 24 | ((c.1 * 255.0) as u32) << 16 | ((c.2 * 255.0) as u32) << 8 | (c.3 * 255.0) as u32
}

fn rf(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h }
}

fn with_wide<R>(s: &str, f: impl FnOnce(&[u16]) -> R) -> R {
    thread_local! {
        static BUF: std::cell::RefCell<Vec<u16>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    BUF.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            b.clear();
            b.extend(s.encode_utf16());
            f(&b)
        } else {
            let v: Vec<u16> = s.encode_utf16().collect();
            f(&v)
        }
    })
}

fn fnv1a_str(seed: u64, s: &str) -> u64 {
    let mut h = seed ^ (s.len() as u64);
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

impl<'a> Ui<'a> {
    pub(crate) fn new(rt: &'a ID2D1HwndRenderTarget, g: &'a Gfx, surface: &'a mut Surface, size: (f32, f32), out: &'a mut Vec<Action>) -> Self {
        Ui { rt, g, surface, size, out, redraw: false, close: false, clip: Vec::new(), sid: None }
    }

    pub fn full(&self) -> Rect {
        Rect::new(0.0, 0.0, self.size.0, self.size.1)
    }

    // ---- 送信 ----

    pub fn send(&mut self, msg: Value) {
        self.out.push(Action { sid: self.sid, msg });
    }

    /// `{t}` だけの操作（json! を毎回展開しないための小さな関数・exe を軽くする）
    #[inline(never)]
    pub fn send_t(&mut self, t: &str) {
        let mut m = serde_json::Map::new();
        m.insert("t".into(), Value::String(t.into()));
        self.send(Value::Object(m));
    }

    /// `{t, outer: {key: value}}` の操作（v08_set・録画のリプレイ設定）
    #[inline(never)]
    pub fn send_nested(&mut self, t: &str, outer: &str, key: &str, v: Value) {
        let mut inner = serde_json::Map::new();
        inner.insert(key.into(), v);
        self.send_kv(t, outer, Value::Object(inner));
    }

    /// `{t, key: value}` の操作
    #[inline(never)]
    pub fn send_kv(&mut self, t: &str, key: &str, v: Value) {
        let mut m = serde_json::Map::new();
        m.insert("t".into(), Value::String(t.into()));
        m.insert(key.into(), v);
        self.send(Value::Object(m));
    }

    // ---- 描画の基本 ----

    fn brush(&mut self, c: Rgba) -> Option<ID2D1SolidColorBrush> {
        let k = rgba_key(c);
        if let Some(b) = self.surface.brushes.get(&k) {
            return Some(b.clone());
        }
        let b = unsafe { self.rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: c.0, g: c.1, b: c.2, a: c.3 }, None).ok()? };
        self.surface.brushes.insert(k, b.clone());
        Some(b)
    }

    pub fn clear(&mut self, c: Rgba) {
        unsafe { self.rt.Clear(Some(&D2D1_COLOR_F { r: c.0, g: c.1, b: c.2, a: c.3 })) };
    }

    pub fn fill(&mut self, r: Rect, c: Rgba) {
        if let Some(b) = self.brush(c) {
            unsafe { self.rt.FillRectangle(&rf(r), &b) };
        }
    }

    pub fn round(&mut self, r: Rect, radius: f32, c: Rgba) {
        if let Some(b) = self.brush(c) {
            let rr = D2D1_ROUNDED_RECT { rect: rf(r), radiusX: radius, radiusY: radius };
            unsafe { self.rt.FillRoundedRectangle(&rr, &b) };
        }
    }

    pub fn stroke(&mut self, r: Rect, radius: f32, c: Rgba, width: f32) {
        if let Some(b) = self.brush(c) {
            let h = width / 2.0;
            let rr = D2D1_ROUNDED_RECT { rect: rf(Rect::new(r.x + h, r.y + h, r.w - width, r.h - width)), radiusX: radius, radiusY: radius };
            unsafe { self.rt.DrawRoundedRectangle(&rr, &b, width, None) };
        }
    }

    pub fn hline(&mut self, x: f32, y: f32, w: f32, c: Rgba) {
        self.fill(Rect::new(x, y, w, 1.0), c);
    }

    // ---- 文字 ----

    /// 1 行（省略記号つき）。align: 0 左 / 1 中央 / 2 右
    pub fn text(&mut self, r: Rect, s: &str, size: f32, c: Rgba, bold: bool, align: u8) {
        if s.is_empty() || r.w <= 1.0 {
            return;
        }
        let s = &*crate::i18n::tr(s);
        let Some(f) = self.g.format(size, bold, align.min(2)) else { return };
        let Some(b) = self.brush(c) else { return };
        with_wide(s, |w| unsafe {
            self.rt.DrawText(
                w,
                &f,
                &rf(r),
                &b,
                D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                DWRITE_MEASURING_MODE_NATURAL,
            )
        });
    }

    /// 折り返す文。使った高さを返す
    pub fn text_wrap(&mut self, x: f32, y: f32, w: f32, s: &str, size: f32, c: Rgba, bold: bool) -> f32 {
        let s = &*crate::i18n::tr(s);
        let h = self.measure_wrap(s, size, bold, w);
        if !s.is_empty() {
            if let (Some(f), Some(b)) = (self.g.format(size, bold, 3), self.brush(c)) {
                with_wide(s, |ws| unsafe {
                    self.rt.DrawText(ws, &f, &rf(Rect::new(x, y, w, h + 2.0)), &b, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, DWRITE_MEASURING_MODE_NATURAL)
                });
            }
        }
        h
    }

    pub fn measure(&self, s: &str, size: f32, bold: bool) -> f32 {
        let s = &*crate::i18n::tr(s);
        let key = (fnv1a_str(0xcbf29ce484222325, s), (size * 10.0) as u32, bold);
        if let Some(&v) = self.g.measure_cache.borrow().get(&key) {
            return v;
        }
        let Some(f) = self.g.format(size, bold, 3) else { return s.chars().count() as f32 * size };
        let measured = with_wide(s, |ws| unsafe {
            if let Ok(l) = self.g.dw.CreateTextLayout(ws, &f, 4096.0, 200.0) {
                let mut m = DWRITE_TEXT_METRICS::default();
                if l.GetMetrics(&mut m).is_ok() {
                    return Some(m.widthIncludingTrailingWhitespace.ceil());
                }
            }
            None
        });
        if let Some(v) = measured {
            let mut cache = self.g.measure_cache.borrow_mut();
            if cache.len() >= 512 {
                cache.clear();
            }
            cache.insert(key, v);
            return v;
        }
        s.chars().count() as f32 * size
    }

    pub fn measure_wrap(&self, s: &str, size: f32, bold: bool, w: f32) -> f32 {
        if s.is_empty() {
            return 0.0;
        }
        let s = &*crate::i18n::tr(s);
        let wb = w.max(10.0);
        let key = (fnv1a_str(0x84222325cbf29ce4 ^ ((wb.round() as u64) << 1), s), (size * 10.0) as u32, bold);
        if let Some(&v) = self.g.measure_cache.borrow().get(&key) {
            return v;
        }
        let Some(f) = self.g.format(size, bold, 3) else { return size * 1.4 };
        let measured = with_wide(s, |ws| unsafe {
            if let Ok(l) = self.g.dw.CreateTextLayout(ws, &f, wb, 10000.0) {
                let mut m = DWRITE_TEXT_METRICS::default();
                if l.GetMetrics(&mut m).is_ok() {
                    return Some(m.height.ceil());
                }
            }
            None
        });
        if let Some(v) = measured {
            let mut cache = self.g.measure_cache.borrow_mut();
            if cache.len() >= 512 {
                cache.clear();
            }
            cache.insert(key, v);
            return v;
        }
        size * 1.4
    }

    // ---- 当たり判定 ----

    pub fn in_clip(&self, x: f32, y: f32) -> bool {
        self.clip.last().map(|c| c.contains(x, y)).unwrap_or(true)
    }

    pub fn hover(&mut self, r: Rect) -> bool {
        let hr = match self.clip.last() {
            Some(c) => c.intersect(r),
            None => r,
        };
        self.surface.hot_next.push(hr);
        let i = &self.surface.input;
        
        i.inside && r.contains(i.mx, i.my) && self.in_clip(i.mx, i.my) && (i.active.is_none() || i.down)
    }

    pub fn clicked(&mut self, r: Rect) -> bool {
        if let Some((x, y)) = self.surface.input.click {
            if r.contains(x, y) && self.in_clip(x, y) && self.surface.input.active.is_none() {
                self.surface.input.click = None;
                return true;
            }
        }
        false
    }

    pub fn rclicked(&mut self, r: Rect) -> bool {
        if let Some((x, y)) = self.surface.input.rclick {
            if r.contains(x, y) && self.in_clip(x, y) {
                self.surface.input.rclick = None;
                return true;
            }
        }
        false
    }

    pub fn mclicked(&mut self, r: Rect) -> bool {
        if let Some((x, y)) = self.surface.input.mclick {
            if r.contains(x, y) && self.in_clip(x, y) {
                self.surface.input.mclick = None;
                return true;
            }
        }
        false
    }

    /// モーダルの後ろの画面がクリック・ホイールを受けないように、入力を預かる（あとで restore_input で戻す）
    pub fn hold_input(&mut self) -> HeldInput {
        let i = &mut self.surface.input;
        HeldInput { click: i.click.take(), rclick: i.rclick.take(), mclick: i.mclick.take(), pressed: i.pressed.take(), wheel: std::mem::take(&mut i.wheel) }
    }

    pub fn restore_input(&mut self, h: HeldInput) {
        let i = &mut self.surface.input;
        i.click = h.click;
        i.rclick = h.rclick;
        i.mclick = h.mclick;
        i.pressed = h.pressed;
        i.wheel = h.wheel;
    }

    pub fn pressed_in(&self, r: Rect) -> bool {
        self.surface
            .input
            .pressed
            .map(|(x, y)| r.contains(x, y) && self.in_clip(x, y))
            .unwrap_or(false)
    }

    pub fn mouse(&self) -> (f32, f32) {
        (self.surface.input.mx, self.surface.input.my)
    }

    pub fn mouse_down(&self) -> bool {
        self.surface.input.down
    }

    pub fn dragging_moved(&self) -> bool {
        self.surface.input.down && self.surface.input.moved_since_press
    }

    /// v1.4.0：押している所から窓（いちばん外側）ごとドラッグで動かす
    pub fn drag_window(&mut self) {
        use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
        use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, PostMessageW, GA_ROOT, HTCAPTION, WM_NCLBUTTONDOWN};
        self.surface.input.down = false;
        self.surface.input.pressed = None;
        unsafe {
            let root = GetAncestor(self.surface.hwnd, GA_ROOT);
            let _ = ReleaseCapture();
            let _ = PostMessageW(Some(root), WM_NCLBUTTONDOWN, windows::Win32::Foundation::WPARAM(HTCAPTION as usize), windows::Win32::Foundation::LPARAM(0));
        }
    }

    /// v1.1.1 描き直しより先に「動かして離した」まで済んだ（素早いドラッグ）。押した位置から 5px 以上動いていた
    pub fn released_moved(&self) -> bool {
        !self.surface.input.down && self.surface.input.moved_since_press
    }

    /// 押した位置（離した後でも残る）
    pub fn press_pos(&self) -> (f32, f32) {
        self.surface.input.press_pos
    }

    /// マウスを 0.5 秒止めると出る説明（旧 HTML の title）
    pub fn tip(&mut self, r: Rect, text: &str) {
        self.surface.hot_next.push(r);
        let i = &self.surface.input;
        if i.inside && !i.down && r.contains(i.mx, i.my) && self.in_clip(i.mx, i.my) {
            self.surface.tip_now = Some(text.to_string());
        }
    }

    pub fn set_hand(&mut self) {
        self.surface.input.hand = true;
    }

    pub fn active(&self) -> Option<u64> {
        self.surface.input.active
    }

    pub fn set_active(&mut self, id: Option<u64>) {
        self.surface.input.active = id;
    }

    pub fn push_clip(&mut self, r: Rect) {
        let r = match self.clip.last() {
            Some(c) => c.intersect(r),
            None => r,
        };
        unsafe { self.rt.PushAxisAlignedClip(&rf(r), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
        self.clip.push(r);
    }

    pub fn pop_clip(&mut self) {
        if self.clip.pop().is_some() {
            unsafe { self.rt.PopAxisAlignedClip() };
        }
    }

    // ---- ウィジェット ----

    pub fn btn_w(&self, label: &str, size: f32) -> f32 {
        self.measure(label, size, true) + size * 1.4
    }

    pub fn button(&mut self, r: Rect, label: &str, kind: Btn) -> bool {
        self.button_sz(r, label, kind, theme::FS)
    }

    pub fn button_sz(&mut self, r: Rect, label: &str, kind: Btn, size: f32) -> bool {
        let hov = self.hover(r);
        if hov {
            self.set_hand();
        }
        let (bg, border, fg) = match kind {
            Btn::Normal => (if hov { theme::BTN_HOVER } else { theme::BTN }, theme::hex(0x4A5875), theme::TEXT),
            Btn::Primary => (if hov { theme::hex(0x4F8FF8) } else { theme::ACCENT }, theme::hex(0x7FA9FF), theme::hex(0xFFFFFF)),
            Btn::Green => (if hov { theme::hex(0x1F7049) } else { theme::GREEN_BG }, theme::hex(0x4AE39E), theme::hex(0xFFFFFF)),
            Btn::Danger => (if hov { theme::hex(0x84293A) } else { theme::DANGER_BG }, theme::hex(0xFF7B82), theme::hex(0xFFE3E5)),
            Btn::On => (if hov { theme::hex(0x2A6FE8) } else { theme::ON }, theme::hex(0x8FB3FF), theme::hex(0xFFFFFF)),
            Btn::Rec => (if hov { theme::hex(0xC0213B) } else { theme::hex(0xA6192E) }, theme::hex(0xFF6B81), theme::hex(0xFFFFFF)),
            Btn::Warn => (if hov { theme::hex(0x6E5114) } else { theme::hex(0x5A4210) }, theme::WARN, theme::hex(0xFFE7AE)),
        };
        let rad = (r.h / 2.0).min(7.0);
        self.round(r, rad, bg);
        self.stroke(r, rad, border, 1.0);
        self.text(r.pad(4.0, 0.0), label, size, fg, true, 1);
        self.clicked(r)
    }

    /// 文字幅に合わせたボタンを横に並べる（入らなければ折り返す）。押された番号と使った高さ
    pub fn button_row(&mut self, x: f32, y: f32, w: f32, items: &[(&str, Btn)], h: f32) -> (Option<usize>, f32) {
        let mut hs = super::layout::HStack::new(Rect::new(x, y, w, h), h, 6.0);
        let mut hit = None;
        for (i, (label, kind)) in items.iter().enumerate() {
            let bw = self.btn_w(label, theme::FS);
            let r = hs.next(bw);
            if self.button(r, label, *kind) {
                hit = Some(i);
            }
        }
        (hit, hs.height())
    }

    /// 選択肢を並べ、今の値を青くする
    pub fn choice_row(&mut self, x: f32, y: f32, w: f32, items: &[&str], cur: Option<usize>, h: f32) -> (Option<usize>, f32) {
        let v: Vec<(&str, Btn)> = items.iter().enumerate().map(|(i, s)| (*s, if Some(i) == cur { Btn::On } else { Btn::Normal })).collect();
        self.button_row(x, y, w, &v, h)
    }

    /// チェック（ラベルは折り返す）。押されたかと使った高さ
    pub fn check(&mut self, x: f32, y: f32, w: f32, label: &str, on: bool, tag: Option<(&str, Rgba, Rgba)>) -> (bool, f32) {
        let box_sz = 18.0;
        let mut tx = x + box_sz + 8.0;
        let mut tag_w = 0.0;
        if let Some((t, _, _)) = tag {
            tag_w = self.measure(t, theme::FS_SMALL, true) + 10.0;
        }
        let label_w = (w - (tx - x) - tag_w - (if tag.is_some() { 6.0 } else { 0.0 })).max(40.0);
        let lh = self.measure_wrap(label, theme::FS, false, label_w).max(box_sz);
        let row = Rect::new(x, y, w, lh + 4.0);
        let hov = self.hover(row);
        if hov {
            self.set_hand();
            self.round(row, 6.0, theme::hexa(0xFFFFFF, 0.04));
        }
        let b = Rect::new(x, y + 2.0, box_sz, box_sz);
        self.round(b, 4.0, if on { theme::ON } else { theme::hex(0x272D3A) });
        self.stroke(b, 4.0, if on { theme::hex(0x8FB3FF) } else { theme::hex(0x5A6782) }, 1.2);
        if on {
            self.text(b, "✓", 13.0, theme::hex(0xFFFFFF), true, 1);
        }
        if let Some((t, bg, fg)) = tag {
            let tr = Rect::new(tx, y + 2.0, tag_w, 18.0);
            self.round(tr, 4.0, bg);
            self.text(tr, t, theme::FS_SMALL, fg, true, 1);
            tx += tag_w + 6.0;
        }
        self.text_wrap(tx, y + 1.0, label_w, label, theme::FS, theme::TEXT, false);
        (self.clicked(row), lh + 4.0)
    }

    /// スライダー（ドラッグ追従・ホイール微調整）。確定は指を離したとき
    pub fn slider(&mut self, id: u64, r: Rect, value: f64, min: f64, max: f64, step: f64) -> SliderOut {
        let track = Rect::new(r.x, r.y + r.h / 2.0 - 3.0, r.w, 6.0);
        let mut v = value;
        let mut committed = None;
        let to_val = |mx: f32| -> f64 {
            let t = ((mx - r.x) / r.w.max(1.0)).clamp(0.0, 1.0) as f64;
            let raw = min + (max - min) * t;
            ((raw / step).round() * step).clamp(min, max)
        };
        if self.pressed_in(r) && self.active().is_none() {
            self.set_active(Some(id));
            self.surface.input.pressed = None;
        }
        if self.active() == Some(id) {
            let (mx, _) = self.mouse();
            v = to_val(mx);
            if !self.mouse_down() {
                committed = Some(v);
                self.set_active(None);
                self.surface.input.click = None;
            }
        } else if self.hover(r) {
            self.set_hand();
            let wh = self.surface.input.wheel;
            if wh != 0.0 {
                v = (value + step * wh.signum() as f64).clamp(min, max);
                committed = Some(v);
                self.surface.input.wheel = 0.0;
            }
        }
        let t = if max > min { ((v - min) / (max - min)) as f32 } else { 0.0 };
        self.round(track, 3.0, theme::hex(0x2B3345));
        self.round(Rect::new(track.x, track.y, track.w * t, track.h), 3.0, theme::ACCENT);
        let kx = r.x + r.w * t;
        self.round(Rect::new(kx - 8.0, r.y + r.h / 2.0 - 8.0, 16.0, 16.0), 8.0, theme::hex(0xE8EEFF));
        SliderOut { value: v, committed }
    }

    /// 2 点レンジ（ギャラリーの切り出し範囲）。(開始, 終了, 確定したか)
    pub fn range2(&mut self, id: u64, r: Rect, a: f64, b: f64, max: f64) -> (f64, f64, bool) {
        let track = Rect::new(r.x, r.y + r.h / 2.0 - 3.0, r.w, 6.0);
        let to_val = |mx: f32| -> f64 { (((mx - r.x) / r.w.max(1.0)).clamp(0.0, 1.0) as f64 * max * 2.0).round() / 2.0 };
        let (mut na, mut nb) = (a, b);
        let mut done = false;
        if self.pressed_in(r) && self.active().is_none() {
            let (mx, _) = self.mouse();
            let v = to_val(mx);
            let which = if (v - a).abs() <= (v - b).abs() { id } else { id + 1 };
            self.set_active(Some(which));
            self.surface.input.pressed = None;
        }
        if let Some(act) = self.active().filter(|x| *x == id || *x == id + 1) {
            let (mx, _) = self.mouse();
            let v = to_val(mx);
            if act == id {
                na = v.min(nb - 0.5).max(0.0);
            } else {
                nb = v.max(na + 0.5).min(max);
            }
            if !self.mouse_down() {
                done = true;
                self.set_active(None);
                self.surface.input.click = None;
            }
        }
        let x0 = r.x + r.w * (na / max.max(0.01)) as f32;
        let x1 = r.x + r.w * (nb / max.max(0.01)) as f32;
        self.round(track, 3.0, theme::hex(0x2B3345));
        self.fill(Rect::new(x0, track.y, (x1 - x0).max(1.0), track.h), theme::ACCENT);
        for kx in [x0, x1] {
            self.round(Rect::new(kx - 6.0, r.y + 2.0, 12.0, r.h - 4.0), 4.0, theme::hex(0xE8EEFF));
        }
        (na, nb, done)
    }

    /// テキスト入力（日本語 IME 対応の Win32 EDIT）。今の文字列を返す
    pub fn edit(&mut self, id: u64, r: Rect, initial: &str, placeholder: &str) -> String {
        self.edit_ex(id, r, initial, placeholder, false)
    }

    pub fn edit_ex(&mut self, id: u64, r: Rect, initial: &str, placeholder: &str, password: bool) -> String {
        // 枠はこちらで描き、EDIT は内側に置く
        self.round(r, 6.0, theme::hex(0x232A34));
        self.stroke(r, 6.0, theme::hex(0x5B79C9), 1.0);
        let vis = self.clip.last().map(|c| c.contains(r.x, r.y) && c.contains(r.x + r.w - 1.0, r.y + r.h - 1.0)).unwrap_or(true);
        if !vis {
            return self.surface.edits.get(&id).map(|e| super::edit_text(e.hwnd)).unwrap_or_else(|| initial.to_string());
        }
        let sc = self.surface.scale;
        let inner = r.pad(7.0, (r.h - 18.0).max(0.0) / 2.0);
        let px = (
            (inner.x * sc).round() as i32,
            (inner.y * sc).round() as i32,
            (inner.w * sc).round() as i32,
            (inner.h.max(16.0) * sc).round() as i32,
        );
        let is_new = !self.surface.edits.contains_key(&id);
        let h = super::ensure_edit(self.surface, id, px, initial, (13.0 * sc).round() as i32, password);
        if is_new && !placeholder.is_empty() {
            let p: Vec<u16> = crate::i18n::tr(placeholder).encode_utf16().chain(Some(0)).collect();
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                    h,
                    0x1501,
                    Some(windows::Win32::Foundation::WPARAM(1)),
                    Some(windows::Win32::Foundation::LPARAM(p.as_ptr() as isize)),
                );
            }
        }
        super::edit_text(h)
    }

    /// 入力欄に文字を打てるようにする（コマンドパレットを開いたとき）
    pub fn focus_edit(&mut self, id: u64) {
        if let Some(e) = self.surface.edits.get(&id) {
            unsafe {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(e.hwnd));
            }
        }
    }

    pub fn set_edit(&mut self, id: u64, s: &str) {
        if let Some(e) = self.surface.edits.get(&id) {
            super::set_edit_text(e.hwnd, s);
        }
    }

    /// 縦スクロールの始まり。中身を置くときに引く量（オフセット）を返す
    pub fn scroll_begin(&mut self, id: u64, view: Rect) -> f32 {
        let wheel = self.surface.input.wheel;
        let inside = view.contains(self.surface.input.mx, self.surface.input.my);
        let sc = self.surface.scrolls.entry(id).or_default();
        sc.view_h = view.h;
        if inside && wheel != 0.0 {
            sc.off -= wheel * 60.0;
            self.surface.input.wheel = 0.0;
        }
        let max_off = (sc.content - sc.view_h).max(0.0);
        sc.off = sc.off.clamp(0.0, max_off);
        let off = sc.off;
        self.push_clip(view);
        off
    }

    /// 中身の一番下（描いた座標＝スクロール後の y）を渡す
    pub fn scroll_end(&mut self, id: u64, view: Rect, content_bottom: f32, off: f32) {
        self.pop_clip();
        let content = (content_bottom + off - view.y).max(0.0);
        let thumb = {
            let sc = self.surface.scrolls.entry(id).or_default();
            sc.content = content;
            if content <= view.h + 0.5 {
                None
            } else {
                let th = (view.h * view.h / content).max(30.0);
                let ty = view.y + (view.h - th) * (sc.off / (content - view.h)).clamp(0.0, 1.0);
                Some((ty, th))
            }
        };
        if let Some((ty, th)) = thumb {
            let bar = Rect::new(view.right() - 7.0, view.y, 6.0, view.h);
            self.round(bar, 3.0, theme::hexa(0xFFFFFF, 0.05));
            self.round(Rect::new(bar.x, ty, 6.0, th), 3.0, theme::hex(0x4A5875));
            // つまみのドラッグ
            let tid = id ^ 0x5C0_0000;
            if self.pressed_in(Rect::new(bar.x - 4.0, view.y, 14.0, view.h)) && self.active().is_none() {
                self.set_active(Some(tid));
                self.surface.input.pressed = None;
            }
            if self.active() == Some(tid) {
                let (_, my) = self.mouse();
                let t = ((my - view.y - th / 2.0) / (view.h - th).max(1.0)).clamp(0.0, 1.0);
                if let Some(sc) = self.surface.scrolls.get_mut(&id) {
                    sc.off = t * (content - view.h);
                }
                if !self.mouse_down() {
                    self.set_active(None);
                    self.surface.input.click = None;
                }
                self.redraw = true;
            }
        }
    }

    /// 改善案：F9 の検索から見出しへ飛ぶ（次の描画で中身の長さに合わせて丸める）
    pub fn scroll_set(&mut self, id: u64, off: f32) {
        self.surface.scrolls.entry(id).or_default().off = off.max(0.0);
    }

    pub fn scroll_to_top(&mut self, id: u64) {
        if let Some(sc) = self.surface.scrolls.get_mut(&id) {
            sc.off = 0.0;
        }
    }

    // ---- 画像（アイコン・サムネイル） ----

    /// 読み込み済みなら描いて true。まだなら読み込みを頼んで false（描き終わったら自動で描き直す）
    pub fn image(&mut self, r: Rect, key: &str) -> bool {
        if key.is_empty() {
            return false;
        }
        if !self.surface.bitmaps.contains_key(key) {
            match super::icon_cache::take(key) {
                Some(Some((w, h, px))) => {
                    if let Some(b) = self.make_bitmap(w, h, &px) {
                        self.surface.bitmaps.insert(key.to_string(), b);
                    }
                }
                Some(None) => return false,
                None => {
                    super::icon_cache::request(key, self.surface.hwnd.0 as isize);
                    return false;
                }
            }
        }
        let Some(b) = self.surface.bitmaps.get(key).cloned() else { return false };
        let sz = unsafe { b.GetSize() };
        // 縦横比を保って中央に収める
        let s = (r.w / sz.width.max(1.0)).min(r.h / sz.height.max(1.0));
        let (dw, dh) = (sz.width * s, sz.height * s);
        let d = Rect::new(r.x + (r.w - dw) / 2.0, r.y + (r.h - dh) / 2.0, dw, dh);
        unsafe { self.rt.DrawBitmap(&b, Some(&rf(d)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None) };
        true
    }

    fn make_bitmap(&mut self, w: u32, h: u32, px: &[u8]) -> Option<ID2D1Bitmap> {
        use windows::Win32::Graphics::Direct2D::Common::D2D1_PIXEL_FORMAT;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        unsafe { self.rt.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr() as *const _), w * 4, &props).ok() }
    }

    /// 公式アイコンが無いときの、色と頭文字のエンブレム
    pub fn emblem(&mut self, r: Rect, name: &str, id: &str, fanza: bool) {
        let mut h: u32 = 2166136261;
        for b in id.bytes() {
            h ^= b as u32;
            h = h.wrapping_mul(16777619);
        }
        let hue = (h % 360) as f32;
        let c = hsl(hue, 0.6, 0.38);
        self.round(r, r.w * 0.16, c);
        self.stroke(r, r.w * 0.16, if fanza { theme::hex(0xFF6EC7) } else { theme::hex(0x5AC8FF) }, 2.0);
        let clean: String = name.chars().filter(|c| !"（）()[]".contains(*c)).take(2).collect();
        self.text(r, &clean, r.h * 0.34, theme::hex(0xFFFFFF), true, 1);
        let tag = Rect::new(r.right() - r.w * 0.42, r.bottom() - r.h * 0.22, r.w * 0.38, r.h * 0.18);
        self.round(tag, 4.0, theme::hexa(0x000000, 0.55));
        self.text(tag, if fanza { "R18" } else { "DMM" }, r.h * 0.11, if fanza { theme::hex(0xFF6EC7) } else { theme::hex(0x5AC8FF) }, true, 1);
    }

    // ---- 部品 ----

    /// 見出し（下線つき）。使った高さ
    pub fn heading(&mut self, x: f32, y: f32, w: f32, s: &str) -> f32 {
        self.text(Rect::new(x, y, w, 22.0), s, theme::FS_MID, theme::hex(0x9DB7FF), true, 0);
        self.hline(x, y + 24.0, w, theme::BORDER);
        30.0
    }

    pub fn note(&mut self, x: f32, y: f32, w: f32, s: &str) -> f32 {
        self.text_wrap(x, y, w, s, theme::FS_SMALL + 0.5, theme::SUB, false) + 4.0
    }

    /// 枠付きのお知らせ（注意・成功）
    pub fn banner(&mut self, x: f32, y: f32, w: f32, s: &str, warn: bool) -> f32 {
        let tw = w - 20.0;
        let th = self.measure_wrap(s, theme::FS_SMALL + 0.5, false, tw);
        let r = Rect::new(x, y, w, th + 14.0);
        self.round(r, 8.0, if warn { theme::WARN_BG } else { theme::hex(0x173326) });
        self.stroke(r, 8.0, if warn { theme::hex(0xD4A63A) } else { theme::hex(0x3ECF8E) }, 1.0);
        self.text_wrap(x + 10.0, y + 7.0, tw, s, theme::FS_SMALL + 0.5, if warn { theme::hex(0xFFE29A) } else { theme::hex(0xA8F5CF) }, false);
        r.h + 6.0
    }

    pub fn panel(&mut self, r: Rect) {
        self.round(r, 10.0, theme::PANEL);
        self.stroke(r, 10.0, theme::BORDER, 1.0);
    }

    pub fn badge(&mut self, x: f32, y: f32, s: &str, bg: Rgba, fg: Rgba) -> f32 {
        let w = self.measure(s, theme::FS_SMALL, true) + 12.0;
        let r = Rect::new(x, y, w, 20.0);
        self.round(r, 5.0, bg);
        self.text(r, s, theme::FS_SMALL, fg, true, 1);
        w
    }
}

pub fn hsl(h: f32, s: f32, l: f32) -> Rgba {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    Rgba(r + m, g + m, b + m, 1.0)
}

#[allow(dead_code)]
fn _cast(x: &ID2D1Bitmap) -> bool {
    x.cast::<ID2D1Bitmap>().is_ok()
}

/// hold_input で預かった入力
pub struct HeldInput {
    click: Option<(f32, f32)>,
    rclick: Option<(f32, f32)>,
    mclick: Option<(f32, f32)>,
    pressed: Option<(f32, f32)>,
    wheel: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsl_ranges() {
        let c = hsl(0.0, 1.0, 0.5);
        assert!((c.0 - 1.0).abs() < 1e-5 && c.1.abs() < 1e-5);
        let g = hsl(120.0, 1.0, 0.5);
        assert!((g.1 - 1.0).abs() < 1e-5);
        assert_eq!(rgba_key(Rgba(1.0, 0.0, 0.0, 1.0)), 0xFF0000FF);
    }
}
