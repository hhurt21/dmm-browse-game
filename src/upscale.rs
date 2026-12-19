//! 解像度非依存ネイティブ GPU アップスケーラー（Direct3D 11 + DXGI + Windows.Graphics.Capture）。
//! あらゆる DMM / FANZA ゲームの解像度（960x640, 1136x640, 1200x720, 1280x720 等）に対応し、
//! ゲームの WebGL や通信には一切触れず、GPU 上で 2 倍超解像（Anime4K CNN x2 / Anime4K Pro / FSR 1.0 / CAS）を行う。

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU16, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{w, Interface, PCSTR, PCWSTR};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Query,
    D3D11_QUERY_DATA_TIMESTAMP_DISJOINT, D3D11_QUERY_DESC, D3D11_QUERY_TIMESTAMP, D3D11_QUERY_TIMESTAMP_DISJOINT,
    ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SAMPLER_DESC, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter3, IDXGIDevice, IDXGIFactory1, IDXGIFactory2, IDXGISwapChain1, IDXGISwapChain2,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
    DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateEventW, CreateWaitableTimerExW, SetEvent, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetForegroundWindow, IsChild, MsgWaitForMultipleObjects, PeekMessageW, RegisterClassW,
    SetForegroundWindow, SetWindowDisplayAffinity, SetWindowPos, ShowWindow, TranslateMessage,
    CS_DBLCLKS, MSG, PM_REMOVE, QS_ALLINPUT, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE,
    WDA_EXCLUDEFROMCAPTURE,
    WM_CAPTURECHANGED, WM_CHAR, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_POPUP,
};

/// MIT ライセンスの学習済み 2D アニメ超解像 CNN（bloc97/Anime4K v3.2 Upscale-CNN-x2-M・任意解像度対応）
fn anime4k_cnn_hlsl() -> String {
    crate::codec::asset_str(crate::codec::ASSET_ANIME4K_CNN_HLSL)
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ShaderParams {
    src_rect: [f32; 4],
    dest_rect: [f32; 4],
    opts: [f32; 4],
    dims: [f32; 4],
    color: [f32; 4],
    extra: [f32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GpuMode {
    Off,
    Fsr1,
    Anime4k,
    Cas,
    Anime4kCnn,
}

impl GpuMode {
    pub fn parse(s: &str) -> Self {
        match s {
            "fsr1" => GpuMode::Fsr1,
            "anime4k" => GpuMode::Anime4k,
            "cas" => GpuMode::Cas,
            "anime4k_cnn" => GpuMode::Anime4kCnn,
            _ => GpuMode::Off,
        }
    }

    fn id(self) -> f32 {
        match self {
            GpuMode::Off => 0.0,
            GpuMode::Fsr1 => 1.0,
            GpuMode::Anime4k => 2.0,
            GpuMode::Cas => 3.0,
            GpuMode::Anime4kCnn => 4.0,
        }
    }
}

#[derive(Clone, Debug)]
pub enum OverlayEvent {
    Mouse(String),
    Key(u32),
    KeyCdp(String),
    Screenshot { w: u32, h: u32, rgb: Vec<u8> },
    /// v1.1.1 Before（線形の拡大）と After（超解像）を左右に並べた 1 枚
    Compare { w: u32, h: u32, rgb: Vec<u8> },
    Error(String),
}

struct SharedState {
    mode: GpuMode,
    sharpness: f32,
    compare: bool,
    allowed: bool,
    src_w: u32,
    src_h: u32,
    cap_src_w: f32,
    cap_src_h: f32,
    integer_scale: bool,
    stretch_fill: bool,
    bottom_inset_px: i32,
    target_rect: Option<(i32, i32, i32, i32)>,
    fps_limit: u32,
    bg_throttle: bool,
    app_focused: bool,
    color: [f32; 4],
}

static OVERLAY_MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
/// v1.5.0（B-04）範囲を切り抜いて拡大：ゲームごとの範囲（ゲーム画面に対する割合 x, y, w, h）
static CROPS: Mutex<Vec<(usize, [f32; 4])>> = Mutex::new(Vec::new());
/// 今かけている切り抜き（割合）。なければ None
static ACTIVE_CROP: Mutex<Option<[f32; 4]>> = Mutex::new(None);
/// 切り抜きの左上（ゲームの px）。クリックの位置を戻すのに使う
static CROP_OX: AtomicU32 = AtomicU32::new(0);
static CROP_OY: AtomicU32 = AtomicU32::new(0);

pub fn crop_of(sid: usize) -> Option<[f32; 4]> {
    CROPS.lock().ok().and_then(|g| g.iter().find(|c| c.0 == sid).map(|c| c.1))
}

pub fn set_crop_for(sid: usize, r: Option<[f32; 4]>) {
    if let Ok(mut g) = CROPS.lock() {
        g.retain(|c| c.0 != sid);
        if let Some(r) = r {
            // 小さすぎる・はみ出す範囲は直す
            let w = r[2].clamp(0.05, 1.0);
            let h = r[3].clamp(0.05, 1.0);
            g.push((sid, [r[0].clamp(0.0, 1.0 - w), r[1].clamp(0.0, 1.0 - h), w, h]));
        }
    }
}

/// 画面同期で：今のゲームの切り抜きを当てる（game_w/h はゲーム全体の px）
pub fn set_active_crop(r: Option<[f32; 4]>, game_w: u32, game_h: u32) {
    if let Ok(mut g) = ACTIVE_CROP.lock() {
        *g = r;
    }
    let (ox, oy) = r.map(|c| ((c[0] * game_w as f32) as u32, (c[1] * game_h as f32) as u32)).unwrap_or((0, 0));
    CROP_OX.store(ox, Ordering::Relaxed);
    CROP_OY.store(oy, Ordering::Relaxed);
}

/// v1.5.0（B-05）HDR 向けの補正（明るさ・ガンマ。どちらも 100 = 補正なし）
static HDR_GAIN_PCT: AtomicU32 = AtomicU32::new(100);
static HDR_GAMMA_PCT: AtomicU32 = AtomicU32::new(100);

pub fn set_hdr_fix(gain_pct: u32, gamma_pct: u32) {
    HDR_GAIN_PCT.store(gain_pct.clamp(50, 150), Ordering::Relaxed);
    HDR_GAMMA_PCT.store(gamma_pct.clamp(70, 130), Ordering::Relaxed);
}

/// どれかの画面が HDR（ST.2084）で動いているか
pub fn hdr_active() -> bool {
    use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
    use windows::Win32::Graphics::Dxgi::IDXGIOutput6;
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return false };
        let mut ai = 0;
        while let Ok(a) = f.EnumAdapters1(ai) {
            ai += 1;
            let mut oi = 0;
            while let Ok(o) = a.EnumOutputs(oi) {
                oi += 1;
                if let Ok(o6) = o.cast::<IDXGIOutput6>() {
                    if let Ok(d) = o6.GetDesc1() {
                        if d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }
}

/// v1.4.0（F-04）超解像をかける窓（0 = メイン）。分離ウィンドウに付いていくときに切り替える
static TARGET_HWND: AtomicIsize = AtomicIsize::new(0);

pub fn set_target_hwnd(h: isize) {
    TARGET_HWND.store(h, Ordering::Relaxed);
}
/// v1.1.1 次のフレームで比較画像を作る
static COMPARE_SHOT: AtomicBool = AtomicBool::new(false);

/// 比較画像（Before/After）を頼む。超解像が動いていなければ false
pub fn request_compare() -> bool {
    if !pill().0 {
        return false;
    }
    COMPARE_SHOT.store(true, Ordering::Release);
    true
}
/// v1.1.0：前処理のバンディング除去（既定 ON）
static DEBAND: AtomicBool = AtomicBool::new(true);

pub fn set_deband(on: bool) {
    DEBAND.store(on, Ordering::Relaxed);
}
/// 超解像の今の状態（F9 とキーバーの説明に出す）
static STATUS: Mutex<String> = Mutex::new(String::new());

fn set_status(s: String) {
    if let Ok(mut g) = STATUS.lock() {
        if *g != s {
            *g = s;
        }
    }
}

/// v1.1.1 止めている理由（main が毎回の同期で決める）。0 = 止める理由なし
static BLOCK_REASON: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// キーバーの札（稼働中か・短い文字）。変わったらキーバーを描き直す
static PILL: Mutex<(bool, String)> = Mutex::new((false, String::new()));
static PILL_HWND: AtomicIsize = AtomicIsize::new(0);
/// F9 の設定窓（状態欄を描き直す）
static PILL_HWND2: AtomicIsize = AtomicIsize::new(0);

pub fn set_status_view(h: isize) {
    PILL_HWND2.store(h, Ordering::Relaxed);
}

pub const R_OFF: u8 = 1;
pub const R_LAUNCHER: u8 = 2;
pub const R_DMM_PAGE: u8 = 3;
pub const R_F2_FULL: u8 = 4;
pub const R_MV_GRID: u8 = 5;
pub const R_DETACHED: u8 = 6;
pub const R_PAUSED: u8 = 7;
pub const R_HIDDEN: u8 = 8;
pub const R_YIELD: u8 = 9;

pub fn set_block_reason(r: u8) {
    BLOCK_REASON.store(r, Ordering::Relaxed);
}

/// キーバーの窓（描き直しの宛先）
pub fn set_pill_hwnd(h: isize) {
    PILL_HWND.store(h, Ordering::Relaxed);
}

pub fn pill() -> (bool, String) {
    PILL.lock().map(|g| g.clone()).unwrap_or_default()
}

/// v1.5.0：分離ウィンドウのキーバー（札を描き直す相手）
static PILL_VIEWS: Mutex<Vec<isize>> = Mutex::new(Vec::new());

pub fn add_pill_view(h: isize) {
    if let Ok(mut g) = PILL_VIEWS.lock() {
        // 消えた窓は外す
        g.retain(|x| unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(HWND(*x as _))).as_bool() });
        if !g.contains(&h) {
            g.push(h);
        }
    }
}

/// キーバーと F9 の状態欄を描き直す（別スレッドから呼んでよい）
pub fn poke_status_views() {
    crate::native_ui::invalidate(PILL_HWND.load(Ordering::Relaxed));
    crate::native_ui::invalidate(PILL_HWND2.load(Ordering::Relaxed));
    for h in PILL_VIEWS.lock().map(|g| g.clone()).unwrap_or_default() {
        crate::native_ui::invalidate(h);
    }
}

fn set_pill(on: bool, s: &str) {
    if !on {
        OUT_FPS.store(0, Ordering::Relaxed);
        GPU_US.store(0, Ordering::Relaxed);
        crate::features::perf_diag::update_gpu(0, 0, 0);
        if let Ok(mut g) = HISTORY.lock() {
            g.clear();
        }
    }
    let changed = PILL.lock().map(|mut g| {
        if g.0 != on || g.1 != s {
            *g = (on, s.to_string());
            true
        } else {
            false
        }
    });
    if changed.unwrap_or(false) {
        poke_status_views();
    }
}

/// 止めている理由の（長い説明, 札の短い文字）
pub fn reason_text(r: u8) -> (&'static str, &'static str) {
    match r {
        R_OFF => ("オフ（F6 か F9 の超解像で選べます）", "オフ"),
        R_LAUNCHER => ("ランチャーを表示中", "ランチャー"),
        R_DMM_PAGE => ("DMM の外枠・ログイン／購入の画面（ゲームが始まると動きます）", "DMM 画面"),
        R_F2_FULL => ("F2 で DMM のページ全体を表示中（F2 でゲームだけに戻すと動きます）", "F2 全体表示"),
        R_MV_GRID => ("全体管理ビューの格子表示（配置を「スポットライト」にすると主役のタイルで動きます）", "格子表示"),
        R_DETACHED => ("分離ウィンドウ（超解像はメイン窓専用）", "メイン窓専用"),
        R_PAUSED => ("GPU のエラーで一時休止中（画面を切り替えると再開します）", "一時休止"),
        R_HIDDEN => ("窓が最小化・トレイ", "最小化"),
        R_YIELD => ("ほかのアプリが全画面で前面にいるので休止中（戻ると再開します）", "全画面に譲り中"),
        _ => ("この画面では使いません", "停止中"),
    }
}

/// 「超解像: 稼働中 (1280×720 → 1920×1080 / Anime4K CNN x2 + シャープ 45%)」または「超解像: 停止中（理由: …）」
pub fn status_text() -> String {
    let s = STATUS.lock().map(|g| g.clone()).unwrap_or_default();
    if s.is_empty() {
        return "超解像: 停止中（理由: オフ）".into();
    }
    // v1.1.1 動いていれば FPS と GPU の処理時間も
    match perf() {
        Some((ms, fps)) if s.starts_with("超解像: 稼働中") && ms > 0.0 => format!("{s}
表示 {fps} fps・GPU の処理 {ms:.2} ms／フレーム"),
        Some((_, fps)) if s.starts_with("超解像: 稼働中") => format!("{s}
表示 {fps} fps"),
        _ => s,
    }
}

fn pill_label(m: GpuMode) -> &'static str {
    match m {
        GpuMode::Off => "オフ",
        GpuMode::Fsr1 => "FSR",
        GpuMode::Anime4k => "Anime4K",
        GpuMode::Cas => "CAS",
        GpuMode::Anime4kCnn => "CNN x2",
    }
}

fn mode_label(m: GpuMode) -> &'static str {
    match m {
        GpuMode::Off => "オフ",
        GpuMode::Fsr1 => "FSR 1.0",
        GpuMode::Anime4k => "Anime4K Pro",
        GpuMode::Cas => "CAS（文字・UI くっきり）",
        GpuMode::Anime4kCnn => "Anime4K CNN x2",
    }
}
static OVERLAY_DEST_X: AtomicI32 = AtomicI32::new(0);
static OVERLAY_DEST_Y: AtomicI32 = AtomicI32::new(0);
static OVERLAY_DEST_W: AtomicI32 = AtomicI32::new(1280);
static OVERLAY_DEST_H: AtomicI32 = AtomicI32::new(720);
static OVERLAY_SRC_W: AtomicU32 = AtomicU32::new(1280);
static OVERLAY_SRC_H: AtomicU32 = AtomicU32::new(720);
static OVERLAY_CAP_ZOOM_MILLI: AtomicU32 = AtomicU32::new(1000);
static OVERLAY_BUTTONS: AtomicU32 = AtomicU32::new(0);
static OVERLAY_COMPARE_ON: AtomicBool = AtomicBool::new(false);
static OVERLAY_COMPARE_POS_MILLI: AtomicU32 = AtomicU32::new(500);
static OVERLAY_DRAG_SPLIT: AtomicBool = AtomicBool::new(false);
static OVERLAY_DISABLED_FKEYS: AtomicU16 = AtomicU16::new(0);
static OVERLAY_CB: OnceLock<Arc<dyn Fn(OverlayEvent) + Send + Sync>> = OnceLock::new();

pub struct Upscaler {
    state: Arc<Mutex<SharedState>>,
    stop: Arc<AtomicBool>,
    capture_shot: Arc<AtomicBool>,
    frame_tap: Arc<crate::recorder::UpscalerFrameTap>,
}

impl Upscaler {
    pub fn spawn(
        main_hwnd: isize,
        on_event: impl Fn(OverlayEvent) + Send + Sync + 'static,
    ) -> Self {
        let _ = OVERLAY_CB.set(Arc::new(on_event));
        OVERLAY_MAIN_HWND.store(main_hwnd, Ordering::Relaxed);
        let state = Arc::new(Mutex::new(SharedState {
            mode: GpuMode::Off,
            sharpness: 0.6,
            compare: false,
            allowed: false,
            src_w: 1280,
            src_h: 720,
            cap_src_w: 1280.0,
            cap_src_h: 720.0,
            integer_scale: false,
            stretch_fill: false,
            bottom_inset_px: 0,
            target_rect: None,
            fps_limit: 0,
            bg_throttle: true,
            app_focused: true,
            color: [0.0; 4],
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let capture_shot = Arc::new(AtomicBool::new(false));
        let frame_tap = Arc::new(crate::recorder::UpscalerFrameTap::new());
        let st = state.clone();
        let fl = stop.clone();
        let cs = capture_shot.clone();
        let ft = frame_tap.clone();
        std::thread::spawn(move || run_loop(main_hwnd, st, fl, cs, ft));
        Upscaler { state, stop, capture_shot, frame_tap }
    }

    pub fn frame_tap(&self) -> Arc<crate::recorder::UpscalerFrameTap> {
        self.frame_tap.clone()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn configure(
        &self,
        mode: GpuMode,
        sharpness_pct: u8,
        compare: bool,
        allowed: bool,
        src_w: u32,
        src_h: u32,
        cap_src_w: f32,
        cap_src_h: f32,
        cap_zoom: f64,
        integer_scale: bool,
        stretch_fill: bool,
        bottom_inset_px: u32,
        target_rect: Option<(i32, i32, i32, i32)>,
        fps_limit: u32,
        bg_throttle: bool,
        app_focused: bool,
        color: [f32; 4],
        disabled_fkeys: u16,
    ) {
        let sw = src_w.clamp(64, 2560);
        let sh = src_h.clamp(64, 1440);
        let milli = (cap_zoom.clamp(0.25, 1.0) * 1000.0).round() as u32;
        OVERLAY_SRC_W.store(sw, Ordering::Relaxed);
        OVERLAY_SRC_H.store(sh, Ordering::Relaxed);
        OVERLAY_CAP_ZOOM_MILLI.store(milli, Ordering::Relaxed);
        OVERLAY_COMPARE_ON.store(compare, Ordering::Relaxed);
        OVERLAY_DISABLED_FKEYS.store(disabled_fkeys, Ordering::Relaxed);
        if let Ok(mut s) = self.state.lock() {
            s.mode = mode;
            s.sharpness = (sharpness_pct.min(100) as f32) / 100.0;
            s.compare = compare;
            s.allowed = allowed;
            s.src_w = sw;
            s.src_h = sh;
            s.cap_src_w = cap_src_w.max(160.0);
            s.cap_src_h = cap_src_h.max(100.0);
            s.integer_scale = integer_scale;
            s.stretch_fill = stretch_fill;
            s.bottom_inset_px = bottom_inset_px as i32;
            s.target_rect = target_rect;
            s.fps_limit = fps_limit;
            s.bg_throttle = bg_throttle;
            s.app_focused = app_focused;
            s.color = color;
        }
    }

    pub fn request_screenshot(&self) {
        self.capture_shot.store(true, Ordering::Release);
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
        // 描画スレッドの次の一周を待たずに、超解像の窓を隠す
        let h = OVERLAY_HWND.load(Ordering::Relaxed);
        if h != 0 {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindowAsync(HWND(h as *mut _), SW_HIDE);
            }
        }
    }
}

pub fn calc_dest_rect(cw: i32, ch: i32, src_w: u32, src_h: u32, integer_scale: bool) -> (i32, i32, i32, i32) {
    let sw = src_w.max(1) as f64;
    let sh = src_h.max(1) as f64;
    if cw <= 0 || ch <= 0 {
        return (0, 0, src_w as i32, src_h as i32);
    }
    let scale = (cw as f64 / sw).min(ch as f64 / sh);
    let scale = if integer_scale && scale >= 1.0 {
        scale.floor().max(1.0)
    } else {
        scale.max(0.1)
    };
    let dw = (sw * scale).round() as i32;
    let dh = (sh * scale).round() as i32;
    let dx = (cw - dw).max(0) / 2;
    let dy = (ch - dh).max(0) / 2;
    (dx, dy, dw.max(1), dh.max(1))
}

struct RtTarget {
    _tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
}

/// 時間を測る問い合わせを作る（作れなければ空＝測らない）
unsafe fn make_ts(device: &ID3D11Device) -> Vec<TsSlot> {
    let mk = |q| {
        let mut out = None;
        device.CreateQuery(&D3D11_QUERY_DESC { Query: q, MiscFlags: 0 }, Some(&mut out)).ok()?;
        out
    };
    let mut v = Vec::new();
    for _ in 0..TS_RING {
        match (mk(D3D11_QUERY_TIMESTAMP_DISJOINT), mk(D3D11_QUERY_TIMESTAMP), mk(D3D11_QUERY_TIMESTAMP)) {
            (Some(disjoint), Some(start), Some(end)) => v.push(TsSlot { disjoint, start, end, pending: false }),
            _ => return Vec::new(),
        }
    }
    v
}

unsafe fn create_rt(device: &ID3D11Device, w: u32, h: u32, fmt: DXGI_FORMAT) -> windows::core::Result<RtTarget> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: fmt,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
        ..Default::default()
    };
    let mut tex = None;
    device.CreateTexture2D(&desc, None, Some(&mut tex))?;
    let tex = tex.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?;
    let mut rtv = None;
    let mut srv = None;
    device.CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
    device.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
    let rtv = rtv.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?;
    let srv = srv.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?;
    Ok(RtTarget { _tex: tex, rtv, srv })
}

struct CnnPipeline {
    convs: Vec<RtTarget>,
    last_rt: RtTarget,
    ps_convs: Vec<ID3D11PixelShader>,
    ps_last: ID3D11PixelShader,
    ps_d2s: ID3D11PixelShader,
}

impl CnnPipeline {
    unsafe fn new(device: &ID3D11Device, src_w: u32, src_h: u32) -> windows::core::Result<Self> {
        let mut convs = Vec::with_capacity(7);
        let mut ps_convs = Vec::with_capacity(7);
        let entries: [(&'static str, &[u8]); 7] = [
            ("PSCnn0", b"PSCnn0\0"), ("PSCnn1", b"PSCnn1\0"), ("PSCnn2", b"PSCnn2\0"),
            ("PSCnn3", b"PSCnn3\0"), ("PSCnn4", b"PSCnn4\0"), ("PSCnn5", b"PSCnn5\0"),
            ("PSCnn6", b"PSCnn6\0"),
        ];
        let cnn_src = anime4k_cnn_hlsl();
        for (key, e) in entries {
            convs.push(create_rt(device, src_w, src_h, DXGI_FORMAT_R16G16B16A16_FLOAT)?);
            let bc = compile_shader_cached(key, &cnn_src, e, b"ps_5_0\0")?;
            let mut ps = None;
            device.CreatePixelShader(&bc, None, Some(&mut ps))?;
            ps_convs.push(ps.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?);
        }
        let last_rt = create_rt(device, src_w, src_h, DXGI_FORMAT_R16G16B16A16_FLOAT)?;
        let last_bc = compile_shader_cached("PSCnnLast", &cnn_src, b"PSCnnLast\0", b"ps_5_0\0")?;
        let d2s_bc = compile_shader_cached("PSCnnD2S", &cnn_src, b"PSCnnD2S\0", b"ps_5_0\0")?;
        let mut ps_last = None;
        let mut ps_d2s = None;
        device.CreatePixelShader(&last_bc, None, Some(&mut ps_last))?;
        device.CreatePixelShader(&d2s_bc, None, Some(&mut ps_d2s))?;
        Ok(CnnPipeline {
            convs,
            last_rt,
            ps_convs,
            ps_last: ps_last.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?,
            ps_d2s: ps_d2s.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?,
        })
    }
}

/// v1.1.1 GPU の処理時間を測る問い合わせ（区切り・始め・終わり）。結果は数フレーム後に読む
struct TsSlot {
    disjoint: ID3D11Query,
    start: ID3D11Query,
    end: ID3D11Query,
    pending: bool,
}

const TS_RING: usize = 4;

/// 直近 1 秒の平均（GPU の処理 µs・表示 FPS）。キーバーの札と F9 に出す
static GPU_US: AtomicU32 = AtomicU32::new(0);
static OUT_FPS: AtomicU32 = AtomicU32::new(0);

/// v1.5.0（B-03）直近 60 秒の（FPS, GPU の処理 µs, いちばん遅かったフレームの間隔 ms）
static HISTORY: Mutex<std::collections::VecDeque<(u32, u32, u32)>> = Mutex::new(std::collections::VecDeque::new());

pub fn perf_history() -> Vec<(u32, u32, u32)> {
    HISTORY.lock().map(|g| g.iter().copied().collect()).unwrap_or_default()
}

fn push_history(fps: u32, us: u32, worst_ms: u32) {
    if let Ok(mut g) = HISTORY.lock() {
        g.push_back((fps, us, worst_ms));
        while g.len() > 60 {
            g.pop_front();
        }
    }
}

/// （GPU の処理 ms, FPS）。測れていなければ None
pub fn perf() -> Option<(f32, u32)> {
    let fps = OUT_FPS.load(Ordering::Relaxed);
    (fps > 0).then(|| (GPU_US.load(Ordering::Relaxed) as f32 / 1000.0, fps))
}

struct OwnedEvent(HANDLE);
unsafe impl Send for OwnedEvent {}
unsafe impl Sync for OwnedEvent {}
impl Drop for OwnedEvent {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct GpuPipeline {
    ts: Vec<TsSlot>,
    ts_next: usize,
    ts_sum_us: u64,
    ts_n: u32,
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain1,
    rtv: Option<ID3D11RenderTargetView>,
    src_w: u32,
    src_h: u32,
    src_rt: RtTarget,
    up2x_rt: RtTarget,
    cnn: Option<CnnPipeline>,
    vs: ID3D11VertexShader,
    ps_pre: ID3D11PixelShader,
    ps_up2x: ID3D11PixelShader,
    ps_finish: ID3D11PixelShader,
    /// v1.1.0 外部シェーダー（Magpie 形式）：結果を up2x_rt へ写す PS と、動いているエフェクト
    ps_copy: ID3D11PixelShader,
    ps_raw: ID3D11PixelShader,
    /// v1.1.1 前処理・本体・縮小の 3 枠
    ext: [Option<(String, crate::shader_chain::Runtime)>; crate::shader_chain::SLOTS],
    ext_requested: [String; crate::shader_chain::SLOTS],
    cb: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    frame_pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    _item: GraphicsCaptureItem,
    out_w: u32,
    out_h: u32,
    /// v1.1.0：フレーム遅延の待機オブジェクト（遅延 1 フレーム）。取れなかった環境では None
    latency_wait: Option<OwnedEvent>,
    frame_ev: Arc<OwnedEvent>,
    frame_ev_token: i64,
    closed: bool,
}

/// スワップチェーンのフラグ（作成と ResizeBuffers で同じものを渡す）
const SWAP_FLAGS: DXGI_SWAP_CHAIN_FLAG = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;

unsafe fn compile_shader_src(src: &str, entry: &[u8], target: &[u8]) -> windows::core::Result<Vec<u8>> {
    let mut blob = None;
    let mut err = None;
    let res = D3DCompile(
        src.as_ptr() as *const c_void,
        src.len(),
        None,
        None,
        None,
        PCSTR(entry.as_ptr()),
        PCSTR(target.as_ptr()),
        0,
        0,
        &mut blob,
        Some(&mut err),
    );
    if let Err(e) = res {
        if let Some(eb) = err {
            let msg = std::slice::from_raw_parts(eb.GetBufferPointer() as *const u8, eb.GetBufferSize());
            let _ = std::str::from_utf8(msg);
        }
        return Err(e);
    }
    let b = blob.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?;
    let slice = std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize());
    Ok(slice.to_vec())
}

unsafe fn compile_shader_cached(
    key: &'static str,
    src: &str,
    entry: &[u8],
    target: &[u8],
) -> windows::core::Result<Vec<u8>> {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, Vec<u8>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(map) = cache.lock() {
        if let Some(bc) = map.get(key) {
            return Ok(bc.clone());
        }
    }
    let bc = compile_shader_src(src, entry, target)?;
    if let Ok(mut map) = cache.lock() {
        map.insert(key, bc.clone());
    }
    Ok(bc)
}


/// #23：D3D11 デバイスが失われた（ドライバの更新・TDR など）ことを表す結果か
fn is_device_lost(hr: windows::core::HRESULT) -> bool {
    use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_DRIVER_INTERNAL_ERROR};
    hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET || hr == DXGI_ERROR_DEVICE_HUNG || hr == DXGI_ERROR_DRIVER_INTERNAL_ERROR
}

#[cfg(test)]
unsafe fn compile_shader(entry: &[u8], target: &[u8]) -> windows::core::Result<Vec<u8>> {
    let src = crate::codec::asset_str(crate::codec::ASSET_SHADER_HLSL);
    compile_shader_src(&src, entry, target)
}

impl GpuPipeline {
    unsafe fn new(main_hwnd: HWND, overlay_hwnd: HWND, w: u32, h: u32, src_w: u32, src_h: u32) -> Result<Self, String> {
        let step = |name: &str, e: windows::core::Error| format!("{name}: {e}");
        let mut device = None;
        let mut ctx = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )
        .map_err(|e| step("D3D11CreateDevice", e))?;
        let device = device.ok_or_else(|| "D3D11CreateDevice returned null device".to_string())?;
        let ctx = ctx.ok_or_else(|| "D3D11CreateDevice returned null context".to_string())?;
        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let dxgi_dev: IDXGIDevice = device.cast().map_err(|e| step("cast IDXGIDevice", e))?;
        // 表示用の超解像は GPU の順番を少し優先（録画の変換は -1）。権限などで失敗しても続ける
        let _ = dxgi_dev.SetGPUThreadPriority(1);
        let adapter = dxgi_dev.GetAdapter().map_err(|e| step("GetAdapter", e))?;
        let factory: IDXGIFactory2 = adapter.GetParent().map_err(|e| step("GetParent IDXGIFactory2", e))?;

        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w.max(2),
            Height: h.max(2),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            Flags: SWAP_FLAGS.0 as u32,
            ..Default::default()
        };
        let swap_chain = factory
            .CreateSwapChainForHwnd(&device, overlay_hwnd, &desc, None, None)
            .map_err(|e| step("CreateSwapChainForHwnd", e))?;
        // 余分な 1 フレームの待ちを無くす（Waitable Flip Model）
        let latency_wait = swap_chain.cast::<IDXGISwapChain2>().ok().and_then(|sc2| {
            let _ = sc2.SetMaximumFrameLatency(1);
            let h = sc2.GetFrameLatencyWaitableObject();
            (!h.is_invalid() && !h.0.is_null()).then_some(OwnedEvent(h))
        });

        let shader_src = crate::codec::asset_str(crate::codec::ASSET_SHADER_HLSL);
        let vs_bc = compile_shader_cached("VSMain", &shader_src, b"VSMain\0", b"vs_5_0\0")
            .map_err(|e| step("compile VSMain", e))?;
        let pre_bc = compile_shader_cached("PSPre", &shader_src, b"PSPre\0", b"ps_5_0\0")
            .map_err(|e| step("compile PSPre", e))?;
        let up2x_bc = compile_shader_cached("PSUp2x", &shader_src, b"PSUp2x\0", b"ps_5_0\0")
            .map_err(|e| step("compile PSUp2x", e))?;
        let fin_bc = compile_shader_cached("PSFinish", &shader_src, b"PSFinish\0", b"ps_5_0\0")
            .map_err(|e| step("compile PSFinish", e))?;
        let mut vs = None;
        let mut ps_pre = None;
        let mut ps_up2x = None;
        let mut ps_finish = None;
        let copy_bc = compile_shader_cached("PSCopy", &shader_src, b"PSCopy\0", b"ps_5_0\0").map_err(|e| step("compile PSCopy", e))?;
        let mut ps_copy = None;
        device.CreatePixelShader(&copy_bc, None, Some(&mut ps_copy)).map_err(|e| step("CreatePixelShader(copy)", e))?;
        let raw_bc = compile_shader_cached("PSRaw", &shader_src, b"PSRaw\0", b"ps_5_0\0").map_err(|e| step("compile PSRaw", e))?;
        let mut ps_raw = None;
        device.CreatePixelShader(&raw_bc, None, Some(&mut ps_raw)).map_err(|e| step("CreatePixelShader(raw)", e))?;
        device.CreateVertexShader(&vs_bc, None, Some(&mut vs)).map_err(|e| step("CreateVertexShader", e))?;
        device.CreatePixelShader(&pre_bc, None, Some(&mut ps_pre)).map_err(|e| step("CreatePixelShader(pre)", e))?;
        device.CreatePixelShader(&up2x_bc, None, Some(&mut ps_up2x)).map_err(|e| step("CreatePixelShader(up2x)", e))?;
        device.CreatePixelShader(&fin_bc, None, Some(&mut ps_finish)).map_err(|e| step("CreatePixelShader(finish)", e))?;

        let sw = src_w.clamp(64, 2560);
        let sh = src_h.clamp(64, 1440);
        let src_rt = create_rt(&device, sw, sh, DXGI_FORMAT_B8G8R8A8_UNORM).map_err(|e| step("create_rt(src)", e))?;
        let up2x_rt = create_rt(&device, sw * 2, sh * 2, DXGI_FORMAT_B8G8R8A8_UNORM).map_err(|e| step("create_rt(up2x)", e))?;

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<ShaderParams>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        let mut cb = None;
        device.CreateBuffer(&cb_desc, None, Some(&mut cb)).map_err(|e| step("CreateBuffer(cb)", e))?;

        let sam_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let mut sampler = None;
        device.CreateSamplerState(&sam_desc, Some(&mut sampler)).map_err(|e| step("CreateSamplerState", e))?;

        let winrt_dev: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_dev)
            .map_err(|e| step("CreateDirect3D11DeviceFromDXGIDevice", e))?
            .cast()
            .map_err(|e| step("cast IDirect3DDevice", e))?;
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| step("factory IGraphicsCaptureItemInterop", e))?;
        let item: GraphicsCaptureItem = interop
            .CreateForWindow(main_hwnd)
            .map_err(|e| step("CreateForWindow", e))?;
        let raw_size = item.Size().map_err(|e| step("item.Size", e))?;
        let pool_size = windows::Graphics::SizeInt32 {
            Width: if raw_size.Width > 0 { raw_size.Width } else { w.max(2) as i32 },
            Height: if raw_size.Height > 0 { raw_size.Height } else { h.max(2) as i32 },
        };
        let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_dev,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            pool_size,
        )
        .map_err(|e| format!("CreateFreeThreaded: {e}"))?;
        let frame_ev = Arc::new(OwnedEvent(
            CreateEventW(None, false, false, None).map_err(|e| step("CreateEventW", e))?,
        ));
        let ev_cb = frame_ev.clone();
        let frame_ev_token = frame_pool
            .FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, windows::core::IInspectable>::new(
                move |_, _| {
                    unsafe {
                        let _ = SetEvent(ev_cb.0);
                    }
                    Ok(())
                },
            ))
            .map_err(|e| step("FrameArrived", e))?;
        struct PoolGuard(Option<(Direct3D11CaptureFramePool, i64)>);
        impl Drop for PoolGuard {
            fn drop(&mut self) {
                if let Some((pool, tok)) = self.0.take() {
                    let _ = pool.RemoveFrameArrived(tok);
                    let _ = pool.Close();
                }
            }
        }
        let mut pool_guard = PoolGuard(Some((frame_pool, frame_ev_token)));
        let session = pool_guard
            .0
            .as_ref()
            .unwrap()
            .0
            .CreateCaptureSession(&item)
            .map_err(|e| step("CreateCaptureSession", e))?;
        struct SessionGuard(Option<GraphicsCaptureSession>);
        impl Drop for SessionGuard {
            fn drop(&mut self) {
                if let Some(s) = self.0.take() {
                    let _ = s.Close();
                }
            }
        }
        let mut sess_guard = SessionGuard(Some(session));
        if let Some(s) = sess_guard.0.as_ref() {
            let _ = s.SetIsBorderRequired(false);
            let _ = s.SetIsCursorCaptureEnabled(false);
            s.StartCapture().map_err(|e| step("StartCapture", e))?;
        }
        let (frame_pool, frame_ev_token) = pool_guard.0.take().unwrap();
        let session = sess_guard.0.take().unwrap();

        let ts = make_ts(&device);
        let mut pipe = GpuPipeline {
            device,
            ctx,
            swap_chain,
            rtv: None,
            src_w: sw,
            src_h: sh,
            src_rt,
            up2x_rt,
            cnn: None,
            ts,
            ts_next: 0,
            ts_sum_us: 0,
            ts_n: 0,
            vs: vs.ok_or_else(|| "CreateVertexShader returned null".to_string())?,
            ps_pre: ps_pre.ok_or_else(|| "CreatePixelShader(pre) returned null".to_string())?,
            ps_up2x: ps_up2x.ok_or_else(|| "CreatePixelShader(up2x) returned null".to_string())?,
            ps_finish: ps_finish.ok_or_else(|| "CreatePixelShader(finish) returned null".to_string())?,
            ps_copy: ps_copy.ok_or_else(|| "CreatePixelShader(copy) returned null".to_string())?,
            ps_raw: ps_raw.ok_or_else(|| "CreatePixelShader(raw) returned null".to_string())?,
            ext: [None, None, None],
            ext_requested: [String::new(), String::new(), String::new()],
            cb: cb.ok_or_else(|| "CreateBuffer(cb) returned null".to_string())?,
            sampler: sampler.ok_or_else(|| "CreateSamplerState returned null".to_string())?,
            frame_pool,
            session,
            _item: item,
            out_w: 0,
            out_h: 0,
            latency_wait,
            frame_ev,
            frame_ev_token,
            closed: false,
        };
        pipe.ensure_targets(w.max(2), h.max(2)).map_err(|e| step("ensure_targets", e))?;
        Ok(pipe)
    }

    unsafe fn ensure_src_targets(&mut self, sw: u32, sh: u32) -> windows::core::Result<()> {
        let sw = sw.clamp(64, 2560);
        let sh = sh.clamp(64, 1440);
        if self.src_w == sw && self.src_h == sh {
            return Ok(());
        }
        self.src_rt = create_rt(&self.device, sw, sh, DXGI_FORMAT_B8G8R8A8_UNORM)?;
        self.up2x_rt = create_rt(&self.device, sw * 2, sh * 2, DXGI_FORMAT_B8G8R8A8_UNORM)?;
        self.cnn = None;
        self.src_w = sw;
        self.src_h = sh;
        Ok(())
    }

    unsafe fn ensure_targets(&mut self, w: u32, h: u32) -> windows::core::Result<()> {
        if self.out_w == w && self.out_h == h && self.rtv.is_some() {
            return Ok(());
        }
        self.rtv = None;
        self.ctx.OMSetRenderTargets(None, None);
        self.swap_chain.ResizeBuffers(2, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, SWAP_FLAGS)?;
        let back: ID3D11Texture2D = self.swap_chain.GetBuffer(0)?;
        let mut rtv = None;
        self.device.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
        self.rtv = rtv;
        self.out_w = w;
        self.out_h = h;
        Ok(())
    }

    unsafe fn set_vp(&self, w: u32, h: u32) {
        let vp = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: w as f32,
            Height: h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        self.ctx.RSSetViewports(Some(&[vp]));
    }

    #[allow(clippy::too_many_arguments)]
    /// 終わった問い合わせを待たずに読む（まだなら次のフレームで）
    unsafe fn ts_poll(&mut self) {
        const DONOTFLUSH: u32 = 1;
        for t in self.ts.iter_mut().filter(|t| t.pending) {
            // 読めなかった（S_FALSE）ときは値が書かれないので、あり得ない値を入れておいて見分ける
            let mut dj = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT { Frequency: u64::MAX, Disjoint: false.into() };
            let _ = self.ctx.GetData(&t.disjoint, Some(&mut dj as *mut _ as *mut c_void), std::mem::size_of::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>() as u32, DONOTFLUSH);
            if dj.Frequency == u64::MAX {
                continue;
            }
            if dj.Disjoint.as_bool() || dj.Frequency == 0 {
                t.pending = false;
                continue;
            }
            let (mut a, mut b) = (u64::MAX, u64::MAX);
            let _ = self.ctx.GetData(&t.start, Some(&mut a as *mut _ as *mut c_void), 8, DONOTFLUSH);
            let _ = self.ctx.GetData(&t.end, Some(&mut b as *mut _ as *mut c_void), 8, DONOTFLUSH);
            if a == u64::MAX || b == u64::MAX {
                continue;
            }
            t.pending = false;
            if b > a {
                let us = (b - a) as u128 * 1_000_000 / dj.Frequency as u128;
                if us < 1_000_000 {
                    self.ts_sum_us += us as u64;
                    self.ts_n += 1;
                }
            }
        }
    }

    /// 1 秒ごとに平均を出して入れ替える
    fn ts_take_avg(&mut self) -> Option<u32> {
        if self.ts_n == 0 {
            return None;
        }
        let v = (self.ts_sum_us / self.ts_n as u64) as u32;
        self.ts_sum_us = 0;
        self.ts_n = 0;
        Some(v)
    }

    /// 外部シェーダーの枠を選択に合わせる（コンパイルを頼む・できたものを受け取る）
    unsafe fn sync_ext(&mut self, slot: usize) {
        use crate::shader_chain as sc;
        let want = sc::wanted(slot);
        if want.is_empty() {
            if self.ext[slot].is_some() {
                self.ext[slot] = None;
                sc::set_active(slot, "");
            }
            self.ext_requested[slot].clear();
            return;
        }
        if self.ext[slot].as_ref().map(|e| e.0 == want).unwrap_or(false) {
            return;
        }
        if self.ext_requested[slot] != want {
            self.ext_requested[slot] = want.clone();
            self.ext[slot] = None;
            sc::set_active(slot, "");
            sc::start_compile(slot, &want);
        }
        if let Some((p, r)) = sc::take_ready(slot) {
            if p == want {
                match r.and_then(|c| sc::Runtime::new(&self.device, c)) {
                    Ok(rt) => {
                        let (file, fp16) = sc::split_want(&p);
                        let stem = std::path::Path::new(file).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let name = if fp16 { format!("{stem}（FP16）") } else { stem };
                        sc::set_active(slot, &name);
                        self.ext[slot] = Some((p, rt));
                    }
                    Err(e) => {
                        if let Some(cb) = OVERLAY_CB.get() {
                            cb(OverlayEvent::Error(format!("外部シェーダーを使えません（この枠は使わずに続けます）: {e}")));
                        }
                    }
                }
            }
        }
    }

    /// 外部シェーダーの枠を走らせて OUTPUT を返す（無い・失敗したら None。失敗した枠は外す）
    unsafe fn run_ext(&mut self, slot: usize, input: ID3D11ShaderResourceView, iw: u32, ih: u32, def_out: (u32, u32)) -> Option<ID3D11ShaderResourceView> {
        let (_, rt) = self.ext[slot].as_mut()?;
        self.ctx.PSSetShaderResources(0, Some(&[None, None]));
        self.ctx.OMSetRenderTargets(None, None);
        match rt.run(&self.device, &self.ctx, &input, iw, ih, def_out) {
            Ok(out) => Some(out),
            Err(e) => {
                crate::shader_chain::set_active(slot, "");
                self.ext[slot] = None;
                if let Some(cb) = OVERLAY_CB.get() {
                    cb(OverlayEvent::Error(format!("外部シェーダーの実行に失敗しました（この枠は使わずに続けます）: {e}")));
                }
                None
            }
        }
    }

    /// テクスチャを RT へ写す（大きさが違えば線形で合わせる）
    unsafe fn copy_into(&self, rtv: &ID3D11RenderTargetView, src: ID3D11ShaderResourceView, w: u32, h: u32) {
        self.set_vp(w, h);
        self.ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
        self.ctx.VSSetShader(&self.vs, None);
        self.ctx.PSSetShader(&self.ps_copy, None);
        self.ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        self.ctx.PSSetShaderResources(0, Some(&[Some(src)]));
        self.ctx.Draw(3, 0);
        self.ctx.PSSetShaderResources(0, Some(&[None]));
        self.ctx.OMSetRenderTargets(None, None);
    }

    unsafe fn render_frame(
        &mut self,
        main_hwnd: HWND,
        mode: GpuMode,
        sharpness: f32,
        compare: bool,
        compare_split: f32,
        color: [f32; 4],
        src_w: u32,
        src_h: u32,
        src_offset: (i32, i32),
        cap_src_w: f32,
        cap_src_h: f32,
        out_w: u32,
        out_h: u32,
        dest: (i32, i32, i32, i32),
        capture_shot: &AtomicBool,
        frame_tap: &crate::recorder::UpscalerFrameTap,
    ) -> windows::core::Result<bool> {
        let Ok(mut frame) = self.frame_pool.TryGetNextFrame() else {
            return Ok(false);
        };
        // キューに古いフレームが滞留している場合は最新フレームまで読み飛ばし、遷移時の遅延やガタつきを抑える
        while let Ok(newer) = self.frame_pool.TryGetNextFrame() {
            frame = newer;
        }
        let content_size = frame.ContentSize()?;
        let surface = frame.Surface()?;
        let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
        let cap_tex: ID3D11Texture2D = access.GetInterface()?;
        let mut cap_desc = D3D11_TEXTURE2D_DESC::default();
        cap_tex.GetDesc(&mut cap_desc);
        let cap_w = cap_desc.Width.max(1) as f32;
        let cap_h = cap_desc.Height.max(1) as f32;

        if content_size.Width != cap_desc.Width as i32 || content_size.Height != cap_desc.Height as i32 {
            let dxgi_dev: IDXGIDevice = self.device.cast()?;
            let winrt_dev: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_dev)?.cast()?;
            let _ = self.frame_pool.Recreate(
                &winrt_dev,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                content_size,
            );
            // サイズ不一致の旧フレームは描画せずスキップし、一瞬の崩れ・暗転を防ぐ
            return Ok(false);
        }

        // 前のフレームの表示が終わるまで待ってから描く（最大 50ms・遅延 1 フレームに保つ）
        if let Some(h) = self.latency_wait.as_ref() {
            let _ = WaitForSingleObject(h.0, 50);
        }
        self.ensure_src_targets(src_w, src_h)?;
        self.ensure_targets(out_w.max(2), out_h.max(2))?;

        let mut ext = RECT::default();
        let _ = DwmGetWindowAttribute(
            main_hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut ext as *mut _ as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        );
        let mut pt = POINT { x: 0, y: 0 };
        let _ = ClientToScreen(main_hwnd, &mut pt);
        let src_x = (pt.x - ext.left + src_offset.0).max(0) as f32;
        let src_y = (pt.y - ext.top + src_offset.1).max(0) as f32;
        let clamped_w = cap_src_w.min((cap_w - src_x).max(1.0));
        let clamped_h = cap_src_h.min((cap_h - src_y).max(1.0));

        let mut cap_srv = None;
        self.device.CreateShaderResourceView(&cap_tex, None, Some(&mut cap_srv))?;

        let sw = self.src_w;
        let sh = self.src_h;
        // 外部シェーダー：選ばれていれば別スレッドでコンパイルし、できたら使う（その間は内蔵のまま）
        for slot in 0..crate::shader_chain::SLOTS {
            self.sync_ext(slot);
        }
        let cas_direct = mode == GpuMode::Cas
            && self.ext[crate::shader_chain::SLOT_MAIN].is_none()
            && self.ext[crate::shader_chain::SLOT_DOWN].is_none();
        let out_scale = if cas_direct { 2.0 } else { (dest.3 as f32 / sh as f32).max(0.5) };
        let params = ShaderParams {
            src_rect: match ACTIVE_CROP.lock().ok().and_then(|g| *g) {
                // v1.5.0（B-04）ゲーム画面のうち選んだ範囲だけを取り込む
                Some(c) => [(src_x + c[0] * clamped_w) / cap_w, (src_y + c[1] * clamped_h) / cap_h, c[2] * clamped_w / cap_w, c[3] * clamped_h / cap_h],
                None => [src_x / cap_w, src_y / cap_h, clamped_w / cap_w, clamped_h / cap_h],
            },
            dest_rect: [dest.0 as f32, dest.1 as f32, dest.2 as f32, dest.3 as f32],
            opts: [sharpness, mode.id(), if compare { 1.0 } else { 0.0 }, out_scale],
            dims: [1.0 / sw as f32, 1.0 / sh as f32, 1.0 / self.out_w as f32, 1.0 / self.out_h as f32],
            color,
            extra: [
                compare_split.clamp(0.05, 0.95),
                if DEBAND.load(Ordering::Relaxed) { 1.0 } else { 0.0 },
                HDR_GAIN_PCT.load(Ordering::Relaxed) as f32 / 100.0,
                HDR_GAMMA_PCT.load(Ordering::Relaxed) as f32 / 100.0,
            ],
        };
        self.ctx.UpdateSubresource(&self.cb, 0, None, &params as *const _ as *const c_void, 0, 0);

        self.ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        self.ctx.VSSetShader(&self.vs, None);
        self.ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
        self.ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));

        // v1.1.1 ここから Present までの GPU の時間を測る
        let ts_i = self.ts_next;
        if let Some(t) = self.ts.get(ts_i).filter(|t| !t.pending) {
            self.ctx.Begin(&t.disjoint);
            self.ctx.End(&t.start);
        }

        // Pass 1 (src_w x src_h)
        self.set_vp(sw, sh);
        self.ctx.OMSetRenderTargets(Some(&[Some(self.src_rt.rtv.clone())]), None);
        self.ctx.PSSetShader(&self.ps_pre, None);
        self.ctx.PSSetShaderResources(0, Some(&[cap_srv.clone()]));
        self.ctx.Draw(3, 0);

        // 前処理の枠：元の大きさのまま整え、src_rt へ戻す（あとの段はそのまま src_rt を読む）
        if let Some(out) = self.run_ext(crate::shader_chain::SLOT_PRE, self.src_rt.srv.clone(), sw, sh, (sw, sh)) {
            self.copy_into(&self.src_rt.rtv.clone(), out, sw, sh);
        }

        // CAS 単体時は 2x 中間パス（Pass 2）を省略し、PSFinish 1 パスで直結する
        let fin_src = if cas_direct {
            self.src_rt.srv.clone()
        } else {
            let mut ext_done = false;
            if let Some(out) = self.run_ext(crate::shader_chain::SLOT_MAIN, self.src_rt.srv.clone(), sw, sh, (sw * 2, sh * 2)) {
                self.copy_into(&self.up2x_rt.rtv.clone(), out, sw * 2, sh * 2);
                ext_done = true;
            }

            // Pass 2 (2x supersampling)
            if ext_done {
            } else if mode == GpuMode::Anime4kCnn {
                if self.cnn.is_none() {
                    self.cnn = Some(CnnPipeline::new(&self.device, sw, sh)?);
                }
                let Some(cnn) = self.cnn.as_ref() else {
                    return Ok(false);
                };
                let nulls7: [Option<ID3D11ShaderResourceView>; 7] = [None, None, None, None, None, None, None];
                self.set_vp(sw, sh);
                for i in 0..7 {
                    self.ctx.PSSetShaderResources(0, Some(&[None]));
                    self.ctx.OMSetRenderTargets(Some(&[Some(cnn.convs[i].rtv.clone())]), None);
                    self.ctx.PSSetShader(&cnn.ps_convs[i], None);
                    let prev_srv = if i == 0 {
                        self.src_rt.srv.clone()
                    } else {
                        cnn.convs[i - 1].srv.clone()
                    };
                    self.ctx.PSSetShaderResources(0, Some(&[Some(prev_srv)]));
                    self.ctx.Draw(3, 0);
                }
                self.ctx.PSSetShaderResources(0, Some(&nulls7));
                self.ctx.OMSetRenderTargets(Some(&[Some(cnn.last_rt.rtv.clone())]), None);
                self.ctx.PSSetShader(&cnn.ps_last, None);
                let srvs7 = [
                    Some(cnn.convs[0].srv.clone()),
                    Some(cnn.convs[1].srv.clone()),
                    Some(cnn.convs[2].srv.clone()),
                    Some(cnn.convs[3].srv.clone()),
                    Some(cnn.convs[4].srv.clone()),
                    Some(cnn.convs[5].srv.clone()),
                    Some(cnn.convs[6].srv.clone()),
                ];
                self.ctx.PSSetShaderResources(0, Some(&srvs7));
                self.ctx.Draw(3, 0);
                self.ctx.PSSetShaderResources(0, Some(&nulls7));

                self.set_vp(sw * 2, sh * 2);
                self.ctx.OMSetRenderTargets(Some(&[Some(self.up2x_rt.rtv.clone())]), None);
                self.ctx.PSSetShader(&cnn.ps_d2s, None);
                self.ctx.PSSetShaderResources(0, Some(&[Some(self.src_rt.srv.clone()), Some(cnn.last_rt.srv.clone())]));
                self.ctx.Draw(3, 0);
            } else {
                self.set_vp(sw * 2, sh * 2);
                self.ctx.PSSetShaderResources(0, Some(&[None]));
                self.ctx.OMSetRenderTargets(Some(&[Some(self.up2x_rt.rtv.clone())]), None);
                self.ctx.PSSetShader(&self.ps_up2x, None);
                self.ctx.PSSetShaderResources(0, Some(&[Some(self.src_rt.srv.clone())]));
                self.ctx.Draw(3, 0);
            }

            // 縮小の枠：2 倍の絵を画面の大きさへ（あれば最後の段はそれを読む）
            self.run_ext(crate::shader_chain::SLOT_DOWN, self.up2x_rt.srv.clone(), sw * 2, sh * 2, (dest.2.max(16) as u32, dest.3.max(16) as u32))
                .unwrap_or_else(|| self.up2x_rt.srv.clone())
        };

        // Pass 3 (Output)
        self.set_vp(self.out_w, self.out_h);
        self.ctx.PSSetShaderResources(0, Some(&[None, None]));
        self.ctx.OMSetRenderTargets(Some(std::slice::from_ref(&self.rtv)), None);
        self.ctx.VSSetShader(&self.vs, None);
        self.ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        self.ctx.PSSetShader(&self.ps_finish, None);
        let cap_srv_keep = cap_srv.clone();
        self.ctx.PSSetShaderResources(0, Some(&[Some(fin_src), cap_srv]));
        self.ctx.Draw(3, 0);
        self.ctx.PSSetShaderResources(0, Some(&[None, None]));

        if capture_shot.swap(false, Ordering::AcqRel) {
            if let Some((w, h, rgb)) = self.readback_dest_rgb(dest) {
                if let Some(cb) = OVERLAY_CB.get() {
                    cb(OverlayEvent::Screenshot { w, h, rgb });
                }
            }
        }
        if COMPARE_SHOT.swap(false, Ordering::AcqRel) {
            let ev = match self.compare_rgb(dest, cap_srv_keep.clone()) {
                Some((w, h, rgb)) => OverlayEvent::Compare { w, h, rgb },
                None => OverlayEvent::Error("比較画像を作れませんでした".into()),
            };
            if let Some(cb) = OVERLAY_CB.get() {
                cb(ev);
            }
        }
        if frame_tap.is_active() {
            if frame_tap.wants_upscaled() {
                if let Ok(back) = self.swap_chain.GetBuffer::<ID3D11Texture2D>(0) {
                    let cx = dest.0.max(0) as u32;
                    let cy = dest.1.max(0) as u32;
                    let cw = (dest.2.max(1) as u32).min(self.out_w.saturating_sub(cx));
                    let ch = (dest.3.max(1) as u32).min(self.out_h.saturating_sub(cy));
                    frame_tap.publish(&self.device, &self.ctx, &back, (cx, cy, cw, ch));
                }
            } else {
                frame_tap.publish(&self.device, &self.ctx, &self.src_rt._tex, (0, 0, self.src_w, self.src_h));
            }
        }

        if let Some(t) = self.ts.get_mut(ts_i).filter(|t| !t.pending) {
            self.ctx.End(&t.end);
            self.ctx.End(&t.disjoint);
            t.pending = true;
            self.ts_next = (ts_i + 1) % TS_RING;
        }
        // WGC FrameArrived が DWM VSync 同期済みで latency_wait も 1 フレーム上限を保つため、Present(0) で二重 VSync 落ちを防ぐ
        let hr = self.swap_chain.Present(0, Default::default());
        // #23：ドライバの更新・GPU のリセットで D3D11 デバイスが失われたら、作り直せるようにエラーで返す
        // （今までは結果を見ずに黒い画面のまま描き続けていた）
        if is_device_lost(hr) {
            return Err(windows::core::Error::from_hresult(hr));
        }
        self.ts_poll();
        Ok(true)
    }

    unsafe fn readback_dest_rgb(&self, dest: (i32, i32, i32, i32)) -> Option<(u32, u32, Vec<u8>)> {
        let back: ID3D11Texture2D = self.swap_chain.GetBuffer(0).ok()?;
        self.readback_rgb(&back, self.out_w, self.out_h, dest)
    }

    /// 比較画像：左に Before（元の絵を線形で拡大）、右に After（いま画面に出している超解像の結果）
    unsafe fn compare_rgb(&self, dest: (i32, i32, i32, i32), cap_srv: Option<ID3D11ShaderResourceView>) -> Option<(u32, u32, Vec<u8>)> {
        let (aw, ah, after) = self.readback_dest_rgb(dest)?;
        let rt = create_rt(&self.device, aw, ah, DXGI_FORMAT_B8G8R8A8_UNORM).ok()?;
        self.set_vp(aw, ah);
        self.ctx.OMSetRenderTargets(Some(&[Some(rt.rtv.clone())]), None);
        self.ctx.VSSetShader(&self.vs, None);
        self.ctx.PSSetShader(&self.ps_raw, None);
        self.ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        self.ctx.PSSetShaderResources(0, Some(&[None, cap_srv]));
        self.ctx.Draw(3, 0);
        self.ctx.PSSetShaderResources(0, Some(&[None, None]));
        self.ctx.OMSetRenderTargets(None, None);
        let (_, _, before) = self.readback_rgb(&rt._tex, aw, ah, (0, 0, aw as i32, ah as i32))?;
        const GAP: u32 = 8;
        let w = aw * 2 + GAP;
        let mut out = vec![0u8; (w * ah * 3) as usize];
        let row = (aw * 3) as usize;
        for y in 0..ah as usize {
            let o = y * (w as usize) * 3;
            out[o..o + row].copy_from_slice(&before[y * row..(y + 1) * row]);
            // 仕切り（明るい灰色）
            for b in &mut out[o + row..o + row + (GAP as usize) * 3] {
                *b = 0xC8;
            }
            let o2 = o + row + (GAP as usize) * 3;
            out[o2..o2 + row].copy_from_slice(&after[y * row..(y + 1) * row]);
        }
        Some((w, ah, out))
    }

    unsafe fn readback_rgb(&self, src: &ID3D11Texture2D, tw: u32, th: u32, dest: (i32, i32, i32, i32)) -> Option<(u32, u32, Vec<u8>)> {
        let back = src;
        let st_desc = D3D11_TEXTURE2D_DESC {
            Width: tw,
            Height: th,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut st_tex = None;
        self.device.CreateTexture2D(&st_desc, None, Some(&mut st_tex)).ok()?;
        let st_tex = st_tex?;
        self.ctx.CopyResource(&st_tex, back);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        self.ctx.Map(&st_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).ok()?;

        let x0 = dest.0.max(0).min(tw as i32 - 1) as u32;
        let y0 = dest.1.max(0).min(th as i32 - 1) as u32;
        let cw = (dest.2.max(1) as u32).min(tw.saturating_sub(x0));
        let ch = (dest.3.max(1) as u32).min(th.saturating_sub(y0));
        let pitch = mapped.RowPitch as usize;
        let raw = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * th as usize);
        let mut rgb = Vec::with_capacity((cw * ch * 3) as usize);
        for y in y0..(y0 + ch) {
            let row = &raw[(y as usize) * pitch..];
            for x in x0..(x0 + cw) {
                let o = (x as usize) * 4;
                rgb.push(row[o + 2]);
                rgb.push(row[o + 1]);
                rgb.push(row[o]);
            }
        }
        self.ctx.Unmap(&st_tex, 0);
        Some((cw, ch, rgb))
    }

    fn frame_event(&self) -> HANDLE {
        self.frame_ev.0
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        let _ = self.frame_pool.RemoveFrameArrived(self.frame_ev_token);
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
        self.latency_wait = None;
    }
}

impl Drop for GpuPipeline {
    fn drop(&mut self) {
        self.close();
    }
}

fn run_loop(
    main_hwnd_raw: isize,
    state: Arc<Mutex<SharedState>>,
    stop: Arc<AtomicBool>,
    capture_shot: Arc<AtomicBool>,
    frame_tap: Arc<crate::recorder::UpscalerFrameTap>,
) {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
        let main_root = HWND(main_hwnd_raw as _);
        let mut cur_target = main_hwnd_raw;
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("PlayCockpitGpuOverlay");
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let make_overlay = || {
            let h = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                class_name,
                w!("PlayCockpitUpscale"),
                WS_POPUP,
                0,
                0,
                1280,
                720,
                Some(main_root),
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap_or_default();
            if !h.0.is_null() {
                let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
                OVERLAY_HWND.store(h.0 as isize, Ordering::Relaxed);
            }
            h
        };
        let mut overlay = make_overlay();
        if overlay.0.is_null() {
            RoUninitialize();
            return;
        }

        let mut pipe: Option<GpuPipeline> = None;
        let mut shown = false;
        let mut positioned = false;
        let mut last_rect = (0i32, 0i32, 0i32, 0i32);
        let mut last_ui_key = (GpuMode::Off, 0u32, 0u32, 0i32, 0i32, 0u32, false);
        let mut failed_until: Option<Instant> = None;
        let mut init_retries: u8 = 0;
        let mut last_render = Instant::now();
        let mut fps_at = Instant::now();
        let mut fps_n: u32 = 0;
        let mut worst_gap = Duration::ZERO;
        let mut prev_frame = Instant::now();
        let hi_timer: Option<HANDLE> = CreateWaitableTimerExW(
            None,
            PCWSTR::null(),
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            0x1F0003,
        )
        .ok();

        let mut last_idle_reason: Option<u8> = None;

        while !stop.load(Ordering::Relaxed) {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            let (mode, sharpness, compare, allowed, src_w, src_h, cap_src_w, cap_src_h, integer_scale, stretch_fill, bottom_inset_px, target_rect, fps_limit, bg_throttle, app_focused, color) = {
                let s = state.lock().unwrap_or_else(|e| e.into_inner());
                (
                    s.mode, s.sharpness, s.compare, s.allowed, s.src_w, s.src_h,
                    s.cap_src_w, s.cap_src_h, s.integer_scale, s.stretch_fill, s.bottom_inset_px,
                    s.target_rect, s.fps_limit, s.bg_throttle, s.app_focused, s.color,
                )
            };
            let want = mode != GpuMode::Off && allowed;
            // v1.4.0（F-04）かける窓が変わったら作り直す（超解像の窓の持ち主も付け替える）
            // 相手の窓（分離ウィンドウ・PC 版）が閉じると、その窓に付けていた超解像の窓も Windows が消す。作り直して続ける
            if !windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(overlay)).as_bool() {
                frame_tap.mark_stopped();
                if let Some(mut p) = pipe.take() {
                    p.close();
                }
                shown = false;
                positioned = false;
                cur_target = main_hwnd_raw;
                OVERLAY_MAIN_HWND.store(cur_target, Ordering::Relaxed);
                overlay = make_overlay();
                if overlay.0.is_null() {
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            }
            let next_target = {
                let t = TARGET_HWND.load(Ordering::Relaxed);
                if t != 0 && windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(HWND(t as _))).as_bool() { t } else { main_hwnd_raw }
            };
            if next_target != cur_target {
                cur_target = next_target;
                frame_tap.mark_stopped();
                if shown {
                    let _ = ShowWindow(overlay, SW_HIDE);
                    shown = false;
                }
                positioned = false;
                if let Some(mut p) = pipe.take() {
                    p.close();
                }
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(overlay, windows::Win32::UI::WindowsAndMessaging::GWLP_HWNDPARENT, cur_target);
                OVERLAY_MAIN_HWND.store(cur_target, Ordering::Relaxed);
            }
            let main_hwnd = HWND(cur_target as _);

            if !want {
                frame_tap.mark_stopped();
                let r = if mode == GpuMode::Off { R_OFF } else { BLOCK_REASON.load(Ordering::Relaxed) };
                if last_idle_reason != Some(r) {
                    let (long, short) = reason_text(r);
                    set_status(format!("超解像: 停止中（理由: {long}）"));
                    set_pill(false, short);
                    last_idle_reason = Some(r);
                }
                if shown {
                    let _ = ShowWindow(overlay, SW_HIDE);
                    shown = false;
                }
                positioned = false;
                if let Some(mut p) = pipe.take() {
                    p.close();
                }
                init_retries = 0;
                std::thread::sleep(Duration::from_millis(150));
                continue;
            }

            let mut rc = RECT::default();
            if GetClientRect(main_hwnd, &mut rc).is_err() || rc.right <= 10 || rc.bottom <= 10 {
                frame_tap.mark_stopped();
                if last_idle_reason != Some(0xFE) {
                    set_status("超解像: 停止中（理由: 窓が最小化・非表示）".into());
                    set_pill(false, "最小化");
                    last_idle_reason = Some(0xFE);
                }
                if shown {
                    let _ = ShowWindow(overlay, SW_HIDE);
                    shown = false;
                }
                positioned = false;
                std::thread::sleep(Duration::from_millis(150));
                continue;
            }
            last_idle_reason = None;
            let mut pt = POINT { x: 0, y: 0 };
            let _ = ClientToScreen(main_hwnd, &mut pt);
            let (ov_x, ov_y, cw, ch, src_offset) = if let Some((rx, ry, rw, rh)) = target_rect {
                (pt.x + rx, pt.y + ry, rw.max(64), rh.max(64), (rx, ry))
            } else {
                let full_w = rc.right - rc.left;
                let full_h = (rc.bottom - rc.top - bottom_inset_px).max(64);
                (pt.x, pt.y, full_w, full_h, (0, 0))
            };
            let dest = if stretch_fill && !integer_scale {
                (0, 0, cw.max(1), ch.max(1))
            } else {
                calc_dest_rect(cw, ch, src_w, src_h, integer_scale)
            };

            OVERLAY_DEST_X.store(dest.0, Ordering::Relaxed);
            OVERLAY_DEST_Y.store(dest.1, Ordering::Relaxed);
            OVERLAY_DEST_W.store(dest.2, Ordering::Relaxed);
            OVERLAY_DEST_H.store(dest.3, Ordering::Relaxed);

            if !positioned || last_rect != (ov_x, ov_y, cw, ch) {
                let _ = SetWindowPos(overlay, None, ov_x, ov_y, cw, ch, SWP_NOACTIVATE | SWP_NOZORDER);
                positioned = true;
                last_rect = (ov_x, ov_y, cw, ch);
            }

            if pipe.is_none() {
                if failed_until.map(|t| Instant::now() < t).unwrap_or(false) {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                match GpuPipeline::new(main_hwnd, overlay, cw as u32, ch as u32, src_w, src_h) {
                    Ok(p) => {
                        pipe = Some(p);
                        init_retries = 0;
                    }
                    Err(e) => {
                        if init_retries < 10 {
                            init_retries += 1;
                            std::thread::sleep(Duration::from_millis(150));
                            continue;
                        }
                        init_retries = 0;
                        failed_until = Some(Instant::now() + Duration::from_secs(5));
                        set_status(format!("超解像: 停止中（理由: GPU の初期化に失敗 {e}）"));
                        set_pill(false, "GPU 失敗");
                        if let Some(cb) = OVERLAY_CB.get() {
                            cb(OverlayEvent::Error(format!("GPU アップスケーラーを開始できませんでした: {e}")));
                        }
                        let _ = ShowWindow(overlay, SW_HIDE);
                        shown = false;
                        positioned = false;
                        continue;
                    }
                }
            }

            let eff_fps = if !app_focused && bg_throttle {
                if fps_limit > 0 { fps_limit.min(15) } else { 15 }
            } else {
                fps_limit
            };
            if eff_fps > 0 && !capture_shot.load(Ordering::Relaxed) {
                let min_dt = Duration::from_secs_f64(1.0 / eff_fps as f64);
                let elapsed = last_render.elapsed();
                if elapsed < min_dt {
                    let rem = (min_dt - elapsed).min(Duration::from_millis(25));
                    sleep_precise(hi_timer, rem);
                    continue;
                }
            }

            let compare_split = (OVERLAY_COMPARE_POS_MILLI.load(Ordering::Relaxed) as f32) / 1000.0;
            if let Some(p) = pipe.as_mut() {
                match p.render_frame(
                    main_hwnd,
                    mode,
                    sharpness,
                    compare,
                    compare_split,
                    color,
                    src_w,
                    src_h,
                    src_offset,
                    cap_src_w,
                    cap_src_h,
                    cw as u32,
                    ch as u32,
                    dest,
                    &capture_shot,
                    &frame_tap,
                ) {
                    Ok(true) => {
                        last_render = Instant::now();
                        fps_n += 1;
                        worst_gap = worst_gap.max(prev_frame.elapsed());
                        prev_frame = Instant::now();
                        let mut fps_updated = false;
                        if fps_at.elapsed() >= Duration::from_secs(1) {
                            let secs = fps_at.elapsed().as_secs_f32();
                            let fps = (fps_n as f32 / secs).round() as u32;
                            OUT_FPS.store(fps, Ordering::Relaxed);
                            if let Some(us) = p.ts_take_avg() {
                                GPU_US.store(us, Ordering::Relaxed);
                            }
                            let us_now = GPU_US.load(Ordering::Relaxed);
                            let worst_ms = worst_gap.as_millis().min(10_000) as u32;
                            push_history(fps, us_now, worst_ms);
                            crate::features::perf_diag::update_gpu(us_now, fps.min(u16::MAX as u32) as u16, worst_ms);
                            worst_gap = Duration::ZERO;
                            fps_n = 0;
                            fps_at = Instant::now();
                            fps_updated = true;
                        }
                        let ui_key = (mode, src_w, src_h, dest.2, dest.3, (sharpness * 100.0) as u32, shown);
                        if fps_updated || ui_key != last_ui_key || crate::shader_chain::progress().is_some() {
                            last_ui_key = ui_key;
                            {
                                let ext = crate::shader_chain::active_name();
                                let label = match crate::shader_chain::progress() {
                                    Some((d, n)) => format!("{} ＋ 外部をコンパイル中 {d}/{n}", if crate::shader_chain::main_active() { ext.as_str() } else { pill_label(mode) }),
                                    None if ext.is_empty() => pill_label(mode).to_string(),
                                    None if crate::shader_chain::main_active() => ext,
                                    None => format!("{} ＋ {ext}", pill_label(mode)),
                                };
                                let label = match perf() {
                                    Some((ms, fps)) if GPU_US.load(Ordering::Relaxed) > 0 => format!("{label} · {fps}fps · {ms:.1}ms"),
                                    Some((_, fps)) => format!("{label} · {fps}fps"),
                                    None => label,
                                };
                                set_pill(true, &label);
                            }
                            set_status(format!(
                                "超解像: 稼働中 ({}×{} → {}×{} / {}{})",
                                src_w,
                                src_h,
                                dest.2,
                                dest.3,
                                {
                                    let ext = crate::shader_chain::active_name();
                                    if ext.is_empty() {
                                        mode_label(mode).to_string()
                                    } else if crate::shader_chain::main_active() {
                                        format!("外部 {ext}")
                                    } else {
                                        format!("{} ＋ 外部 {ext}", mode_label(mode))
                                    }
                                },
                                if mode != GpuMode::Cas && sharpness > 0.0 { format!(" + シャープ {:.0}%", sharpness * 100.0) } else { String::new() }
                            ));
                        }
                        // 初回フレーム描画・Present 完了後に初めて表示し、起動直後・復帰直後の黒フラッシュを防ぐ
                        if !shown {
                            let _ = SetWindowPos(
                                overlay,
                                None,
                                ov_x,
                                ov_y,
                                cw,
                                ch,
                                SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
                            );
                            shown = true;
                        }
                        continue;
                    }
                    Ok(false) => {
                        let ev = p.frame_event();
                        let handles = [ev];
                        let _ = MsgWaitForMultipleObjects(Some(&handles), false, 33, QS_ALLINPUT);
                    }
                    Err(e) => {
                        if is_device_lost(e.code()) {
                            // #23：GPU が戻るのを待って作り直す（エラーの知らせは出さない）
                            set_status("超解像: GPU が一度止まったので作り直しています".to_string());
                        } else if let Some(cb) = OVERLAY_CB.get() {
                            cb(OverlayEvent::Error(format!("GPU 描画エラー: {e}")));
                        }
                        p.close();
                        pipe = None;
                        frame_tap.mark_stopped();
                        if shown {
                            let _ = ShowWindow(overlay, SW_HIDE);
                            shown = false;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        }

        if let Some(mut p) = pipe.take() {
            p.close();
        }
        if let Some(h) = hi_timer {
            let _ = CloseHandle(h);
        }
        let _ = DestroyWindow(overlay);
        RoUninitialize();
    }
}

fn sleep_precise(timer: Option<HANDLE>, dur: Duration) {
    if let Some(h) = timer {
        let ticks = -((dur.as_nanos() / 100).max(1) as i64);
        unsafe {
            if SetWaitableTimer(h, &ticks, 0, None, None, false).is_ok() {
                let _ = WaitForSingleObject(h, 50);
                return;
            }
        }
    }
    std::thread::sleep(dur);
}

fn map_to_game_clamped(lparam: LPARAM) -> (f64, f64) {
    let x = (lparam.0 & 0xFFFF) as i16 as f64;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f64;
    let dx = OVERLAY_DEST_X.load(Ordering::Relaxed) as f64;
    let dy = OVERLAY_DEST_Y.load(Ordering::Relaxed) as f64;
    let dw = OVERLAY_DEST_W.load(Ordering::Relaxed).max(1) as f64;
    let dh = OVERLAY_DEST_H.load(Ordering::Relaxed).max(1) as f64;
    let sw = OVERLAY_SRC_W.load(Ordering::Relaxed).max(1) as f64;
    let sh = OVERLAY_SRC_H.load(Ordering::Relaxed).max(1) as f64;
    let zoom = (OVERLAY_CAP_ZOOM_MILLI.load(Ordering::Relaxed).clamp(250, 1000) as f64) / 1000.0;
    let ox = CROP_OX.load(Ordering::Relaxed) as f64;
    let oy = CROP_OY.load(Ordering::Relaxed) as f64;
    let gx = (ox + ((x - dx) * sw / dw).clamp(0.0, sw - 0.1)) * zoom;
    let gy = (oy + ((y - dy) * sh / dh).clamp(0.0, sh - 0.1)) * zoom;
    (gx, gy)
}

fn map_to_game(lparam: LPARAM) -> Option<(f64, f64)> {
    let x = (lparam.0 & 0xFFFF) as i16 as f64;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f64;
    let dx = OVERLAY_DEST_X.load(Ordering::Relaxed) as f64;
    let dy = OVERLAY_DEST_Y.load(Ordering::Relaxed) as f64;
    let dw = OVERLAY_DEST_W.load(Ordering::Relaxed).max(1) as f64;
    let dh = OVERLAY_DEST_H.load(Ordering::Relaxed).max(1) as f64;
    if x < dx || y < dy || x >= dx + dw || y >= dy + dh {
        return None;
    }
    Some(map_to_game_clamped(lparam))
}

fn current_cdp_modifiers() -> u32 {
    unsafe {
        let mut m = 0u32;
        if (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0 { m |= 1; }
        if (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 { m |= 2; }
        if (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 { m |= 8; }
        m
    }
}

fn update_split_from_x(x: f64) {
    let dx = OVERLAY_DEST_X.load(Ordering::Relaxed) as f64;
    let dw = OVERLAY_DEST_W.load(Ordering::Relaxed).max(1) as f64;
    let ratio = ((x - dx) / dw).clamp(0.05, 0.95);
    OVERLAY_COMPARE_POS_MILLI.store((ratio * 1000.0).round() as u32, Ordering::Relaxed);
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let send_mouse = |v: serde_json::Value| {
        if let Some(cb) = OVERLAY_CB.get() {
            cb(OverlayEvent::Mouse(v.to_string()));
        }
    };
    let send_key_cdp = |v: serde_json::Value| {
        if let Some(cb) = OVERLAY_CB.get() {
            cb(OverlayEvent::KeyCdp(v.to_string()));
        }
    };
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_CAPTURECHANGED => {
            OVERLAY_BUTTONS.store(0, Ordering::Relaxed);
            OVERLAY_DRAG_SPLIT.store(false, Ordering::Relaxed);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f64;
            if OVERLAY_DRAG_SPLIT.load(Ordering::Relaxed) {
                update_split_from_x(x);
                return LRESULT(0);
            }
            if let Some((gx, gy)) = map_to_game(lparam) {
                let btns = OVERLAY_BUTTONS.load(Ordering::Relaxed);
                send_mouse(json!({
                    "type": "mouseMoved", "x": gx, "y": gy, "buttons": btns,
                }));
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let main = HWND(OVERLAY_MAIN_HWND.load(Ordering::Relaxed) as _);
            let fg = GetForegroundWindow();
            if fg != main && !IsChild(main, fg).as_bool() {
                let _ = SetForegroundWindow(main);
            }
            if OVERLAY_COMPARE_ON.load(Ordering::Relaxed) {
                let x = (lparam.0 & 0xFFFF) as i16 as f64;
                let dx = OVERLAY_DEST_X.load(Ordering::Relaxed) as f64;
                let dw = OVERLAY_DEST_W.load(Ordering::Relaxed).max(1) as f64;
                let split_x = dx + dw * (OVERLAY_COMPARE_POS_MILLI.load(Ordering::Relaxed) as f64 / 1000.0);
                if (x - split_x).abs() <= 10.0 {
                    OVERLAY_DRAG_SPLIT.store(true, Ordering::Relaxed);
                    SetCapture(hwnd);
                    update_split_from_x(x);
                    return LRESULT(0);
                }
            }
            let prev = OVERLAY_BUTTONS.fetch_or(1, Ordering::Relaxed);
            if prev == 0 {
                SetCapture(hwnd);
            }
            if let Some((gx, gy)) = map_to_game(lparam) {
                send_mouse(json!({
                    "type": "mousePressed", "x": gx, "y": gy,
                    "button": "left", "buttons": 1, "clickCount": 1,
                }));
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            if let Some((gx, gy)) = map_to_game(lparam) {
                send_mouse(json!({
                    "type": "mousePressed", "x": gx, "y": gy,
                    "button": "left", "buttons": 1, "clickCount": 2,
                }));
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if OVERLAY_DRAG_SPLIT.swap(false, Ordering::Relaxed) {
                let _ = ReleaseCapture();
                return LRESULT(0);
            }
            let next = OVERLAY_BUTTONS.fetch_and(!1, Ordering::Relaxed) & !1;
            if next == 0 {
                let _ = ReleaseCapture();
            }
            let (gx, gy) = map_to_game_clamped(lparam);
            send_mouse(json!({
                "type": "mouseReleased", "x": gx, "y": gy,
                "button": "left", "buttons": next, "clickCount": 1,
            }));
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let prev = OVERLAY_BUTTONS.fetch_or(2, Ordering::Relaxed);
            if prev == 0 {
                SetCapture(hwnd);
            }
            if let Some((gx, gy)) = map_to_game(lparam) {
                send_mouse(json!({
                    "type": "mousePressed", "x": gx, "y": gy,
                    "button": "right", "buttons": 2, "clickCount": 1,
                }));
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let next = OVERLAY_BUTTONS.fetch_and(!2, Ordering::Relaxed) & !2;
            if next == 0 {
                let _ = ReleaseCapture();
            }
            let (gx, gy) = map_to_game_clamped(lparam);
            send_mouse(json!({
                "type": "mouseReleased", "x": gx, "y": gy,
                "button": "right", "buttons": next, "clickCount": 1,
            }));
            LRESULT(0)
        }
        WM_MBUTTONDOWN => {
            let prev = OVERLAY_BUTTONS.fetch_or(4, Ordering::Relaxed);
            if prev == 0 {
                SetCapture(hwnd);
            }
            if let Some((gx, gy)) = map_to_game(lparam) {
                send_mouse(json!({
                    "type": "mousePressed", "x": gx, "y": gy,
                    "button": "middle", "buttons": 4, "clickCount": 1,
                }));
            }
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            let next = OVERLAY_BUTTONS.fetch_and(!4, Ordering::Relaxed) & !4;
            if next == 0 {
                let _ = ReleaseCapture();
            }
            let (gx, gy) = map_to_game_clamped(lparam);
            send_mouse(json!({
                "type": "mouseReleased", "x": gx, "y": gy,
                "button": "middle", "buttons": next, "clickCount": 1,
            }));
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f64;
            let zoom = (OVERLAY_CAP_ZOOM_MILLI.load(Ordering::Relaxed).clamp(250, 1000) as f64) / 1000.0;
            let cx = OVERLAY_SRC_W.load(Ordering::Relaxed) as f64 * 0.5 * zoom;
            let cy = OVERLAY_SRC_H.load(Ordering::Relaxed) as f64 * 0.5 * zoom;
            send_mouse(json!({
                "type": "mouseWheel", "x": cx, "y": cy, "deltaX": 0.0, "deltaY": -delta,
            }));
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u32;
            let disabled = OVERLAY_DISABLED_FKEYS.load(Ordering::Relaxed);
            let alt_down = (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
            if (0x70..=0x7B).contains(&vk) && (disabled & (1 << (vk - 0x70))) == 0 && !(vk == 0x73 && alt_down) {
                if let Some(cb) = OVERLAY_CB.get() {
                    cb(OverlayEvent::Key(vk));
                }
                return LRESULT(0);
            }
            send_key_cdp(json!({
                "type": "rawKeyDown",
                "windowsVirtualKeyCode": vk,
                "nativeVirtualKeyCode": vk,
                "modifiers": current_cdp_modifiers(),
            }));
            LRESULT(0)
        }
        WM_KEYUP | WM_SYSKEYUP => {
            let vk = wparam.0 as u32;
            send_key_cdp(json!({
                "type": "keyUp",
                "windowsVirtualKeyCode": vk,
                "nativeVirtualKeyCode": vk,
                "modifiers": current_cdp_modifiers(),
            }));
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                if !ch.is_control() || ch == '\r' || ch == '\t' {
                    send_key_cdp(json!({
                        "type": "char",
                        "text": ch.to_string(),
                        "modifiers": current_cdp_modifiers(),
                    }));
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// DXGI で専用 VRAM が最大のハードウェア GPU（名称, VRAM MB）を検出する（失敗・WARP のみの場合は None）
pub fn detect_primary_gpu() -> Option<(String, u64)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut best: Option<(String, u64)> = None;
        let mut idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(idx) {
            idx += 1;
            let Ok(desc) = adapter.GetDesc1() else { continue };
            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            let vram_mb = (desc.DedicatedVideoMemory as u64) / (1024 * 1024);
            if vram_mb == 0 {
                continue;
            }
            let len = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..len]).trim().to_string();
            if best.as_ref().map(|(_, bv)| vram_mb > *bv).unwrap_or(true) {
                best = Some((name, vram_mb));
            }
        }
        best
    }
}

/// DXGI でプライマリハードウェア GPU の現在 VRAM 使用量・予算 (used_mb, budget_mb) を取得する
pub fn query_vram_usage_mb() -> Option<(u64, u64)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut best: Option<(u64, u64, u64)> = None;
        let mut idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(idx) {
            idx += 1;
            let Ok(desc) = adapter.GetDesc1() else { continue };
            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            let ded_mb = (desc.DedicatedVideoMemory as u64) / (1024 * 1024);
            if ded_mb == 0 {
                continue;
            }
            let Ok(a3) = adapter.cast::<IDXGIAdapter3>() else { continue };
            let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            if a3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info).is_ok() {
                let used = info.CurrentUsage / (1024 * 1024);
                let budget = info.Budget / (1024 * 1024);
                if best.map(|(d, _, _)| ded_mb > d).unwrap_or(true) {
                    best = Some((ded_mb, used, budget));
                }
            }
        }
        best.map(|(_, u, b)| (u, b))
    }
}

/// 検出した専用 VRAM (MB) の半分を GPU 合成/デコード/Canvas 用予算として算出し、512〜8192 MB にクランプする
pub fn compute_vram_budget_mb(vram_mb: u64) -> u64 {
    if vram_mb == 0 {
        2048
    } else {
        (vram_mb / 2).clamp(512, 8192)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_lost_codes() {
        use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET};
        assert!(is_device_lost(DXGI_ERROR_DEVICE_REMOVED));
        assert!(is_device_lost(DXGI_ERROR_DEVICE_RESET));
        assert!(!is_device_lost(windows::core::HRESULT(0)));
        assert!(!is_device_lost(windows::core::HRESULT(0x087A0001)));
    }

    #[test]
    fn vram_usage_query_does_not_panic() {
        if let Some((used, budget)) = query_vram_usage_mb() {
            assert!(budget > 0);
            assert!(used <= budget.saturating_mul(4).max(1024));
        }
    }

    #[test]
    fn vram_budget_scales_with_dedicated_vram() {
        assert_eq!(compute_vram_budget_mb(0), 2048);
        assert_eq!(compute_vram_budget_mb(512), 512);
        assert_eq!(compute_vram_budget_mb(4096), 2048);
        assert_eq!(compute_vram_budget_mb(8192), 4096);
        assert_eq!(compute_vram_budget_mb(12288), 6144);
        assert_eq!(compute_vram_budget_mb(24576), 8192);
    }

    #[test]
    fn hlsl_shaders_compile() {
        unsafe {
            assert!(!compile_shader(b"VSMain\0", b"vs_5_0\0").expect("VSMain").is_empty());
            assert!(!compile_shader(b"PSPre\0", b"ps_5_0\0").expect("PSPre").is_empty());
            assert!(!compile_shader(b"PSUp2x\0", b"ps_5_0\0").expect("PSUp2x").is_empty());
            assert!(!compile_shader(b"PSFinish\0", b"ps_5_0\0").expect("PSFinish").is_empty());
            let cnn_src = anime4k_cnn_hlsl();
            for entry in [
                b"PSCnn0\0".as_slice(), b"PSCnn1\0", b"PSCnn2\0", b"PSCnn3\0",
                b"PSCnn4\0", b"PSCnn5\0", b"PSCnn6\0", b"PSCnnLast\0", b"PSCnnD2S\0",
            ] {
                assert!(!compile_shader_src(&cnn_src, entry, b"ps_5_0\0").expect("CNN").is_empty());
            }
        }
    }

    #[test]
    fn dest_rect_preserves_multi_game_aspects() {
        // アイギス 960x640 (3:2) on FHD -> 1620x1080
        assert_eq!(calc_dest_rect(1920, 1080, 960, 640, false), (150, 0, 1620, 1080));
        // 城プロ / モン娘TD 1280x720 (16:9) on FHD -> 1920x1080
        assert_eq!(calc_dest_rect(1920, 1080, 1280, 720, false), (0, 0, 1920, 1080));
        // 艦これ 1200x720 (5:3) on FHD -> 1800x1080
        assert_eq!(calc_dest_rect(1920, 1080, 1200, 720, false), (60, 0, 1800, 1080));
    }

    #[test]
    fn overlay_mouse_mapping_respects_dynamic_src_and_zoom() {
        OVERLAY_SRC_W.store(1280, Ordering::Relaxed);
        OVERLAY_SRC_H.store(720, Ordering::Relaxed);
        OVERLAY_DEST_X.store(0, Ordering::Relaxed);
        OVERLAY_DEST_Y.store(0, Ordering::Relaxed);
        OVERLAY_DEST_W.store(1920, Ordering::Relaxed);
        OVERLAY_DEST_H.store(1080, Ordering::Relaxed);
        OVERLAY_CAP_ZOOM_MILLI.store(1000, Ordering::Relaxed);
        let center_lp = LPARAM(((540i32 & 0xFFFF) << 16 | (960i32 & 0xFFFF)) as isize);
        let (x, y) = map_to_game(center_lp).unwrap();
        assert!((x - 640.0).abs() < 0.5 && (y - 360.0).abs() < 0.5);
    }

    #[test]
    fn gpu_cnn_renders_1280x720_on_real_d3d11_hardware() {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
            D3D11_SUBRESOURCE_DATA, D3D11_USAGE_STAGING,
        };
        unsafe {
            let mut device = None;
            let mut ctx = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
            .expect("D3D11CreateDevice");
            let device = device.unwrap();
            let ctx = ctx.unwrap();

            let sw = 1280u32;
            let sh = 720u32;
            let mut bgra = vec![0u8; (sw * sh * 4) as usize];
            for y in 0..sh {
                for x in 0..sw {
                    let di = ((y * sw + x) as usize) * 4;
                    let lx = if x < sw / 2 { x } else { sw - 1 - x } as i32;
                    let line = ((lx + y as i32) % 64) < 3;
                    let (r, g, b) = if line { (25u8, 20u8, 35u8) } else { (210u8, 175u8, 220u8) };
                    bgra[di] = b;
                    bgra[di + 1] = g;
                    bgra[di + 2] = r;
                    bgra[di + 3] = 255;
                }
            }

            let in_desc = D3D11_TEXTURE2D_DESC {
                Width: sw,
                Height: sh,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: bgra.as_ptr() as *const c_void,
                SysMemPitch: sw * 4,
                SysMemSlicePitch: 0,
            };
            let mut in_tex = None;
            device.CreateTexture2D(&in_desc, Some(&init), Some(&mut in_tex)).expect("in_tex");
            let in_tex = in_tex.unwrap();
            let mut in_srv = None;
            device.CreateShaderResourceView(&in_tex, None, Some(&mut in_srv)).expect("in_srv");

            let vs_bc = compile_shader(b"VSMain\0", b"vs_5_0\0").unwrap();
            let pre_bc = compile_shader(b"PSPre\0", b"ps_5_0\0").unwrap();
            let fin_bc = compile_shader(b"PSFinish\0", b"ps_5_0\0").unwrap();
            let mut vs = None;
            let mut ps_pre = None;
            let mut ps_fin = None;
            device.CreateVertexShader(&vs_bc, None, Some(&mut vs)).unwrap();
            device.CreatePixelShader(&pre_bc, None, Some(&mut ps_pre)).unwrap();
            device.CreatePixelShader(&fin_bc, None, Some(&mut ps_fin)).unwrap();

            let src_rt = create_rt(&device, sw, sh, DXGI_FORMAT_B8G8R8A8_UNORM).unwrap();
            let up2x_rt = create_rt(&device, sw * 2, sh * 2, DXGI_FORMAT_B8G8R8A8_UNORM).unwrap();
            let out_w = 1920u32;
            let out_h = 1080u32;
            let out_rt = create_rt(&device, out_w, out_h, DXGI_FORMAT_B8G8R8A8_UNORM).unwrap();
            let cnn = CnnPipeline::new(&device, sw, sh).expect("CnnPipeline::new");

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<ShaderParams>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let mut cb = None;
            device.CreateBuffer(&cb_desc, None, Some(&mut cb)).unwrap();
            let cb = cb.unwrap();

            let sam_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&sam_desc, Some(&mut sampler)).unwrap();

            let params = ShaderParams {
                src_rect: [0.0, 0.0, 1.0, 1.0],
                dest_rect: [0.0, 0.0, out_w as f32, out_h as f32],
                opts: [0.65, GpuMode::Anime4kCnn.id(), 1.0, out_h as f32 / sh as f32],
                dims: [1.0 / sw as f32, 1.0 / sh as f32, 1.0 / out_w as f32, 1.0 / out_h as f32],
                color: [0.0; 4],
                extra: [0.5, 0.0, 0.0, 0.0],
            };
            ctx.UpdateSubresource(&cb, 0, None, &params as *const _ as *const c_void, 0, 0);

            let set_vp = |w: u32, h: u32| {
                ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    TopLeftX: 0.0, TopLeftY: 0.0, Width: w as f32, Height: h as f32, MinDepth: 0.0, MaxDepth: 1.0,
                }]));
            };
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&vs.unwrap(), None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(cb)]));
            ctx.PSSetSamplers(0, Some(&[sampler]));

            set_vp(sw, sh);
            ctx.OMSetRenderTargets(Some(&[Some(src_rt.rtv.clone())]), None);
            ctx.PSSetShader(&ps_pre.unwrap(), None);
            ctx.PSSetShaderResources(0, Some(&[in_srv.clone()]));
            ctx.Draw(3, 0);

            let nulls7: [Option<ID3D11ShaderResourceView>; 7] = [None, None, None, None, None, None, None];
            for i in 0..7 {
                ctx.PSSetShaderResources(0, Some(&[None]));
                ctx.OMSetRenderTargets(Some(&[Some(cnn.convs[i].rtv.clone())]), None);
                ctx.PSSetShader(&cnn.ps_convs[i], None);
                let prev = if i == 0 { src_rt.srv.clone() } else { cnn.convs[i - 1].srv.clone() };
                ctx.PSSetShaderResources(0, Some(&[Some(prev)]));
                ctx.Draw(3, 0);
            }
            ctx.PSSetShaderResources(0, Some(&nulls7));
            ctx.OMSetRenderTargets(Some(&[Some(cnn.last_rt.rtv.clone())]), None);
            ctx.PSSetShader(&cnn.ps_last, None);
            let srvs7 = [
                Some(cnn.convs[0].srv.clone()), Some(cnn.convs[1].srv.clone()),
                Some(cnn.convs[2].srv.clone()), Some(cnn.convs[3].srv.clone()),
                Some(cnn.convs[4].srv.clone()), Some(cnn.convs[5].srv.clone()),
                Some(cnn.convs[6].srv.clone()),
            ];
            ctx.PSSetShaderResources(0, Some(&srvs7));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&nulls7));

            set_vp(sw * 2, sh * 2);
            ctx.OMSetRenderTargets(Some(&[Some(up2x_rt.rtv.clone())]), None);
            ctx.PSSetShader(&cnn.ps_d2s, None);
            ctx.PSSetShaderResources(0, Some(&[Some(src_rt.srv.clone()), Some(cnn.last_rt.srv.clone())]));
            ctx.Draw(3, 0);

            set_vp(out_w, out_h);
            ctx.PSSetShaderResources(0, Some(&[None, None]));
            ctx.OMSetRenderTargets(Some(&[Some(out_rt.rtv.clone())]), None);
            ctx.PSSetShader(&ps_fin.unwrap(), None);
            ctx.PSSetShaderResources(0, Some(&[Some(up2x_rt.srv.clone()), in_srv]));
            ctx.Draw(3, 0);
            ctx.OMSetRenderTargets(None, None);

            let st_desc = D3D11_TEXTURE2D_DESC {
                Width: out_w,
                Height: out_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            };
            let mut st_tex = None;
            device.CreateTexture2D(&st_desc, None, Some(&mut st_tex)).unwrap();
            let st_tex = st_tex.unwrap();
            ctx.CopyResource(&st_tex, &out_rt._tex);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&st_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).unwrap();
            let pitch = mapped.RowPitch as usize;
            let raw = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * out_h as usize);
            let mid = &raw[540 * pitch + 960 * 4..540 * pitch + 960 * 4 + 3];
            assert!(mid[0] > 240 && mid[1] > 180, "split line color: {:?}", mid);
            let mut avg = [[0u64; 3]; 2];
            let mut cnt = [0u64; 2];
            for y in (100..980).step_by(4) {
                for x in (100..900).step_by(4) {
                    let p = &raw[y * pitch + x * 4..];
                    avg[0][0] += p[0] as u64; avg[0][1] += p[1] as u64; avg[0][2] += p[2] as u64;
                    cnt[0] += 1;
                }
                for x in (1020..1820).step_by(4) {
                    let p = &raw[y * pitch + x * 4..];
                    avg[1][0] += p[0] as u64; avg[1][1] += p[1] as u64; avg[1][2] += p[2] as u64;
                    cnt[1] += 1;
                }
            }
            for (c, (a0, a1)) in avg[0].iter().zip(avg[1].iter()).enumerate() {
                let l = (a0 / cnt[0]) as i64;
                let r = (a1 / cnt[1]) as i64;
                assert!((l - r).abs() <= 12, "color drift channel {c}: left={l}, right={r}");
            }
            ctx.Unmap(&st_tex, 0);
        }
    }
}
