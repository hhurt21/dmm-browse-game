//! Windows 固有の便利機能：
//! - アプリ単位の音量制御（Core Audio / ISimpleAudioVolume）
//! - スクショのクリップボードコピー（CF_DIB）
//! - タスクトレイ格納（Shell_NotifyIconW + 右クリックメニュー）
//! - 画面範囲チェック・キャッシュ容量計測・次回起動時キャッシュ削除・ログ集計・フォルダを開く

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, GlobalFree, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, ValidateRect, BITMAPINFOHEADER, BI_RGB, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Media::Audio::{
    eMultimedia, eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    ISimpleAudioVolume, MMDeviceEnumerator,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyState, VK_MENU};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, IShellLinkW, SHGetKnownFolderPath, ShellLink, Shell_NotifyIconW,
    KNOWN_FOLDER_FLAG, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, IsChild, IsWindow, LoadIconW, LoadImageW, PostMessageW, PostQuitMessage,
    RegisterClassW, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, TrackPopupMenu, TranslateMessage, GWL_EXSTYLE, GWL_STYLE, HICON, HWND_BOTTOM,
    HWND_MESSAGE, HWND_TOP, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTSIZE, LWA_ALPHA, MF_STRING, MSG,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_HIDEWINDOW,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_RESTORE, SW_SHOW, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    WINDOW_EX_STYLE, WM_APP, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP,
    WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};
use wry::raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, Win32WindowHandle, WindowHandle, WindowsDisplayHandle,
};

const CF_DIB: u32 = 8;

/// 各 WebView（ランチャーおよび各ゲームセッション）を独立して収容する専用の子 HWND。
/// これにより特定ゲームを停止（Drop）しても親ウィンドウや他ゲームの WebView サブクラスを一切巻き込まず、
/// Z オーダーと表示/非表示もネイティブ Win32 で瞬時に切り替えられる。
pub struct ChildHost(pub isize);

impl ChildHost {
    pub fn new(parent_hwnd: isize, w: u32, h: u32) -> Self {
        unsafe {
            let hinst = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                PCWSTR::null(),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                w.max(1) as i32,
                h.max(1) as i32,
                Some(HWND(parent_hwnd as *mut _)),
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap_or_default();
            ChildHost(hwnd.0 as isize)
        }
    }

    pub fn show_active(&self, w: u32, h: u32) {
        if self.0 == 0 {
            return;
        }
        unsafe {
            let _ = SetWindowPos(
                HWND(self.0 as *mut _),
                Some(HWND_TOP),
                0,
                0,
                w.max(1) as i32,
                h.max(1) as i32,
                SWP_SHOWWINDOW,
            );
        }
    }

    /// 全体管理ビュー（Multi-View）用に指定矩形・Zオーダーで表示する
    pub fn set_rect(&self, x: i32, y: i32, w: u32, h: u32, top: bool) {
        if self.0 == 0 {
            return;
        }
        unsafe {
            let _ = SetWindowPos(
                HWND(self.0 as *mut _),
                Some(if top { HWND_TOP } else { HWND_BOTTOM }),
                x,
                y,
                w.max(1) as i32,
                h.max(1) as i32,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
        }
    }

    /// ゲーム内部のビューポート寸法を変えずに画面外へ退避・非表示にする（Unity WebGL 等の不要な resize 発火を防止）
    pub fn park_hidden(&self, w: u32, h: u32) {
        if self.0 == 0 {
            return;
        }
        unsafe {
            let _ = SetWindowPos(
                HWND(self.0 as *mut _),
                Some(HWND_BOTTOM),
                -32000,
                -32000,
                w.max(1) as i32,
                h.max(1) as i32,
                SWP_HIDEWINDOW | SWP_NOACTIVATE,
            );
        }
    }
}

impl HasWindowHandle for ChildHost {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let nz = std::num::NonZeroIsize::new(self.0).ok_or(HandleError::Unavailable)?;
        let h = Win32WindowHandle::new(nz);
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(h)) })
    }
}

impl HasDisplayHandle for ChildHost {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(unsafe { DisplayHandle::borrow_raw(RawDisplayHandle::Windows(WindowsDisplayHandle::new())) })
    }
}

impl Drop for ChildHost {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ = DestroyWindow(HWND(self.0 as *mut _));
            }
        }
    }
}

pub fn prepare_parent_window(hwnd: isize) {
    unsafe {
        let h = HWND(hwnd as *mut _);
        let style = GetWindowLongPtrW(h, GWL_STYLE);
        let _ = SetWindowLongPtrW(h, GWL_STYLE, style | (WS_CLIPCHILDREN.0 as isize));
    }
}

pub fn validate_hwnd(hwnd: isize) {
    unsafe {
        let _ = ValidateRect(Some(HWND(hwnd as *mut _)), None);
    }
}

/// ウィンドウの不透明度（30〜100%）とクリック透過（WS_EX_TRANSPARENT）をネイティブ Win32 で適用する
pub fn apply_window_opacity_and_passthrough(hwnd: isize, opacity_pct: u8, click_through: bool) {
    if hwnd == 0 {
        return;
    }
    let pct = opacity_pct.clamp(30, 100);
    unsafe {
        let h = HWND(hwnd as *mut _);
        let mut ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        if pct < 100 || click_through {
            ex |= WS_EX_LAYERED.0;
            if click_through {
                ex |= WS_EX_TRANSPARENT.0;
            } else {
                ex &= !WS_EX_TRANSPARENT.0;
            }
            let _ = SetWindowLongPtrW(h, GWL_EXSTYLE, ex as isize);
            let alpha = (((pct as u16) * 255) / 100).clamp(76, 255) as u8;
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), alpha, LWA_ALPHA);
        } else {
            ex &= !(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0);
            let _ = SetWindowLongPtrW(h, GWL_EXSTYLE, ex as isize);
        }
    }
}

/// 分離ウィンドウ（window_detach）の最上位 HWND 一覧。キー監視スレッドが前面判定に使う
pub static DETACHED_TOPS: std::sync::Mutex<Vec<isize>> = std::sync::Mutex::new(Vec::new());
/// ネイティブ UI の所有ウィンドウ（F9・F1・ミキサー・個別設定）。前面ならメインウィンドウと同じ扱い
pub static NATIVE_TOPS: std::sync::Mutex<Vec<isize>> = std::sync::Mutex::new(Vec::new());

/// v1.1.1 終了時：分離ウィンドウ・設定などの別窓を先に全部隠す（閉じた瞬間に消えたように見せる）
pub fn hide_all_tops() {
    let mut list: Vec<isize> = NATIVE_TOPS.lock().map(|g| g.clone()).unwrap_or_default();
    list.extend(DETACHED_TOPS.lock().map(|g| g.clone()).unwrap_or_default());
    for h in list {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindowAsync(HWND(h as *mut _), windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
        }
    }
}

// ---- v1.1.1 落ちたときの記録 ----
// 落ちた瞬間はヒープが壊れていることがある（c0000374 など）ので、記録の中ではメモリを確保しない：
// 書き出し先のパスは先に作っておき、文字はスタックの配列に組み立てて kernel32 を直接呼ぶ。

#[repr(C)]
struct ExcRecord {
    code: u32,
    flags: u32,
    next: *const ExcRecord,
    address: *const std::ffi::c_void,
}

#[repr(C)]
struct ExcPointers {
    record: *const ExcRecord,
    _context: *const std::ffi::c_void,
}

#[link(name = "kernel32")]
extern "system" {
    fn SetUnhandledExceptionFilter(f: Option<unsafe extern "system" fn(*const ExcPointers) -> i32>) -> *const std::ffi::c_void;
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: *const std::ffi::c_void, disp: u32, flags: u32, tmpl: isize) -> isize;
    fn WriteFile(h: isize, buf: *const u8, n: u32, written: *mut u32, ov: *const std::ffi::c_void) -> i32;
    fn SetFilePointer(h: isize, lo: i32, hi: *mut i32, method: u32) -> u32;
    #[link_name = "CloseHandle"]
    fn CloseHandleRaw(h: isize) -> i32;
    #[link_name = "GetModuleHandleW"]
    fn GetModuleHandleRaw(name: *const u16) -> isize;
}

static CRASH_PATH: std::sync::OnceLock<Vec<u16>> = std::sync::OnceLock::new();

/// logs\crash.log に「例外コード・番地（exe からのずれ）・版」を 1 行足す仕組みを入れる
pub fn install_crash_log(log_dir: &Path) {
    let _ = std::fs::create_dir_all(log_dir);
    use std::os::windows::ffi::OsStrExt;
    let p: Vec<u16> = log_dir.join("crash.log").as_os_str().encode_wide().chain(Some(0)).collect();
    if CRASH_PATH.set(p).is_ok() {
        unsafe {
            SetUnhandledExceptionFilter(Some(crash_filter));
        }
    }
}

fn put_hex(buf: &mut [u8], at: &mut usize, v: u64, digits: usize) {
    for i in (0..digits).rev() {
        let d = ((v >> (i * 4)) & 0xF) as u8;
        if *at < buf.len() {
            buf[*at] = if d < 10 { b'0' + d } else { b'A' + d - 10 };
            *at += 1;
        }
    }
}

fn put_str(buf: &mut [u8], at: &mut usize, s: &[u8]) {
    for b in s {
        if *at < buf.len() {
            buf[*at] = *b;
            *at += 1;
        }
    }
}

unsafe extern "system" fn crash_filter(info: *const ExcPointers) -> i32 {
    let Some(path) = CRASH_PATH.get() else { return 0 };
    let (code, addr) = if info.is_null() || (*info).record.is_null() {
        (0u32, 0usize)
    } else {
        ((*(*info).record).code, (*(*info).record).address as usize)
    };
    let base = GetModuleHandleRaw(std::ptr::null()) as usize;
    let mut buf = [0u8; 160];
    let mut n = 0;
    put_str(&mut buf, &mut n, b"crash v");
    put_str(&mut buf, &mut n, env!("CARGO_PKG_VERSION").as_bytes());
    put_str(&mut buf, &mut n, b" code=0x");
    put_hex(&mut buf, &mut n, code as u64, 8);
    put_str(&mut buf, &mut n, b" addr=0x");
    put_hex(&mut buf, &mut n, addr as u64, 16);
    if addr >= base && addr - base < 0x1000_0000 {
        put_str(&mut buf, &mut n, b" exe+0x");
        put_hex(&mut buf, &mut n, (addr - base) as u64, 8);
    }
    put_str(&mut buf, &mut n, b"\r\n");
    // GENERIC_WRITE・共有読み・OPEN_ALWAYS
    let h = CreateFileW(path.as_ptr(), 0x4000_0000, 1, std::ptr::null(), 4, 0x80, 0);
    if h != -1 && h != 0 {
        SetFilePointer(h, 0, std::ptr::null_mut(), 2);
        let mut w = 0u32;
        WriteFile(h, buf.as_ptr(), n as u32, &mut w, std::ptr::null());
        CloseHandleRaw(h);
    }
    // 0 = EXCEPTION_CONTINUE_SEARCH（Windows の既定の処理・WER へ渡す）
    0
}

/// v1.1.1 終了の打ち切り：後片付け（WebView2 の解放など）が長引いても ms 後に終わらせる
pub fn exit_after(ms: u64) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(ms));
        std::process::exit(0);
    });
}
/// いま前面にある分離ウィンドウの HWND（メインウィンドウが前面なら 0）
pub static FG_DETACHED: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

#[derive(Clone, Copy, Default)]
pub struct KeyPoll {
    pub fkeys: u16,
    pub shift_f5: bool,
    pub ctrl_f10: bool,
    pub shift_f10: bool,
    pub alt_f10: bool,
    pub ctrl_shift_f10: bool,
    pub ctrl_tab: bool,
    pub ctrl_shift_tab: bool,
    pub ctrl_m: bool,
    pub ctrl_shift_m: bool,
    pub ctrl_k: bool,
    pub ctrl_shift_l: bool,
    /// v1.5.0（A-05）Ctrl+Shift+X：誤爆防止ロック
    pub ctrl_shift_x: bool,
    /// v1.6.0（⑦）Ctrl+Shift+J：しおり
    pub ctrl_shift_j: bool,
    /// #60 Alt+Q：直前のゲームへ
    pub recent_game: bool,
    pub next_still: bool,
    pub summon: bool,
    /// v1.6.0（⑨）Alt だけを押している（ルーペ）
    pub alt_only: bool,
    pub alt_left: bool,
    pub alt_right: bool,
    /// bit 0..8 = Alt+1 .. Alt+9
    pub alt_digits: u16,
}

/// このウィンドウ（または内部の WebView 子ウィンドウ）が前面にあるとき、押下中の F1〜F12 と切替ホットキーを返す。
/// 非フォアグラウンド時は `None` を返し、監視スレッド側でスリープ間隔を伸ばして CPU 消費を抑える。
pub fn poll_foreground_keys(main_hwnd: isize, disabled_fkeys: u16) -> Option<KeyPoll> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return None;
        }
        let main = HWND(main_hwnd as *mut _);
        let native_top = NATIVE_TOPS.lock().map(|g| g.iter().any(|&h| HWND(h as *mut _) == fg)).unwrap_or(false);
        if native_top {
            FG_DETACHED.store(0, std::sync::atomic::Ordering::Relaxed);
        } else if fg != main && !IsChild(main, fg).as_bool() {
            let hit = DETACHED_TOPS.lock().ok().and_then(|g| {
                g.iter().copied().find(|&h| {
                    let hw = HWND(h as *mut _);
                    fg == hw || IsChild(hw, fg).as_bool()
                })
            });
            {
                let h = hit?;
                FG_DETACHED.store(h, std::sync::atomic::Ordering::Relaxed)
            }
        } else {
            FG_DETACHED.store(0, std::sync::atomic::Ordering::Relaxed);
        }
        let alt_down = (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
        let ctrl_down = (GetKeyState(0x11) as u16 & 0x8000) != 0;
        let shift_down = (GetKeyState(0x10) as u16 & 0x8000) != 0;
        let cur_mods = (if ctrl_down { crate::features::hotkeys::MOD_CTRL } else { 0 })
            | (if shift_down { crate::features::hotkeys::MOD_SHIFT } else { 0 })
            | (if alt_down { crate::features::hotkeys::MOD_ALT } else { 0 });
        let vk_down = |vk: u32| (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0;
        let (shift_f5, ctrl_f10, shift_f10, alt_f10, ctrl_shift_f10, ctrl_m, ctrl_shift_m, ctrl_k, ctrl_shift_l, ctrl_shift_x, ctrl_shift_j, recent_game, next_still, summon) =
            crate::features::hotkeys::with_active(|m| (
                m.matches("hard_reload", cur_mods, vk_down),
                m.matches("clip_rec", cur_mods, vk_down),
                m.matches("video_rec", cur_mods, vk_down),
                m.matches("save_replay", cur_mods, vk_down),
                m.matches("replay_buf", cur_mods, vk_down),
                m.matches("multi_view", cur_mods, vk_down),
                m.matches("redock_all", cur_mods, vk_down),
                m.matches("palette", cur_mods, vk_down),
                m.matches("lap_add", cur_mods, vk_down),
                m.matches("input_lock", cur_mods, vk_down),
                m.matches("mark", cur_mods, vk_down),
                m.matches("recent_game", cur_mods, vk_down),
                m.matches("next_still", cur_mods, vk_down),
                m.matches("summon", cur_mods, vk_down),
            ));
        let fkey_consumed = shift_f5 || ctrl_f10 || shift_f10 || alt_f10 || ctrl_shift_f10;
        let mut fkeys = 0u16;
        for i in 0..12u16 {
            let vk = 0x70i32 + (i as i32);
            if !vk_down(vk as u32) {
                continue;
            }
            if fkey_consumed && cur_mods != 0 && crate::features::hotkeys::with_active(|m| {
                ["hard_reload", "clip_rec", "video_rec", "save_replay", "replay_buf"]
                    .iter()
                    .any(|id| {
                        let b = m.get(id);
                        !b.is_disabled() && b.mods == cur_mods && b.vk == vk as u32
                    })
            }) {
                continue;
            }
            if (disabled_fkeys & (1 << i)) != 0 {
                continue;
            }
            if i == 3 && alt_down {
                continue; // Alt+F4 は OS 標準のウィンドウ終了に任せる
            }
            fkeys |= 1 << i;
        }
        let tab_down = ctrl_down && (GetAsyncKeyState(0x09) as u16 & 0x8000) != 0;
        let alt_left = alt_down && !ctrl_down && (GetAsyncKeyState(0x25) as u16 & 0x8000) != 0;
        let alt_right = alt_down && !ctrl_down && (GetAsyncKeyState(0x27) as u16 & 0x8000) != 0;
        let mut alt_digits = 0u16;
        if alt_down && !ctrl_down {
            for d in 0..9u16 {
                if (GetAsyncKeyState(0x31 + d as i32) as u16 & 0x8000) != 0 {
                    alt_digits |= 1 << d;
                }
            }
        }
        Some(KeyPoll {
            fkeys,
            shift_f5,
            ctrl_f10,
            shift_f10,
            alt_f10,
            ctrl_shift_f10,
            ctrl_tab: tab_down && !shift_down,
            ctrl_shift_tab: tab_down && shift_down,
            ctrl_m,
            ctrl_shift_m,
            ctrl_k,
            ctrl_shift_l,
            ctrl_shift_x,
            ctrl_shift_j,
            recent_game,
            next_still,
            summon,
            alt_only: alt_down && !ctrl_down && !shift_down && !recent_game && !next_still && !summon && !alt_left && !alt_right && alt_digits == 0 && (GetAsyncKeyState(0x09) as u16 & 0x8000) == 0,
            alt_left,
            alt_right,
            alt_digits,
        })
    }
}

/// ウィンドウ非表示中やクリック透過中でも効くグローバルホットキー（Ctrl+Shift+B / Ctrl+Shift+T）
pub fn poll_global_hotkeys() -> (bool, bool) {
    unsafe {
        let ctrl_down = (GetAsyncKeyState(0x11) as u16 & 0x8000) != 0;
        let shift_down = (GetAsyncKeyState(0x10) as u16 & 0x8000) != 0;
        let alt_down = (GetAsyncKeyState(0x12) as u16 & 0x8000) != 0;
        let cur_mods = (if ctrl_down { crate::features::hotkeys::MOD_CTRL } else { 0 })
            | (if shift_down { crate::features::hotkeys::MOD_SHIFT } else { 0 })
            | (if alt_down { crate::features::hotkeys::MOD_ALT } else { 0 });
        let vk_down = |vk: u32| (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0;
        crate::features::hotkeys::with_active(|m| (
            m.matches("boss_key", cur_mods, vk_down),
            m.matches("click_through", cur_mods, vk_down),
        ))
    }
}

/// RGB（幅×高さ×3 バイト）を Windows クリップボードへ CF_DIB（32bit BGRA）としてコピーする
pub fn copy_rgb_to_clipboard(w: u32, h: u32, rgb: &[u8]) -> bool {
    if w == 0 || h == 0 || rgb.len() < (w * h * 3) as usize {
        return false;
    }
    let header_sz = std::mem::size_of::<BITMAPINFOHEADER>();
    let pixels_sz = (w as usize) * (h as usize) * 4;
    let total = header_sz + pixels_sz;
    unsafe {
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, total) else {
            return false;
        };
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(hmem));
            return false;
        }
        let bih = BITMAPINFOHEADER {
            biSize: header_sz as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: pixels_sz as u32,
            ..Default::default()
        };
        std::ptr::copy_nonoverlapping(&bih as *const _ as *const u8, ptr, header_sz);
        let dst = std::slice::from_raw_parts_mut(ptr.add(header_sz), pixels_sz);
        for (i, px) in rgb.as_chunks::<3>().0.iter().take((w * h) as usize).enumerate() {
            let o = i * 4;
            dst[o] = px[2];
            dst[o + 1] = px[1];
            dst[o + 2] = px[0];
            dst[o + 3] = 255;
        }
        let _ = GlobalUnlock(hmem);
        if OpenClipboard(None).is_err() {
            let _ = GlobalFree(Some(hmem));
            return false;
        }
        let _ = EmptyClipboard();
        let ok = SetClipboardData(CF_DIB, Some(windows::Win32::Foundation::HANDLE(hmem.0))).is_ok();
        let _ = CloseClipboard();
        if !ok {
            let _ = GlobalFree(Some(hmem));
        }
        ok
    }
}

/// #40：ファイルをクリップボードへ入れる（エクスプローラーでコピーしたのと同じ形なので、Discord などへそのまま貼れる）
pub fn copy_file_to_clipboard(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::DROPFILES;
    const CF_HDROP: u32 = 15;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0u16, 0u16]).collect();
    let header_sz = std::mem::size_of::<DROPFILES>();
    let total = header_sz + wide.len() * 2;
    unsafe {
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, total) else {
            return false;
        };
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(hmem));
            return false;
        }
        let df = DROPFILES { pFiles: header_sz as u32, pt: POINT::default(), fNC: false.into(), fWide: true.into() };
        std::ptr::copy_nonoverlapping(&df as *const _ as *const u8, ptr, header_sz);
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr.add(header_sz), wide.len() * 2);
        let _ = GlobalUnlock(hmem);
        if OpenClipboard(None).is_err() {
            let _ = GlobalFree(Some(hmem));
            return false;
        }
        let _ = EmptyClipboard();
        let ok = SetClipboardData(CF_HDROP, Some(windows::Win32::Foundation::HANDLE(hmem.0))).is_ok();
        let _ = CloseClipboard();
        if !ok {
            let _ = GlobalFree(Some(hmem));
        }
        ok
    }
}

/// 自分と WebView2 子プロセスの Windows オーディオセッション音量を 0.0..=1.0 に設定する
pub fn set_tree_volume(pids: &[u32], vol: f32) {
    let vol = vol.clamp(0.0, 1.0);
    unsafe {
        let com_init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let _ = (|| -> windows::core::Result<()> {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let mgr: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
            let sessions = mgr.GetSessionEnumerator()?;
            let count = sessions.GetCount()?;
            for i in 0..count {
                let Ok(ctrl) = sessions.GetSession(i) else { continue };
                let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else { continue };
                let Ok(pid) = ctrl2.GetProcessId() else { continue };
                if pids.contains(&pid) {
                    if let Ok(simple) = ctrl.cast::<ISimpleAudioVolume>() {
                        let _ = simple.SetMasterVolume(vol, std::ptr::null());
                    }
                }
            }
            Ok(())
        })();
        if com_init {
            CoUninitialize();
        }
    }
}

pub fn is_pos_on_screen(x: i32, y: i32, w: i32, h: i32) -> bool {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw <= 0 || vh <= 0 {
            return false;
        }
        x + w > vx + 60 && x < vx + vw - 60 && y + h > vy + 40 && y < vy + vh - 40
    }
}

/// ウィンドウが存在するモニタの作業領域（タスクバー除外）を論理サイズ (w, h) で返す
pub fn monitor_work_area_logical(hwnd: isize, dpi: f64) -> Option<(u32, u32)> {
    let dpi = dpi.max(0.5);
    unsafe {
        let hmon = MonitorFromWindow(HWND(hwnd as *mut _), MONITOR_DEFAULTTONEAREST);
        if hmon.0.is_null() {
            return None;
        }
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return None;
        }
        let pw = (mi.rcWork.right - mi.rcWork.left).max(0) as f64;
        let ph = (mi.rcWork.bottom - mi.rcWork.top).max(0) as f64;
        if pw < 320.0 || ph < 240.0 {
            return None;
        }
        let dpi = dpi.max(0.5);
        Some(((pw / dpi).floor() as u32, (ph / dpi).floor() as u32))
    }
}

/// メインランチャーの HWND を記録し、別ウィンドウ側から F7 で即座にランチャーを呼び出せるようにする
pub fn save_launcher_hwnd(dir: &Path, hwnd: isize) {
    let _ = fs::create_dir_all(dir);
    let _ = fs::write(dir.join("launcher.hwnd"), hwnd.to_string());
}

/// 既存のランチャーウィンドウが生きていれば前面に表示し true を返す
pub fn focus_existing_launcher(dir: &Path) -> bool {
    let Ok(txt) = fs::read_to_string(dir.join("launcher.hwnd")) else {
        return false;
    };
    let Ok(raw) = txt.trim().parse::<isize>() else {
        return false;
    };
    if raw == 0 {
        return false;
    }
    unsafe {
        let hwnd = HWND(raw as _);
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = SetForegroundWindow(hwnd);
        true
    }
}

/// 別枠（--child）ウィンドウの HWND をゲームごとに記憶・重複起動防止する
fn child_hwnd_path(dir: &Path, key_stem: &str) -> PathBuf {
    dir.join("children").join(format!("{key_stem}.hwnd"))
}

pub fn save_child_hwnd(dir: &Path, key_stem: &str, hwnd: isize) {
    let p = child_hwnd_path(dir, key_stem);
    let _ = crate::config::atomic_write(&p, hwnd.to_string().as_bytes());
}

pub fn clear_child_hwnd(dir: &Path, key_stem: &str) {
    let _ = fs::remove_file(child_hwnd_path(dir, key_stem));
}

pub fn focus_existing_child(dir: &Path, key_stem: &str) -> bool {
    let Ok(txt) = fs::read_to_string(child_hwnd_path(dir, key_stem)) else {
        return false;
    };
    let Ok(raw) = txt.trim().parse::<isize>() else {
        return false;
    };
    if raw == 0 {
        return false;
    }
    unsafe {
        let hwnd = HWND(raw as _);
        if !IsWindow(Some(hwnd)).as_bool() {
            let _ = fs::remove_file(child_hwnd_path(dir, key_stem));
            return false;
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = SetForegroundWindow(hwnd);
        true
    }
}

/// 指定ゲームを独立した別ウィンドウ（別プロセス・ログイン共有）で起動する
pub fn spawn_game_window(url: &str, profile: Option<&str>) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let mut cmd = Command::new(exe);
    cmd.arg("--child").arg(format!("--game={url}"));
    if let Some(p) = profile {
        if !p.is_empty() {
            cmd.arg(format!("--profile={p}"));
        }
    }
    cmd.spawn().is_ok()
}

/// 指定アカウントプロファイルで別ウィンドウの PlayCockpit を起動する
pub fn spawn_profile_window(profile: &str) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let mut cmd = Command::new(exe);
    if !profile.is_empty() {
        cmd.arg(format!("--profile={profile}"));
    }
    cmd.spawn().is_ok()
}

/// デスクトップに指定ゲームの直接起動ショートカット（.lnk）を作成する
pub fn create_desktop_shortcut(name: &str, url: &str, id: &str) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("exe取得失敗: {e}"))?;
    let exe_str = exe.to_string_lossy().to_string();
    let safe_name: String = name
        .chars()
        .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .take(80)
        .collect();
    let safe_name = safe_name.trim();
    let file_stem = if safe_name.is_empty() { id } else { safe_name };

    unsafe {
        let com_init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let res = (|| -> Result<PathBuf, String> {
            let desk_pwstr = SHGetKnownFolderPath(&FOLDERID_Desktop, KNOWN_FOLDER_FLAG(0), None)
                .map_err(|e| format!("デスクトップ取得失敗: {e}"))?;
            let desk_str = desk_pwstr.to_string().map_err(|e| format!("パス変換失敗: {e}"))?;
            CoTaskMemFree(Some(desk_pwstr.0 as *const core::ffi::c_void));

            let lnk_path = PathBuf::from(desk_str).join(format!("{file_stem}.lnk"));
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_ALL)
                .map_err(|e| format!("IShellLinkW作成失敗: {e}"))?;
            link.SetPath(&HSTRING::from(&exe_str))
                .map_err(|e| format!("SetPath失敗: {e}"))?;
            link.SetArguments(&HSTRING::from(format!("--game={url}")))
                .map_err(|e| format!("SetArguments失敗: {e}"))?;
            link.SetDescription(&HSTRING::from(format!("{file_stem} - ブラゲランチャー")))
                .map_err(|e| format!("SetDescription失敗: {e}"))?;
            link.SetIconLocation(&HSTRING::from(&exe_str), 0)
                .map_err(|e| format!("SetIconLocation失敗: {e}"))?;
            let pf: IPersistFile = link.cast().map_err(|e| format!("IPersistFile失敗: {e}"))?;
            pf.Save(&HSTRING::from(lnk_path.to_string_lossy().as_ref()), true)
                .map_err(|e| format!("Save失敗: {e}"))?;
            Ok(lnk_path)
        })();
        if com_init {
            CoUninitialize();
        }
        res
    }
}

pub fn open_url(url: &str) {
    if url.starts_with("https://github.com/") {
        let _ = Command::new("explorer.exe").arg(url).spawn();
    }
}

// ---- v1.5.0（A-05）誤爆防止ロック ----
// ゲームを載せている窓（ChildHost）の上に、ほぼ透明（不透明度 1/255）の子窓を重ねてマウスを受け止める。
// 見た目は変わらず、カーソルは「禁止」になる。キーボードはそのまま通る。

static INPUT_LOCKS: std::sync::Mutex<Vec<(isize, isize)>> = std::sync::Mutex::new(Vec::new());

unsafe extern "system" fn lock_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{DefWindowProcW, LoadCursorW, SetCursor, IDC_NO, WM_MOUSEACTIVATE, WM_SETCURSOR};
    match msg {
        WM_SETCURSOR => {
            let _ = SetCursor(LoadCursorW(None, IDC_NO).ok());
            LRESULT(1)
        }
        // 押しても前面にしない・何もしない（3 = MA_NOACTIVATEANDEAT）
        WM_MOUSEACTIVATE => LRESULT(3),
        0x0201..=0x020E => LRESULT(0),
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

fn lock_class() -> PCWSTR {
    static REG: std::sync::Once = std::sync::Once::new();
    let name = w!("DfpInputLock");
    REG.call_once(|| unsafe {
        let wc = windows::Win32::UI::WindowsAndMessaging::WNDCLASSW {
            lpfnWndProc: Some(lock_proc),
            hInstance: GetModuleHandleW(PCWSTR::null()).unwrap_or_default().into(),
            lpszClassName: name,
            ..Default::default()
        };
        windows::Win32::UI::WindowsAndMessaging::RegisterClassW(&wc);
    });
    name
}

pub fn is_input_locked(host: isize) -> bool {
    INPUT_LOCKS.lock().map(|g| g.iter().any(|(h, _)| *h == host)).unwrap_or(false)
}

/// ロックの入り・切り。戻り値は新しい状態
pub fn toggle_input_lock(host: isize) -> bool {
    if host == 0 {
        return false;
    }
    let existing = INPUT_LOCKS.lock().ok().and_then(|mut g| g.iter().position(|(h, _)| *h == host).map(|i| g.remove(i)));
    unsafe {
        if let Some((_, b)) = existing {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(HWND(b as *mut _));
            return false;
        }
        let mut rc = windows::Win32::Foundation::RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(HWND(host as *mut _), &mut rc);
        let b = CreateWindowExW(
            WS_EX_LAYERED,
            lock_class(),
            PCWSTR::null(),
            WS_CHILD | windows::Win32::UI::WindowsAndMessaging::WS_VISIBLE,
            0,
            0,
            rc.right.max(1),
            rc.bottom.max(1),
            Some(HWND(host as *mut _)),
            None,
            Some(GetModuleHandleW(PCWSTR::null()).unwrap_or_default().into()),
            None,
        );
        let Ok(b) = b else { return false };
        let _ = SetLayeredWindowAttributes(b, COLORREF(0), 1, LWA_ALPHA);
        let _ = SetWindowPos(b, Some(HWND_TOP), 0, 0, 0, 0, windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE | SWP_NOACTIVATE);
        if let Ok(mut g) = INPUT_LOCKS.lock() {
            g.push((host, b.0 as isize));
        }
        true
    }
}

/// 窓の大きさが変わったときなど：板をゲームの大きさに合わせ、いちばん上に戻す。消えた窓の分は片づける
pub fn refresh_input_locks() {
    let Ok(mut g) = INPUT_LOCKS.lock() else { return };
    g.retain(|(h, b)| unsafe {
        let alive = windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(HWND(*h as *mut _))).as_bool();
        if !alive {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(HWND(*b as *mut _));
            return false;
        }
        let mut rc = windows::Win32::Foundation::RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(HWND(*h as *mut _), &mut rc);
        let _ = SetWindowPos(HWND(*b as *mut _), Some(HWND_TOP), 0, 0, rc.right.max(1), rc.bottom.max(1), SWP_NOACTIVATE);
        true
    });
}

/// v1.5.0（D-03）ポータブルモードなら、データの置き場所（exe の横の data）
pub fn portable_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let base = exe.parent()?;
    base.join("portable.flag").is_file().then(|| base.join("data"))
}

/// v1.5.0（F-12）Windows の設定（ネットワーク）を開く
pub fn open_network_settings() {
    unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(
            None,
            windows::core::w!("open"),
            windows::core::w!("ms-settings:network-status"),
            None,
            None,
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        );
    }
}

/// v1.4.0（C-03）https の URL を既定のブラウザで開く（ShellExecute。引数として渡すので命令にはならない）
pub fn open_https(url: &str) {
    if !url.starts_with("https://") || url.contains(['"', '\n', '\r']) {
        return;
    }
    let u: Vec<u16> = url.encode_utf16().chain(Some(0)).collect();
    unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(
            None,
            windows::core::w!("open"),
            windows::core::PCWSTR(u.as_ptr()),
            None,
            None,
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        );
    }
}

/// 新しいランチャーウィンドウを起動する（別ウィンドウから F7 を押したときにランチャーが閉じていた場合用）
pub fn spawn_launcher_window() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    Command::new(exe).spawn().is_ok()
}

pub fn open_folder(path: &Path) {
    let _ = fs::create_dir_all(path);
    let _ = Command::new("explorer.exe").arg(path).spawn();
}

pub fn dir_size_bytes(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// WebView2 のキャッシュ（画像・コードキャッシュのみ）を削除する。DMM ログイン Cookie は消さない。
pub fn clear_webview_cache(webview_dir: &Path) {
    let default_dir = webview_dir.join("EBWebView").join("Default");
    for sub in ["Cache", "Code Cache", "GPUCache", "DawnGraphiteCache", "DawnWebGPUCache"] {
        let p = default_dir.join(sub);
        if p.exists() {
            let _ = fs::remove_dir_all(&p);
        }
    }
}

/// ゲームデータ（IndexedDB / WebStorage）を置くフォルダ（共通の UDF と、GPU を分けたゲームの UDF）
fn storage_dirs(webview_dir: &Path, isolated_root: &Path) -> Vec<PathBuf> {
    let mut roots = vec![webview_dir.to_path_buf()];
    if let Ok(rd) = fs::read_dir(isolated_root) {
        roots.extend(rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()));
    }
    roots.into_iter().map(|r| r.join("EBWebView").join("Default")).collect()
}

/// IndexedDB と WebStorage の合計バイト数
pub fn webview_storage_bytes(webview_dir: &Path, isolated_root: &Path) -> u64 {
    storage_dirs(webview_dir, isolated_root)
        .iter()
        .map(|d| dir_size_bytes(&d.join("IndexedDB")) + dir_size_bytes(&d.join("WebStorage")))
        .sum()
}

/// IndexedDB / WebStorage / Cache を消す（Cookie は Network フォルダにあるので残る＝ログインは保つ）。WebView2 を起動する前に呼ぶ
pub fn clear_webview_storage(webview_dir: &Path, isolated_root: &Path) {
    for d in storage_dirs(webview_dir, isolated_root) {
        for sub in ["IndexedDB", "WebStorage", "Cache", "Code Cache", "GPUCache"] {
            let p = d.join(sub);
            if p.exists() {
                let _ = fs::remove_dir_all(&p);
            }
        }
    }
}

/// DNS キャッシュを消す（dnsapi.dll の DnsFlushResolverCache。使えなければ ipconfig /flushdns）
pub fn flush_dns_cache() -> bool {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    unsafe {
        if let Ok(m) = LoadLibraryW(w!("dnsapi.dll")) {
            if let Some(f) = GetProcAddress(m, windows::core::s!("DnsFlushResolverCache")) {
                let f: extern "system" fn() -> i32 = std::mem::transmute(f);
                if f() != 0 {
                    return true;
                }
            }
        }
    }
    use std::os::windows::process::CommandExt;
    std::process::Command::new("ipconfig")
        .arg("/flushdns")
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn recent_burst_summary(log_dir: &Path) -> Value {
    let text = crate::watch::todays_logs(log_dir);
    if text.is_empty() {
        return json!({ "count": 0 });
    }
    let mut bursts: Vec<(f64, u64, u64, u64)> = Vec::new();
    for line in text.lines() {
        if !line.contains("\"ev\":\"burst\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let secs = v["secs"].as_f64().unwrap_or(0.0);
        let reqs = v["requests"].as_u64().unwrap_or(0);
        let cached = v["cached"].as_u64().unwrap_or(0);
        let r304 = v["revalidated_304"].as_u64().unwrap_or(0);
        bursts.push((secs, reqs, cached, r304));
    }
    if bursts.is_empty() {
        return json!({ "count": 0 });
    }
    let slice = &bursts[bursts.len().saturating_sub(8)..];
    let n = slice.len() as f64;
    let avg_secs = (slice.iter().map(|b| b.0).sum::<f64>() / n * 10.0).round() / 10.0;
    let tot_req: u64 = slice.iter().map(|b| b.1).sum();
    let tot_cached: u64 = slice.iter().map(|b| b.2).sum();
    let tot_304: u64 = slice.iter().map(|b| b.3).sum();
    let cache_pct = if tot_req > 0 { ((tot_cached as f64 / tot_req as f64) * 100.0).round() as u64 } else { 0 };
    json!({
        "count": slice.len(),
        "avg_secs": avg_secs,
        "cache_pct": cache_pct,
        "revalidated_304": tot_304,
    })
}

// ---- タスクトレイアイコン ----

#[derive(Clone, Copy, Debug)]
pub enum TrayAction {
    Show,
    /// v1.4.0（F-07）左クリック：小さな音量ミキサー（ダブルクリックは窓を出す）
    Mixer,
    Launcher,
    ToggleMute,
    ToggleClickThrough,
    Exit,
    /// トレイのメニューから i 番目のゲームを起動する（set_tray_games の順）
    Play(usize),
}

/// トレイのメニューに並べるゲーム（表示名, ID, ホスト）。最大 TRAY_GAMES_MAX 本
static TRAY_GAMES: std::sync::Mutex<Vec<(String, String, String)>> = std::sync::Mutex::new(Vec::new());
pub const TRAY_GAMES_MAX: usize = 8;
const CMD_GAME_BASE: usize = 1100;

/// 改善案：前面の窓のプロセス ID（無ければ 0）
pub fn foreground_pid() -> u32 {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut pid = 0u32;
    unsafe {
        let fg = GetForegroundWindow();
        if !fg.is_invalid() {
            GetWindowThreadProcessId(fg, Some(&mut pid));
        }
    }
    pid
}

pub fn set_tray_games(list: Vec<(String, String, String)>) {
    if let Ok(mut g) = TRAY_GAMES.lock() {
        *g = list.into_iter().take(TRAY_GAMES_MAX).collect();
    }
}

/// i 番目のゲーム（ID, ホスト）
pub fn tray_game(i: usize) -> Option<(String, String)> {
    TRAY_GAMES.lock().ok()?.get(i).map(|(_, id, host)| (id.clone(), host.clone()))
}

const WM_TRAY: u32 = WM_APP + 1;
const WM_TRAY_SHOW_ICON: u32 = WM_APP + 2;
const WM_TRAY_HIDE_ICON: u32 = WM_APP + 3;
const WM_TRAY_QUIT: u32 = WM_APP + 4;
const WM_TRAY_NOTIFY: u32 = WM_APP + 5;

const CMD_SHOW: usize = 1001;
const CMD_LAUNCHER: usize = 1002;
const CMD_MUTE: usize = 1003;
const CMD_PASSTHROUGH: usize = 1004;
const CMD_EXIT: usize = 1005;

static TRAY_VISIBLE: AtomicBool = AtomicBool::new(false);
static TRAY_CALLBACK: std::sync::OnceLock<Arc<dyn Fn(TrayAction) + Send + Sync>> =
    std::sync::OnceLock::new();
static TRAY_NOTIFY_MSG: std::sync::OnceLock<Mutex<(String, String)>> = std::sync::OnceLock::new();

static TRAY_ALWAYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct Tray {
    hwnd: isize,
}

impl Tray {
    pub fn spawn(on_action: impl Fn(TrayAction) + Send + Sync + 'static) -> Self {
        let _ = TRAY_CALLBACK.set(Arc::new(on_action));
        let _ = TRAY_NOTIFY_MSG.set(Mutex::new((String::new(), String::new())));
        let (tx, rx) = std::sync::mpsc::channel::<isize>();
        std::thread::spawn(move || unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let class_name = w!("PlayCockpitTrayWnd");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(tray_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                Default::default(),
                class_name,
                w!("PlayCockpitTray"),
                Default::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap_or_default();
            let _ = tx.send(hwnd.0 as isize);
            if hwnd.0.is_null() {
                return;
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            remove_tray_icon(hwnd);
            let _ = DestroyWindow(hwnd);
        });
        let hwnd = rx.recv().unwrap_or(0);
        Tray { hwnd }
    }

    pub fn show(&self) {
        if self.hwnd != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_TRAY_SHOW_ICON, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// v1.4.0：「いつもトレイに出す」なら、隠す頼みは無視する
    pub fn set_always(&self, on: bool) {
        TRAY_ALWAYS.store(on, std::sync::atomic::Ordering::Relaxed);
        if on {
            self.show();
        }
    }

    pub fn hide(&self) {
        if TRAY_ALWAYS.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        if self.hwnd != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_TRAY_HIDE_ICON, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn notify(&self, title: &str, body: &str) {
        // v1.3.0 #23：録画中・おやすみ中は Windows の通知も出さない
        if self.hwnd == 0 || crate::sidekit::quiet() {
            return;
        }
        if let Some(slot) = TRAY_NOTIFY_MSG.get() {
            if let Ok(mut g) = slot.lock() {
                *g = (title.to_string(), body.to_string());
            }
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_TRAY_NOTIFY, WPARAM(0), LPARAM(0));
        }
    }

    pub fn shutdown(&self) {
        if self.hwnd != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_TRAY_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

unsafe fn show_tray_balloon(hwnd: HWND, title: &str, body: &str) {
    let was_visible = TRAY_VISIBLE.load(Ordering::SeqCst);
    if !was_visible {
        add_tray_icon(hwnd);
    }
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_INFO,
        dwInfoFlags: NIIF_INFO,
        ..Default::default()
    };
    let t16: Vec<u16> = title.encode_utf16().collect();
    let tl = t16.len().min(nid.szInfoTitle.len() - 1);
    nid.szInfoTitle[..tl].copy_from_slice(&t16[..tl]);
    let b16: Vec<u16> = body.encode_utf16().collect();
    let bl = b16.len().min(nid.szInfo.len() - 1);
    nid.szInfo[..bl].copy_from_slice(&b16[..bl]);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn add_tray_icon(hwnd: HWND) {
    if TRAY_VISIBLE.swap(true, Ordering::SeqCst) {
        return;
    }
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let hicon = LoadImageW(
        Some(hinst.into()),
        w!("APP_ICON"),
        IMAGE_ICON,
        0,
        0,
        LR_DEFAULTSIZE,
    )
    .ok()
    .map(|h| HICON(h.0))
    .or_else(|| LoadIconW(None, IDI_APPLICATION).ok())
    .unwrap_or_default();
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: hicon,
        ..Default::default()
    };
    let tip: Vec<u16> = "ブラゲランチャー（クリックで表示）".encode_utf16().collect();
    let len = tip.len().min(nid.szTip.len() - 1);
    nid.szTip[..len].copy_from_slice(&tip[..len]);
    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    if !TRAY_VISIBLE.swap(false, Ordering::SeqCst) {
        return;
    }
    let nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    };
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY_SHOW_ICON => {
            add_tray_icon(hwnd);
            LRESULT(0)
        }
        WM_TRAY_HIDE_ICON => {
            remove_tray_icon(hwnd);
            LRESULT(0)
        }
        WM_TRAY_NOTIFY => {
            if let Some(slot) = TRAY_NOTIFY_MSG.get() {
                if let Ok(g) = slot.lock() {
                    if !g.1.is_empty() {
                        show_tray_balloon(hwnd, &g.0, &g.1);
                    }
                }
            }
            LRESULT(0)
        }
        WM_TRAY_QUIT => {
            remove_tray_icon(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_TRAY => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                if let Some(cb) = TRAY_CALLBACK.get() {
                    cb(if ev == WM_LBUTTONUP { TrayAction::Mixer } else { TrayAction::Show });
                }
            } else if ev == WM_RBUTTONUP {
                if let Ok(menu) = CreatePopupMenu() {
                    // お気に入り・最近のゲームをそのまま起動できるように上に並べる
                    let games = TRAY_GAMES.lock().map(|g| g.clone()).unwrap_or_default();
                    for (i, (name, _, _)) in games.iter().enumerate() {
                        let label: Vec<u16> = format!("▶ {name}").encode_utf16().chain(Some(0)).collect();
                        let _ = AppendMenuW(menu, MF_STRING, CMD_GAME_BASE + i, PCWSTR(label.as_ptr()));
                    }
                    if !games.is_empty() {
                        let _ = AppendMenuW(menu, windows::Win32::UI::WindowsAndMessaging::MF_SEPARATOR, 0, PCWSTR::null());
                    }
                    for (cmd, label) in [
                        (CMD_SHOW, "表示する"),
                        (CMD_LAUNCHER, "ランチャーへ戻る"),
                        (CMD_MUTE, "ミュート切替"),
                        (CMD_PASSTHROUGH, "クリック透過切替 (Ctrl+Shift+T)"),
                        (CMD_EXIT, "終了"),
                    ] {
                        let l: Vec<u16> = crate::i18n::tr(label).encode_utf16().chain(Some(0)).collect();
                        let _ = AppendMenuW(menu, MF_STRING, cmd, PCWSTR(l.as_ptr()));
                    }
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let _ = SetForegroundWindow(hwnd);
                    let _ = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_BOTTOMALIGN, pt.x, pt.y, Some(0), hwnd, None);
                    let _ = DestroyMenu(menu);
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            if let Some(cb) = TRAY_CALLBACK.get() {
                match cmd {
                    CMD_SHOW => cb(TrayAction::Show),
                    CMD_LAUNCHER => cb(TrayAction::Launcher),
                    CMD_MUTE => cb(TrayAction::ToggleMute),
                    CMD_PASSTHROUGH => cb(TrayAction::ToggleClickThrough),
                    CMD_EXIT => cb(TrayAction::Exit),
                    c if (CMD_GAME_BASE..CMD_GAME_BASE + TRAY_GAMES_MAX).contains(&c) => cb(TrayAction::Play(c - CMD_GAME_BASE)),
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            remove_tray_icon(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn pick_folder_dialog(initial_dir: Option<&Path>) -> Option<PathBuf> {
    pick_dialog_impl(true, initial_dir, ("", ""), None)
}

pub fn pick_exe_dialog(initial_dir: Option<&Path>) -> Option<PathBuf> {
    pick_dialog_impl(false, initial_dir, ("ffmpeg.exe (*.exe)", "*.exe"), None)
}

/// ファイルを 1 つ選ぶ（v1.0：アイコン画像・バックアップ JSON）
pub fn pick_file_dialog(filter_name: &str, spec: &str) -> Option<PathBuf> {
    pick_dialog_impl(false, None, (filter_name, spec), None)
}

/// 保存先を選ぶ（v1.0：バックアップの書き出し）
pub fn save_file_dialog(default_name: &str, filter_name: &str, spec: &str) -> Option<PathBuf> {
    pick_dialog_impl(false, None, (filter_name, spec), Some(default_name))
}

fn pick_dialog_impl(folder: bool, initial_dir: Option<&Path>, filter: (&str, &str), save_name: Option<&str>) -> Option<PathBuf> {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, FileSaveDialog, IFileOpenDialog, IFileSaveDialog, SHCreateItemFromParsingName, FOS_FILEMUSTEXIST,
        FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let res = (|| -> Option<PathBuf> {
            let fname = windows::core::HSTRING::from(filter.0);
            let fspec = windows::core::HSTRING::from(filter.1);
            let spec = [COMDLG_FILTERSPEC { pszName: windows::core::PCWSTR(fname.as_ptr()), pszSpec: windows::core::PCWSTR(fspec.as_ptr()) }];
            if let Some(name) = save_name {
                let dlg: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
                let _ = dlg.SetFileTypes(&spec);
                let _ = dlg.SetFileName(&windows::core::HSTRING::from(name));
                let _ = dlg.SetDefaultExtension(w!("json"));
                let opts = dlg.GetOptions().ok()?;
                let _ = dlg.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT);
                if dlg.Show(None).is_err() {
                    return None;
                }
                let item = dlg.GetResult().ok()?;
                let pw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
                let s = pw.to_string().ok();
                CoTaskMemFree(Some(pw.0 as *const _));
                return s.map(PathBuf::from);
            }
            let dlg: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let opts = dlg.GetOptions().ok()?;
            let mut flags = opts | FOS_FORCEFILESYSTEM;
            if folder {
                flags |= FOS_PICKFOLDERS;
            } else {
                flags |= FOS_FILEMUSTEXIST;
                let _ = dlg.SetFileTypes(&spec);
            }
            let _ = dlg.SetOptions(flags);
            if let Some(dir) = initial_dir.filter(|p| p.exists()) {
                let wdir = windows::core::HSTRING::from(dir.as_os_str());
                if let Ok(item) = SHCreateItemFromParsingName::<_, _, windows::Win32::UI::Shell::IShellItem>(&wdir, None) {
                    let _ = dlg.SetFolder(&item);
                }
            }
            if dlg.Show(None).is_err() {
                return None;
            }
            let item = dlg.GetResult().ok()?;
            let pw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let s = pw.to_string().ok();
            CoTaskMemFree(Some(pw.0 as *const _));
            s.map(PathBuf::from)
        })();
        if com_ok {
            CoUninitialize();
        }
        res
    }
}
