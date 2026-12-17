//! 分離ウィンドウ（タブ付きの独立ウィンドウ）の生成。
//!
//! タブは各ゲームページ下部のキーバーに出す「ゲームのチップ」をそのまま使う（別の WebView を足さないので
//! メモリが増えない）。チップをドラッグすると別の窓へ移し、`↙ マルチへ戻す` で全体管理ビューへ戻す。

use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event_loop::EventLoopWindowTarget;
use tao::platform::windows::WindowExtWindows;
use tao::window::{Window, WindowBuilder};

use crate::session::UserEvent;

pub struct NewWindowSpec {
    pub title: String,
    /// 物理ピクセルのスクリーン座標（左上）
    pub pos: Option<(i32, i32)>,
    /// 論理ピクセルのクライアントサイズ
    pub size: (u32, u32),
    pub always_on_top: bool,
}

pub fn create(elwt: &EventLoopWindowTarget<UserEvent>, spec: &NewWindowSpec) -> Option<(Window, isize)> {
    let mut b = WindowBuilder::new()
        .with_title(&spec.title)
        .with_inner_size(LogicalSize::new(spec.size.0.clamp(480, 3840) as f64, spec.size.1.clamp(320, 2160) as f64))
        .with_always_on_top(spec.always_on_top);
    if let Some((x, y)) = spec.pos {
        let mut sx = 0u32;
        let mut sy = 0u32;
        unsafe {
            let mon = windows::Win32::Graphics::Gdi::MonitorFromPoint(
                windows::Win32::Foundation::POINT { x, y },
                windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST,
            );
            let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(
                mon,
                windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI,
                &mut sx,
                &mut sy,
            );
        }
        let scale = if sx == 0 { 1.0 } else { (sx as f64 / 96.0).max(0.5) };
        let pw = ((spec.size.0 as f64) * scale).round() as i32;
        let ph = ((spec.size.1 as f64) * scale).round() as i32;
        if crate::winutil::is_pos_on_screen(x, y, pw, ph) {
            b = b.with_position(PhysicalPosition::new(x, y));
        }
    }
    let w = b.build(elwt).ok()?;
    let hwnd = w.hwnd();
    crate::winutil::prepare_parent_window(hwnd);
    Some((w, hwnd))
}
