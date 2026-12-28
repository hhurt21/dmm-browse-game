//! v1.0 脱 WebView2：Win32 + Direct2D 1.1 / DirectWrite のネイティブ UI（設計書 3 章）。
//!
//! - 各ウィンドウ（ランチャー・キーバー・トースト・ミキサー・F1・F9・個別設定）は同じウィンドウクラスの
//!   `Surface` で、描画はイベントが来たときだけ（WM_PAINT・マウス・タイマー）。アイドル時は CPU/GPU 0%
//! - 画面は即時モード：`View::frame(&mut Ui)` が描画と当たり判定を同時に行い、操作は従来の HTML/JS と同じ
//!   `{t:"..."}` の JSON（`Action`）として main.rs の IPC 処理へ渡す。設定値・一覧も従来と同じ JSON で受け取る
//! - 背景ブラシは #14171D、`WM_ERASEBKGND` で白塗りさせない（白フラッシュ防止）
//! - D3D11 の超解像・録画とはデバイスを共有しない（UI スレッド専有の ID2D1Factory1）

pub mod card;
pub mod help_overlay;
pub mod icon_cache;
pub mod loupe;
pub mod keybar;
pub mod launcher;
pub mod layout;
pub mod loading_hud;
pub mod multiview_bar;
pub mod overlay;
pub mod palette;
pub mod settings_f9;
pub mod side_panel;
pub mod theme;
pub mod toast;
pub mod volume_mixer;
pub mod widgets;

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::Value;
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory1, ID2D1HwndRenderTarget, ID2D1SolidColorBrush, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_IMMEDIATELY, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, EndPaint, InvalidateRect, ScreenToClient, SetBkColor, SetTextColor, CLEARTYPE_QUALITY,
    DEFAULT_CHARSET, FF_DONTCARE, FW_NORMAL, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

pub use layout::Rect;
pub use widgets::Ui;

pub const WM_APP_REFRESH: u32 = WM_APP + 1;
/// WM_MOUSELEAVE（Win32_UI_Controls を入れずに済むよう値で持つ）
const WM_MOUSELEAVE_: u32 = 0x02A3;

/// 画面からの操作。`sid` は操作の対象になるゲーム（分離ウィンドウのキーバーなど）。None ならランチャー扱い
pub struct Action {
    pub sid: Option<usize>,
    pub msg: Value,
}

pub trait View: Any {
    fn frame(&mut self, ui: &mut Ui);
    /// キー入力（WM_KEYDOWN）。true なら処理済み
    fn key(&mut self, _vk: u32, _out: &mut Vec<Action>) -> bool {
        false
    }
    /// × を押された／Esc。true ならウィンドウを隠す（既定）、false なら何もしない
    fn on_close(&mut self, _out: &mut Vec<Action>) -> bool {
        true
    }
    /// 外側をクリックして非アクティブになったら隠す（ポップアップ用）
    fn hide_on_deactivate(&self) -> bool {
        false
    }
    /// 一定間隔で描き直す（ms・0 なら止める）。録画時間・トーストの寿命など
    fn timer_ms(&self) -> u32 {
        0
    }
    fn as_any(&mut self) -> &mut dyn Any;
}

// ---- 描画資源 ----

pub struct Gfx {
    pub d2d: ID2D1Factory1,
    pub dw: IDWriteFactory,
    formats: RefCell<HashMap<(u32, bool, u8), IDWriteTextFormat>>,
    pub(crate) measure_cache: RefCell<HashMap<(u64, u32, bool), f32>>,
    edit_brush: HBRUSH,
    edit_fonts: RefCell<HashMap<i32, HFONT>>,
}

thread_local! {
    static GFX: RefCell<Option<std::rc::Rc<Gfx>>> = const { RefCell::new(None) };
    static SURFACES: RefCell<HashMap<isize, Surface>> = RefCell::new(HashMap::new());
    static SINK: RefCell<Option<Box<dyn Fn(Action)>>> = RefCell::new(None);
}

/// 終了の合図のあとは D2D / DXGI を作り直さない
static SHUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 終了前に画面の D2D / DXGI の物を全部手放す。
/// 置いたままだと、終了の最後（プロセスの後片付け中）にスレッドローカルとして解放され、
/// そのころには DXGI が止まっていて例外 0x87A を投げ、毎回「落ちた」扱いになる。
pub fn shutdown() {
    SHUT.store(true, std::sync::atomic::Ordering::SeqCst);
    let surfaces = SURFACES.with(|m| m.try_borrow_mut().map(|mut m| std::mem::take(&mut *m)).unwrap_or_default());
    drop(surfaces);
    let sink = SINK.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.take()));
    drop(sink);
    let g = GFX.with(|g| g.try_borrow_mut().ok().and_then(|mut g| g.take()));
    drop(g);
}

pub fn gfx() -> Option<std::rc::Rc<Gfx>> {
    if SHUT.load(std::sync::atomic::Ordering::SeqCst) {
        return None;
    }
    GFX.with(|g| {
        if g.borrow().is_none() {
            let made = unsafe {
                (|| -> windows::core::Result<Gfx> {
                    let d2d: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
                    let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
                    Ok(Gfx {
                        d2d,
                        dw,
                        formats: RefCell::new(HashMap::new()),
                        measure_cache: RefCell::new(HashMap::new()),
                        edit_brush: CreateSolidBrush(COLORREF(theme::EDIT_BG_COLORREF)),
                        edit_fonts: RefCell::new(HashMap::new()),
                    })
                })()
            };
            *g.borrow_mut() = made.ok().map(std::rc::Rc::new);
        }
        g.borrow().clone()
    })
}

/// 0 = 左寄せ・1 行、1 = 中央・1 行、2 = 右寄せ・1 行、3 = 左寄せ・折り返し（上寄せ）
impl Gfx {
    pub fn format(&self, size: f32, bold: bool, mode: u8) -> Option<IDWriteTextFormat> {
        let key = ((size * 10.0) as u32, bold, mode);
        if let Some(f) = self.formats.borrow().get(&key) {
            return Some(f.clone());
        }
        let f = unsafe {
            let font: Vec<u16> = theme::FONT.encode_utf16().chain(Some(0)).collect();
            let f = self
                .dw
                .CreateTextFormat(
                    PCWSTR(font.as_ptr()),
                    None,
                    if bold { DWRITE_FONT_WEIGHT_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL },
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("ja-jp"),
                )
                .ok()?;
            if mode == 3 {
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            } else {
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = f.SetTextAlignment(match mode {
                    1 => DWRITE_TEXT_ALIGNMENT_CENTER,
                    2 => DWRITE_TEXT_ALIGNMENT_TRAILING,
                    _ => DWRITE_TEXT_ALIGNMENT_LEADING,
                });
                // 入りきらない文字は「…」で省略（文字の半分切れを出さない）
                if let Ok(sign) = self.dw.CreateEllipsisTrimmingSign(&f) {
                    let t = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                    let _ = f.SetTrimming(&t, &sign);
                }
            }
            f
        };
        self.formats.borrow_mut().insert(key, f.clone());
        Some(f)
    }

    fn edit_font(&self, px: i32) -> HFONT {
        if let Some(f) = self.edit_fonts.borrow().get(&px) {
            return *f;
        }
        let name: Vec<u16> = theme::FONT.encode_utf16().chain(Some(0)).collect();
        let f = unsafe {
            CreateFontW(
                -px,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                FF_DONTCARE.0 as u32,
                PCWSTR(name.as_ptr()),
            )
        };
        self.edit_fonts.borrow_mut().insert(px, f);
        f
    }
}

// ---- 入力状態 ----

#[derive(Default, Debug)]
pub struct Input {
    pub mx: f32,
    pub my: f32,
    pub inside: bool,
    pub down: bool,
    pub pressed: Option<(f32, f32)>,
    pub click: Option<(f32, f32)>,
    pub rclick: Option<(f32, f32)>,
    pub mclick: Option<(f32, f32)>,
    pub press_pos: (f32, f32),
    pub moved_since_press: bool,
    pub wheel: f32,
    pub active: Option<u64>,
    pub hand: bool,
    tracking: bool,
}

pub(crate) struct EditBox {
    pub hwnd: HWND,
    pub used: bool,
    pub last: (i32, i32, i32, i32),
    /// 今回のコマで置き直した（描き終えたら入力欄も描き直す）
    pub moved: bool,
    /// v1.1.1 付けているフォントの大きさ（物理 px）。DPI が変わったら付け直す
    pub font_px: i32,
}

#[derive(Default)]
pub(crate) struct Scroll {
    pub off: f32,
    pub content: f32,
    pub view_h: f32,
}

pub struct Surface {
    pub hwnd: HWND,
    rt: Option<ID2D1HwndRenderTarget>,
    rt_size: (u32, u32),
    rt_scale: f32,
    pub view: Box<dyn View>,
    pub input: Input,
    pub scale: f32,
    pub(crate) brushes: HashMap<u32, ID2D1SolidColorBrush>,
    pub(crate) bitmaps: HashMap<String, ID2D1Bitmap>,
    pub(crate) edits: HashMap<u64, EditBox>,
    pub(crate) scrolls: HashMap<u64, Scroll>,
    timer_on: u32,
    /// この描画で指している説明（Ui::tip）と、いま待っている／出している説明
    pub(crate) tip_now: Option<String>,
    tip_cur: Option<String>,
    /// 前回の描画で当たり判定に使った領域（マウスが別の部品へ移ったときだけ描き直す）
    pub(crate) hot_next: Vec<Rect>,
    hot: Vec<Rect>,
    hot_idx: Option<usize>,
}

/// マウスの位置が入っている当たり判定の領域（後から描いたものが上）
fn hot_index(hot: &[Rect], x: f32, y: f32) -> Option<usize> {
    hot.iter().rposition(|r| r.contains(x, y))
}

const CLASS: PCWSTR = w!("DFP_NativeUi");

fn register_class() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(COLORREF(theme::BG_COLORREF)),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
}

/// 操作の行き先（main.rs が設定する）
pub fn set_sink(f: impl Fn(Action) + 'static) {
    SINK.with(|s| *s.borrow_mut() = Some(Box::new(f)));
}

fn dispatch(actions: Vec<Action>) {
    if actions.is_empty() {
        return;
    }
    SINK.with(|s| {
        if let Some(f) = s.borrow().as_ref() {
            for a in actions {
                f(a);
            }
        }
    });
}

fn dpi_scale(hwnd: HWND) -> f32 {
    let d = unsafe { GetDpiForWindow(hwnd) };
    if d == 0 { 1.0 } else { d as f32 / 96.0 }
}

/// 子ウィンドウとして作る（ランチャー面・キーバー）
pub fn create_child(parent: isize, view: Box<dyn View>) -> isize {
    create(parent, WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN, WINDOW_EX_STYLE::default(), (0, 0, 10, 10), view, true)
}

/// 所有ウィンドウとして作る（F9・F1・ミキサー・トースト・個別設定）。最初は隠れたまま
pub fn create_owned(owner: isize, style: WINDOW_STYLE, ex: WINDOW_EX_STYLE, rect: (i32, i32, i32, i32), title: &str, view: Box<dyn View>) -> isize {
    // WS_CLIPCHILDREN：入力欄（EDIT）の上を描き直しで塗らない（マウスを動かすたびに入力欄がちらつくのを防ぐ）
    let h = create(owner, style | WS_CLIPCHILDREN, ex, rect, view, false);
    if h != 0 {
        let t: Vec<u16> = crate::i18n::tr(title).encode_utf16().chain(Some(0)).collect();
        unsafe {
            let _ = SetWindowTextW(HWND(h as *mut _), PCWSTR(t.as_ptr()));
        }
        // Windows 11 の暗いタイトルバー
        unsafe {
            let dark: i32 = 1;
            let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                HWND(h as *mut _),
                windows::Win32::Graphics::Dwm::DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const _ as *const _,
                4,
            );
        }
        if let Ok(mut g) = crate::winutil::NATIVE_TOPS.lock() {
            g.push(h);
        }
    }
    h
}

fn create(parent: isize, style: WINDOW_STYLE, ex: WINDOW_EX_STYLE, r: (i32, i32, i32, i32), view: Box<dyn View>, visible: bool) -> isize {
    register_class();
    let hwnd = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        CreateWindowExW(
            ex,
            CLASS,
            PCWSTR::null(),
            style | if visible { WS_VISIBLE } else { WINDOW_STYLE(0) },
            r.0,
            r.1,
            r.2.max(1),
            r.3.max(1),
            if parent != 0 { Some(HWND(parent as *mut _)) } else { None },
            None,
            Some(hinst.into()),
            None,
        )
        .unwrap_or_default()
    };
    if hwnd.0.is_null() {
        return 0;
    }
    let s = Surface {
        hwnd,
        rt: None,
        rt_size: (0, 0),
        rt_scale: 0.0,
        view,
        input: Input::default(),
        scale: dpi_scale(hwnd),
        brushes: HashMap::new(),
        bitmaps: HashMap::new(),
        edits: HashMap::new(),
        scrolls: HashMap::new(),
        timer_on: 0,
        tip_now: None,
        tip_cur: None,
        hot_next: Vec::new(),
        hot: Vec::new(),
        hot_idx: None,
    };
    SURFACES.with(|m| m.borrow_mut().insert(hwnd.0 as isize, s));
    invalidate(hwnd.0 as isize);
    hwnd.0 as isize
}

/// 画像を読み直させる（アイコンを差し替えたとき）
pub fn forget_image(key: &str) {
    icon_cache::forget(key);
    SURFACES.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            for (h, s) in m.iter_mut() {
                if s.bitmaps.remove(key).is_some() {
                    invalidate(*h);
                }
            }
        }
    });
}

pub fn invalidate(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            let _ = InvalidateRect(Some(HWND(hwnd as *mut _)), None, false);
        }
    }
}

/// 特定の画面（View の型）を取り出して更新する。見つかれば描き直しも頼む
pub fn with_view<T: View + 'static, R>(hwnd: isize, f: impl FnOnce(&mut T) -> R) -> Option<R> {
    let r = SURFACES.with(|m| {
        let mut m = m.try_borrow_mut().ok()?;
        let s = m.get_mut(&hwnd)?;
        let v = s.view.as_any().downcast_mut::<T>()?;
        Some(f(v))
    });
    if r.is_some() {
        invalidate(hwnd);
    }
    r
}

pub fn set_bounds_px(hwnd: isize, x: i32, y: i32, w: i32, h: i32, top: bool) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let _ = SetWindowPos(
            HWND(hwnd as *mut _),
            Some(if top { HWND_TOP } else { HWND_BOTTOM }),
            x,
            y,
            w.max(1),
            h.max(1),
            // SWP_NOOWNERZORDER：付けないと、小窓を出すたびに本体の窓（中のゲーム画面＝別プロセス）まで並べ直され、
            // その返事を待つ間（読み込み中は 0.3〜0.6 秒）本体が止まる
            SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
        );
    }
}

pub fn show(hwnd: isize, on: bool) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let _ = ShowWindow(HWND(hwnd as *mut _), if on { SW_SHOWNA } else { SW_HIDE });
    }
}

pub fn show_active(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let h = HWND(hwnd as *mut _);
        let _ = ShowWindow(h, SW_SHOW);
        let _ = SetForegroundWindow(h);
    }
}

pub fn is_visible(hwnd: isize) -> bool {
    hwnd != 0 && unsafe { IsWindowVisible(HWND(hwnd as *mut _)).as_bool() }
}

pub fn destroy(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(hwnd as *mut _));
        }
    }
}

fn lp_xy(lp: LPARAM) -> (i32, i32) {
    let x = (lp.0 & 0xffff) as u16 as i16 as i32;
    let y = ((lp.0 >> 16) & 0xffff) as u16 as i16 as i32;
    (x, y)
}

fn paint(s: &mut Surface) -> Vec<Action> {
    let Some(g) = gfx() else { return Vec::new() };
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(s.hwnd, &mut rc);
    }
    let (pw, ph) = ((rc.right - rc.left).max(1) as u32, (rc.bottom - rc.top).max(1) as u32);
    if s.rt.is_none() {
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0 * s.scale,
            dpiY: 96.0 * s.scale,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES { hwnd: s.hwnd, pixelSize: D2D_SIZE_U { width: pw, height: ph }, presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY };
        s.rt = unsafe { g.d2d.CreateHwndRenderTarget(&props, &hp).ok() };
        s.rt_size = (pw, ph);
        s.rt_scale = s.scale;
        s.brushes.clear();
        s.bitmaps.clear();
        if let Some(rt) = s.rt.as_ref() {
            unsafe { rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE) };
        }
    } else if let Some(rt) = s.rt.as_ref() {
        if (s.scale - s.rt_scale).abs() > 0.001 {
            unsafe { rt.SetDpi(96.0 * s.scale, 96.0 * s.scale) };
            s.rt_scale = s.scale;
        }
        if (pw, ph) != s.rt_size {
            unsafe { let _ = rt.Resize(&D2D_SIZE_U { width: pw, height: ph }); }
            s.rt_size = (pw, ph);
        }
    }
    let Some(rt) = s.rt.clone() else { return Vec::new() };
    let mut out = Vec::new();
    let size = (pw as f32 / s.scale, ph as f32 / s.scale);
    s.input.hand = false;
    for e in s.edits.values_mut() {
        e.used = false;
    }
    let mut redraw: bool;
    let close: bool;
    unsafe {
        rt.BeginDraw();
        let mut ui = Ui::new(&rt, &g, s, size, &mut out);
        ui.clear(theme::BG);
        // View を一時的に外して描く（描画中に同じ Surface を借りない）
        let mut view = std::mem::replace(&mut ui.surface.view, Box::new(NullView));
        view.frame(&mut ui);
        ui.surface.view = view;
        redraw = ui.redraw;
        close = ui.close;
        let r = rt.EndDraw(None, None);
        if let Err(e) = r {
            // D2DERR_RECREATE_TARGET：作り直しは次の WM_PAINT で
            if e.code().0 as u32 == 0x8899000C {
                s.rt = None;
                s.rt_size = (0, 0);
                s.rt_scale = 0.0;
                redraw = true;
            }
        }
    }
    let mut edits_moved = false;
    // 使わなかった入力欄は隠す
    for e in s.edits.values_mut() {
        if !e.used && e.last.2 != 0 {
            unsafe {
                let _ = ShowWindow(e.hwnd, SW_HIDE);
            }
            e.last = (0, 0, 0, 0);
        }
        // 親の絵が後から重なると、置き直した入力欄に前の画面の絵が残ることがある
        if std::mem::take(&mut e.moved) && e.used {
            unsafe {
                let _ = InvalidateRect(Some(e.hwnd), None, true);
            }
            edits_moved = true;
        }
    }
    if edits_moved {
        unsafe {
            SetTimer(Some(s.hwnd), EDIT_TIMER, 80, None);
        }
    }
    s.input.click = None;
    s.input.rclick = None;
    s.input.mclick = None;
    s.input.pressed = None;
    s.input.wheel = 0.0;
    let want = s.view.timer_ms();
    if want != s.timer_on {
        unsafe {
            if want == 0 {
                let _ = KillTimer(Some(s.hwnd), 1);
            } else {
                SetTimer(Some(s.hwnd), 1, want, None);
            }
        }
        s.timer_on = want;
    }
    s.hot = std::mem::take(&mut s.hot_next);
    s.hot_idx = if s.input.inside { hot_index(&s.hot, s.input.mx, s.input.my) } else { None };
    let now_tip = s.tip_now.take();
    if now_tip != s.tip_cur {
        s.tip_cur = now_tip;
        tip_hide();
        unsafe {
            if s.tip_cur.is_some() {
                SetTimer(Some(s.hwnd), TIP_TIMER, 500, None);
            } else {
                let _ = KillTimer(Some(s.hwnd), TIP_TIMER);
            }
        }
    }
    if close {
        unsafe {
            let _ = ShowWindow(s.hwnd, SW_HIDE);
        }
    }
    if redraw {
        invalidate(s.hwnd.0 as isize);
    }
    out
}

// ---- ツールチップ（旧 HTML の title の代わり）----

const TIP_TIMER: usize = 2;
/// 置き直した入力欄を、親の絵が出終わった後にもう一度描く
const EDIT_TIMER: usize = 0x4544;
const TIP_MAX_W: f32 = 380.0;

thread_local! {
    static TIP: RefCell<isize> = const { RefCell::new(0) };
}

struct TipView {
    text: String,
}

impl View for TipView {
    fn frame(&mut self, ui: &mut Ui) {
        let full = ui.full();
        ui.fill(full, theme::hex(0x0E1322));
        ui.stroke(full, 0.0, theme::hex(0x7EA4FF), 1.0);
        let t = self.text.clone();
        ui.text_wrap(8.0, 5.0, full.w - 16.0, &t, theme::FS, theme::TEXT, false);
    }
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

/// 文字の大きさ（DIP）。折り返し幅 max_w
fn text_size(s: &str, size: f32, max_w: f32) -> (f32, f32) {
    let s = &*crate::i18n::tr(s);
    let Some(g) = gfx() else { return (max_w, size * 1.5) };
    let Some(f) = g.format(size, false, 3) else { return (max_w, size * 1.5) };
    let ws: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        if let Ok(l) = g.dw.CreateTextLayout(&ws, &f, max_w, 2000.0) {
            let mut m = windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS::default();
            if l.GetMetrics(&mut m).is_ok() {
                return (m.widthIncludingTrailingWhitespace.ceil(), m.height.ceil());
            }
        }
    }
    (max_w, size * 1.5)
}

fn tip_show(text: &str, scale: f32) {
    let mut h = TIP.with(|t| *t.borrow());
    if h == 0 {
        h = create(
            0,
            WS_POPUP,
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
            (0, 0, 10, 10),
            Box::new(TipView { text: String::new() }),
            false,
        );
        TIP.with(|t| *t.borrow_mut() = h);
    }
    if h == 0 {
        return;
    }
    with_view::<TipView, _>(h, |v| v.text = text.to_string());
    let (tw, th) = text_size(text, theme::FS, TIP_MAX_W);
    let (w, hh) = (((tw + 18.0) * scale) as i32, ((th + 11.0) * scale) as i32);
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    // 画面の端からはみ出さない（下のキーバーでは上に出す）
    let mut x = pt.x + (12.0 * scale) as i32;
    let mut y = pt.y + (22.0 * scale) as i32;
    unsafe {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let wa = mi.rcWork;
            if x + w > wa.right {
                x = (wa.right - w).max(wa.left);
            }
            if y + hh > wa.bottom {
                y = pt.y - hh - (8.0 * scale) as i32;
            }
        }
        let _ = SetWindowPos(HWND(h as *mut _), Some(HWND_TOPMOST), x, y, w.max(1), hh.max(1), SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    invalidate(h);
}

fn tip_hide() {
    let h = TIP.with(|t| *t.borrow());
    if h != 0 {
        unsafe {
            let _ = ShowWindow(HWND(h as *mut _), SW_HIDE);
        }
    }
}

struct NullView;
impl View for NullView {
    fn frame(&mut self, _ui: &mut Ui) {}
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

/// Surface を一時的に取り出して処理する（処理中に届いた同じ窓へのメッセージは既定処理へ回す）
fn with_surface<R>(hwnd: HWND, f: impl FnOnce(&mut Surface) -> R) -> Option<R> {
    let key = hwnd.0 as isize;
    let mut s = SURFACES.with(|m| m.try_borrow_mut().ok().and_then(|mut m| m.remove(&key)))?;
    let r = f(&mut s);
    SURFACES.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            m.insert(key, s);
        }
    });
    Some(r)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            if let Some(g) = gfx() {
                let hdc = HDC(wp.0 as *mut _);
                SetTextColor(hdc, COLORREF(theme::EDIT_TEXT_COLORREF));
                SetBkColor(hdc, COLORREF(theme::EDIT_BG_COLORREF));
                return LRESULT(g.edit_brush.0 as isize);
            }
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut ps);
            let out = with_surface(hwnd, paint).unwrap_or_default();
            let _ = EndPaint(hwnd, &ps);
            crate::bench_log::mark("launcher_first_paint");
            dispatch(out);
            return LRESULT(0);
        }
        WM_SIZE => {
            invalidate(hwnd.0 as isize);
        }
        WM_DPICHANGED => {
            with_surface(hwnd, |s| {
                s.scale = ((wp.0 & 0xffff) as f32 / 96.0).max(0.5);
                s.rt = None;
            });
            let r = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            invalidate(hwnd.0 as isize);
            return LRESULT(0);
        }
        0x02E3 => {
            // v1.1.1 WM_DPICHANGED_AFTERPARENT：子窓（ランチャー面・キーバー）は親が別の拡大率のモニターへ移ったときにこれだけ届く
            let sc = dpi_scale(hwnd);
            with_surface(hwnd, |s| {
                if (s.scale - sc).abs() > 0.001 {
                    s.scale = sc;
                    s.rt = None;
                }
            });
            invalidate(hwnd.0 as isize);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let (x, y) = lp_xy(lp);
            let need = with_surface(hwnd, |s| {
                s.input.mx = x as f32 / s.scale;
                s.input.my = y as f32 / s.scale;
                let was_inside = s.input.inside;
                s.input.inside = true;
                if s.input.down {
                    let (px, py) = s.input.press_pos;
                    if (s.input.mx - px).abs() + (s.input.my - py).abs() > 5.0 {
                        s.input.moved_since_press = true;
                    }
                }
                if !s.input.tracking {
                    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    let _ = TrackMouseEvent(&mut t);
                    s.input.tracking = true;
                }
                // 押している最中（ドラッグ・スライダー）か、指している部品が変わったときだけ描き直す
                let idx = hot_index(&s.hot, s.input.mx, s.input.my);
                s.input.down || s.input.active.is_some() || !was_inside || idx != s.hot_idx
            })
            .unwrap_or(true);
            if need {
                invalidate(hwnd.0 as isize);
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE_ => {
            with_surface(hwnd, |s| {
                s.input.inside = false;
                s.input.tracking = false;
                s.tip_cur = None;
            });
            let _ = KillTimer(Some(hwnd), TIP_TIMER);
            tip_hide();
            invalidate(hwnd.0 as isize);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            tip_hide();
            let (x, y) = lp_xy(lp);
            SetCapture(hwnd);
            with_surface(hwnd, |s| {
                let p = (x as f32 / s.scale, y as f32 / s.scale);
                s.input.down = true;
                s.input.pressed = Some(p);
                s.input.press_pos = p;
                s.input.moved_since_press = false;
                s.input.mx = p.0;
                s.input.my = p.1;
            });
            invalidate(hwnd.0 as isize);
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (x, y) = lp_xy(lp);
            let _ = ReleaseCapture();
            with_surface(hwnd, |s| {
                let p = (x as f32 / s.scale, y as f32 / s.scale);
                s.input.down = false;
                s.input.mx = p.0;
                s.input.my = p.1;
                if !s.input.moved_since_press || s.input.active.is_some() {
                    s.input.click = Some(p);
                }
            });
            invalidate(hwnd.0 as isize);
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            // ほかの窓にマウスを取られたら、押したままの扱いをやめる（ドラッグの終わりを必ず届ける）
            if lp.0 != hwnd.0 as isize {
                let was = with_surface(hwnd, |s| std::mem::replace(&mut s.input.down, false)).unwrap_or(false);
                if was {
                    invalidate(hwnd.0 as isize);
                }
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let (x, y) = lp_xy(lp);
            with_surface(hwnd, |s| s.input.rclick = Some((x as f32 / s.scale, y as f32 / s.scale)));
            invalidate(hwnd.0 as isize);
            return LRESULT(0);
        }
        WM_MBUTTONUP => {
            let (x, y) = lp_xy(lp);
            with_surface(hwnd, |s| s.input.mclick = Some((x as f32 / s.scale, y as f32 / s.scale)));
            invalidate(hwnd.0 as isize);
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xffff) as u16 as i16 as f32 / 120.0;
            let (sx, sy) = lp_xy(lp);
            let mut pt = POINT { x: sx, y: sy };
            let _ = ScreenToClient(hwnd, &mut pt);
            with_surface(hwnd, |s| {
                s.input.wheel += delta;
                s.input.mx = pt.x as f32 / s.scale;
                s.input.my = pt.y as f32 / s.scale;
            });
            invalidate(hwnd.0 as isize);
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            if (lp.0 & 0xffff) as u32 == HTCLIENT {
                let hand = with_surface(hwnd, |s| s.input.hand).unwrap_or(false);
                let _ = SetCursor(LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }).ok());
                return LRESULT(1);
            }
        }
        WM_TIMER if wp.0 == EDIT_TIMER => {
            let _ = KillTimer(Some(hwnd), EDIT_TIMER);
            let hs = with_surface(hwnd, |s| s.edits.values().filter(|e| e.used).map(|e| e.hwnd).collect::<Vec<_>>()).unwrap_or_default();
            for h in hs {
                let _ = InvalidateRect(Some(h), None, true);
            }
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == TIP_TIMER => {
            let _ = KillTimer(Some(hwnd), TIP_TIMER);
            if let Some((Some(t), scale)) = with_surface(hwnd, |s| (s.tip_cur.clone(), s.scale)) {
                if !with_surface(hwnd, |s| s.input.down).unwrap_or(true) {
                    tip_show(&t, scale);
                }
            }
            return LRESULT(0);
        }
        WM_TIMER | WM_APP_REFRESH => {
            invalidate(hwnd.0 as isize);
            return LRESULT(0);
        }
        WM_COMMAND => {
            // EDIT の EN_CHANGE（文字が変わった）→ 絞り込みなどを描き直す
            invalidate(hwnd.0 as isize);
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let mut out = Vec::new();
            let handled = with_surface(hwnd, |s| {
                if wp.0 as u32 == 0x1B {
                    let hide = s.view.on_close(&mut out);
                    if hide {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    true
                } else {
                    s.view.key(wp.0 as u32, &mut out)
                }
            })
            .unwrap_or(false);
            dispatch(out);
            if handled {
                invalidate(hwnd.0 as isize);
                return LRESULT(0);
            }
        }
        WM_ACTIVATE => {
            if (wp.0 & 0xffff) as u32 == WA_INACTIVE {
                let hide = with_surface(hwnd, |s| s.view.hide_on_deactivate()).unwrap_or(false);
                if hide {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
        }
        WM_CLOSE => {
            let mut out = Vec::new();
            let hide = with_surface(hwnd, |s| s.view.on_close(&mut out)).unwrap_or(true);
            dispatch(out);
            if hide {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            SURFACES.with(|m| {
                if let Ok(mut m) = m.try_borrow_mut() {
                    m.remove(&(hwnd.0 as isize));
                }
            });
            if let Ok(mut g) = crate::winutil::NATIVE_TOPS.lock() {
                g.retain(|h| *h != hwnd.0 as isize);
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// EDIT（日本語入力）を用意する。位置は物理 px
pub(crate) fn ensure_edit(s: &mut Surface, id: u64, r: (i32, i32, i32, i32), initial: &str, font_px: i32, password: bool) -> HWND {
    let parent = s.hwnd;
    let e = s.edits.entry(id).or_insert_with(|| unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let style = WS_CHILD | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32) | if password { WINDOW_STYLE(ES_PASSWORD as u32) } else { WINDOW_STYLE(0) };
        let h = CreateWindowExW(WINDOW_EX_STYLE::default(), w!("EDIT"), PCWSTR::null(), style, r.0, r.1, r.2, r.3, Some(parent), None, Some(hinst.into()), None)
            .unwrap_or_default();
        if let Some(g) = gfx() {
            let f = g.edit_font(font_px);
            SendMessageW(h, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
        }
        let t: Vec<u16> = initial.encode_utf16().chain(Some(0)).collect();
        let _ = SetWindowTextW(h, PCWSTR(t.as_ptr()));
        // Enter・Esc・↑↓ は画面（View::key）へ渡す（1 行の EDIT では使わないキー）
        let _ = windows::Win32::UI::Shell::SetWindowSubclass(h, Some(edit_keys), 0x4544, 0);
        EditBox { hwnd: h, used: false, last: (0, 0, 0, 0), moved: false, font_px }
    });
    e.used = true;
    if e.font_px != font_px {
        // 別の拡大率のモニターへ移った：文字の大きさを合わせる
        if let Some(g) = gfx() {
            let f = g.edit_font(font_px);
            unsafe {
                SendMessageW(e.hwnd, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
            }
        }
        e.font_px = font_px;
    }
    if e.last != r {
        unsafe {
            let _ = SetWindowPos(e.hwnd, Some(HWND_TOP), r.0, r.1, r.2.max(1), r.3.max(1), SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        e.last = r;
        e.moved = true;
    }
    e.hwnd
}

thread_local! {
    /// IME で変換中（未確定の文字がある）入力欄。変換中の Enter・Esc・↑↓ は IME に任せる（#17）
    static IME_COMPOSING: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

/// 変換中は Enter・Esc・↑↓ を画面側へ回さない（確定や候補選びのキーを横取りしない）
fn edit_key_is_ours(k: u32, composing: bool) -> bool {
    !composing && matches!(k, 0x0D | 0x1B | 0x26 | 0x28)
}

unsafe extern "system" fn edit_keys(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _d: usize) -> LRESULT {
    const WM_NCDESTROY: u32 = 0x0082;
    const WM_IME_STARTCOMPOSITION: u32 = 0x010D;
    const WM_IME_ENDCOMPOSITION: u32 = 0x010E;
    if msg == WM_NCDESTROY {
        IME_COMPOSING.with(|c| {
            if c.get() == hwnd.0 as isize {
                c.set(0);
            }
        });
        let _ = windows::Win32::UI::Shell::RemoveWindowSubclass(hwnd, Some(edit_keys), 0x4544);
        return windows::Win32::UI::Shell::DefSubclassProc(hwnd, msg, wp, lp);
    }
    match msg {
        WM_IME_STARTCOMPOSITION => IME_COMPOSING.with(|c| c.set(hwnd.0 as isize)),
        WM_IME_ENDCOMPOSITION | WM_KILLFOCUS => IME_COMPOSING.with(|c| {
            if c.get() == hwnd.0 as isize {
                c.set(0)
            }
        }),
        _ => {}
    }
    let k = wp.0 as u32;
    let composing = IME_COMPOSING.with(|c| c.get() == hwnd.0 as isize);
    let ours = edit_key_is_ours(k, composing);
    if ours && msg == WM_KEYDOWN {
        if let Ok(p) = windows::Win32::UI::WindowsAndMessaging::GetParent(hwnd) {
            SendMessageW(p, WM_KEYDOWN, Some(wp), Some(lp));
        }
        return LRESULT(0);
    }
    // Enter・Esc で「ポン」と鳴らさない
    if msg == WM_CHAR && !composing && matches!(k, 0x0D | 0x1B) {
        return LRESULT(0);
    }
    windows::Win32::UI::Shell::DefSubclassProc(hwnd, msg, wp, lp)
}

pub(crate) fn edit_text(h: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(h).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(h, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..got])
    }
}

pub(crate) fn set_edit_text(h: HWND, s: &str) {
    let t: Vec<u16> = s.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let _ = SetWindowTextW(h, PCWSTR(t.as_ptr()));
    }
}

#[allow(dead_code)]
pub fn surface_count() -> usize {
    SURFACES.with(|m| m.try_borrow().map(|m| m.len()).unwrap_or(0))
}

pub fn client_size_px(h: isize) -> (i32, i32) {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(HWND(h as *mut _), &mut rc);
    }
    (rc.right - rc.left, rc.bottom - rc.top)
}

#[allow(dead_code)]
fn _iface_check(x: &ID2D1HwndRenderTarget) -> windows::core::Result<()> {
    let _ = x.cast::<windows::Win32::Graphics::Direct2D::ID2D1RenderTarget>()?;
    Ok(())
}

#[cfg(test)]
mod ime_tests {
    use super::edit_key_is_ours;

    #[test]
    fn keys_go_to_ime_while_composing() {
        for k in [0x0D, 0x1B, 0x26, 0x28] {
            assert!(edit_key_is_ours(k, false));
            assert!(!edit_key_is_ours(k, true));
        }
        assert!(!edit_key_is_ours(0x41, false));
    }
}
