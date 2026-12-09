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
        if crate::winutil::is_pos_on_screen(x, y, spec.size.0 as i32, spec.size.1 as i32) {
            b = b.with_position(PhysicalPosition::new(x, y));
        }
    }
    let w = b.build(elwt).ok()?;
    let hwnd = w.hwnd();
    crate::winutil::prepare_parent_window(hwnd);
    Some((w, hwnd))
}
