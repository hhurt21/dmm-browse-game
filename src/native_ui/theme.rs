//! ダークテーマの色（設計書 3.4）。背景 #14171D は白フラッシュ防止のためウィンドウクラスの背景にも使う。

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba(pub f32, pub f32, pub f32, pub f32);

pub const fn hex(c: u32) -> Rgba {
    Rgba(((c >> 16) & 0xff) as f32 / 255.0, ((c >> 8) & 0xff) as f32 / 255.0, (c & 0xff) as f32 / 255.0, 1.0)
}

pub const fn hexa(c: u32, a: f32) -> Rgba {
    let h = hex(c);
    Rgba(h.0, h.1, h.2, a)
}

pub const BG: Rgba = hex(0x14171D);
pub const PANEL: Rgba = hex(0x1C212B);
/// 指しているカード・行の背景
pub const PANEL_HOVER: Rgba = hex(0x242B38);
pub const BORDER: Rgba = hex(0x2D3545);
pub const TEXT: Rgba = hex(0xEEF2F7);
pub const SUB: Rgba = hex(0x9AA5B8);
pub const ACCENT: Rgba = hex(0x3B82F6);
pub const OK: Rgba = hex(0x22C55E);
pub const WARN: Rgba = hex(0xF59E0B);
pub const BTN: Rgba = hex(0x283142);
pub const BTN_HOVER: Rgba = hex(0x34405A);
pub const ON: Rgba = hex(0x1E5FD6);
pub const GREEN_BG: Rgba = hex(0x17573A);
pub const DANGER_BG: Rgba = hex(0x6B2229);
pub const WARN_BG: Rgba = hex(0x3A2F14);
pub const CHIP_ON: Rgba = hex(0x16543A);

/// ウィンドウクラスの背景（GDI の COLORREF: 0x00BBGGRR）
pub const BG_COLORREF: u32 = 0x001D1714;
/// 同じ背景色を tao の親ウィンドウ（with_background_color）用に RGBA で。起動直後や WebView の作り直し中に白く光らないようにする
pub const BG_RGBA8: (u8, u8, u8, u8) = (0x14, 0x17, 0x1D, 255);
/// EDIT（日本語入力）用の背景と文字色
pub const EDIT_BG_COLORREF: u32 = 0x00342A23;
pub const EDIT_TEXT_COLORREF: u32 = 0x00F7F2EE;

/// 文字の大きさ（DIP）
pub const FS_SMALL: f32 = 11.5;
pub const FS: f32 = 13.0;
pub const FS_MID: f32 = 14.5;
pub const FS_BIG: f32 = 18.0;
pub const FONT: &str = "Yu Gothic UI";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bg_rgba8_matches_bg_and_colorref() {
        let (r, g, b, a) = BG_RGBA8;
        assert_eq!(BG_COLORREF, ((b as u32) << 16) | ((g as u32) << 8) | r as u32);
        assert_eq!(hex(((r as u32) << 16) | ((g as u32) << 8) | b as u32), BG);
        assert_eq!(a, 255);
    }
}
