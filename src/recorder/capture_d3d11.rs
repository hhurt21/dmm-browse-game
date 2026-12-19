use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;

use windows::core::Interface;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BOX, D3D11_RESOURCE_MISC_SHARED, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIResource;

struct SharedSlot {
    pub_tex: Option<ID3D11Texture2D>,
    handle: isize,
    w: u32,
    h: u32,
}

unsafe impl Send for SharedSlot {}

struct TapInner {
    pub_dev_ptr: usize,
    slots: [SharedSlot; 2],
    rec_cache: HashMap<usize, [Option<ID3D11Texture2D>; 2]>,
}

/// GPU 超解像レンダラー（Upscaler スレッド）から録画ワーカー（別 D3D11 デバイス）へ
/// DXGI 共有テクスチャ経由でフレームを複製するダブルバッファタップ。
pub struct UpscalerFrameTap {
    active: AtomicBool,
    wants_upscaled: AtomicBool,
    /// 超解像がいま絵を出しているか。止まっている間は録画側が窓の撮影に切り替える
    live: AtomicBool,
    front_idx: AtomicU8,
    seq: AtomicU64,
    /// 録画側が読んでいて待たずに捨てたフレーム数（ガードレール2）
    dropped: AtomicU64,
    inner: Mutex<TapInner>,
}

impl UpscalerFrameTap {
    pub fn new() -> Self {
        UpscalerFrameTap {
            active: AtomicBool::new(false),
            wants_upscaled: AtomicBool::new(true),
            live: AtomicBool::new(false),
            front_idx: AtomicU8::new(0),
            seq: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            inner: Mutex::new(TapInner {
                pub_dev_ptr: 0,
                slots: [
                    SharedSlot { pub_tex: None, handle: 0, w: 0, h: 0 },
                    SharedSlot { pub_tex: None, handle: 0, w: 0, h: 0 },
                ],
                rec_cache: HashMap::new(),
            }),
        }
    }

    pub fn set_active(&self, active: bool, wants_upscaled: bool) {
        self.wants_upscaled.store(wants_upscaled, Ordering::Release);
        self.active.store(active, Ordering::Release);
        if !active {
            self.mark_stopped();
            if let Ok(mut g) = self.inner.lock() {
                g.rec_cache.clear();
                for s in &mut g.slots {
                    s.pub_tex = None;
                    s.handle = 0;
                    s.w = 0;
                    s.h = 0;
                }
                g.pub_dev_ptr = 0;
            }
        }
    }

    /// 超解像が絵を出すのをやめた（停止・最小化・相手の窓の切り替え・描画の失敗）
    pub fn mark_stopped(&self) {
        self.live.store(false, Ordering::Release);
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn wants_upscaled(&self) -> bool {
        self.wants_upscaled.load(Ordering::Acquire)
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Upscaler スレッドから呼び出され、指定矩形を共有テクスチャへ GPU コピーする
    pub unsafe fn publish(
        &self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        src_tex: &ID3D11Texture2D,
        crop: (u32, u32, u32, u32),
    ) {
        if !self.is_active() || crop.2 == 0 || crop.3 == 0 {
            return;
        }
        // ガードレール2：録画側が共有テクスチャを読んでいる最中なら、待たずにこのフレームを録画から捨てる
        // （GPU 超解像の描画スレッド＝ゲームの表示を 1 ms も止めない）
        let mut g = match self.inner.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::WouldBlock) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return;
            }
            Err(std::sync::TryLockError::Poisoned(_)) => return,
        };
        let dev_ptr = device.as_raw() as usize;
        if g.pub_dev_ptr != dev_ptr {
            g.pub_dev_ptr = dev_ptr;
            g.rec_cache.clear();
            for s in &mut g.slots {
                s.pub_tex = None;
                s.handle = 0;
                s.w = 0;
                s.h = 0;
            }
        }
        let back_idx = (1 - self.front_idx.load(Ordering::Acquire)) as usize;
        let TapInner { slots, rec_cache, .. } = &mut *g;
        let slot = &mut slots[back_idx];
        if slot.pub_tex.is_none() || slot.w != crop.2 || slot.h != crop.3 {
            slot.pub_tex = None;
            slot.handle = 0;
            rec_cache.clear();
            let desc = D3D11_TEXTURE2D_DESC {
                Width: crop.2,
                Height: crop.3,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
            };
            let mut tex: Option<ID3D11Texture2D> = None;
            if device.CreateTexture2D(&desc, None, Some(&mut tex)).is_err() {
                return;
            }
            let Some(tex) = tex else { return };
            let Ok(res) = tex.cast::<IDXGIResource>() else { return };
            let Ok(sh) = res.GetSharedHandle() else { return };
            slot.pub_tex = Some(tex);
            slot.handle = sh.0 as isize;
            slot.w = crop.2;
            slot.h = crop.3;
        }
        if let Some(dst) = &slot.pub_tex {
            let mut src_desc = D3D11_TEXTURE2D_DESC::default();
            src_tex.GetDesc(&mut src_desc);
            let sx = crop.0.min(src_desc.Width.saturating_sub(1));
            let sy = crop.1.min(src_desc.Height.saturating_sub(1));
            let sw = crop.2.min(src_desc.Width.saturating_sub(sx));
            let sh = crop.3.min(src_desc.Height.saturating_sub(sy));
            if sw > 0 && sh > 0 {
                let src_box = D3D11_BOX {
                    left: sx,
                    top: sy,
                    front: 0,
                    right: sx + sw,
                    bottom: sy + sh,
                    back: 1,
                };
                ctx.CopySubresourceRegion(dst, 0, 0, 0, 0, src_tex, 0, Some(&src_box));
                ctx.Flush();
                self.front_idx.store(back_idx as u8, Ordering::Release);
                self.seq.fetch_add(1, Ordering::Release);
                self.live.store(true, Ordering::Release);
            }
        }
    }

    /// 録画ワーカーの D3D11 デバイス上で最新共有テクスチャを取得する
    pub unsafe fn acquire_latest(&self, rec_device: &ID3D11Device) -> Option<(ID3D11Texture2D, u32, u32, u64)> {
        if !self.is_active() || !self.live.load(Ordering::Acquire) {
            return None;
        }
        let seq = self.seq.load(Ordering::Acquire);
        if seq == 0 {
            return None;
        }
        let Ok(mut g) = self.inner.lock() else { return None };
        let idx = self.front_idx.load(Ordering::Acquire) as usize;
        let handle = g.slots[idx].handle;
        let w = g.slots[idx].w;
        let h = g.slots[idx].h;
        if handle == 0 || w == 0 || h == 0 {
            return None;
        }
        let rec_ptr = rec_device.as_raw() as usize;
        let pair = g.rec_cache.entry(rec_ptr).or_insert_with(|| [None, None]);
        if pair[idx].is_none() {
            let mut opened: Option<ID3D11Texture2D> = None;
            if rec_device
                .OpenSharedResource(HANDLE(handle as *mut _), &mut opened)
                .is_err()
            {
                return None;
            }
            pair[idx] = opened;
        }
        let _ = CloseHandle;
        pair[idx].clone().map(|t| (t, w, h, seq))
    }
}
