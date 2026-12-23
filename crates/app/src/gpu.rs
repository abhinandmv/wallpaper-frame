//! The shared GPU objects, and one DirectComposition swap chain per monitor that Direct2D
//! draws into. Every wallpaper kind ends up as a Direct2D bitmap drawn with wf-fit rects.

use windows::Win32::Foundation::{E_FAIL, HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
    D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_MULTI_THREADED,
    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1CreateFactory, ID2D1Bitmap1, ID2D1DeviceContext,
    ID2D1Factory1, ID2D1Image,
};
use std::cell::Cell;

use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11RenderTargetView, ID3D11Texture2D,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_MATRIX_3X2_F, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    IDXGIAdapter, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, IDXGISwapChain2,
};
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFShutdown, MFStartup};
use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
use windows::core::{Error, Interface, Result};
use wf_fit::Placement;

const BLACK: D2D1_COLOR_F = D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };

pub struct Gpu {
    pub device: ID3D11Device,
    /// The adapter the device runs on; `None` for WARP (no usable hardware GPU).
    pub adapter: Option<wf_quality::AdapterInfo>,
    factory: IDXGIFactory2,
    dcomp: IDCompositionDevice,
    d2d: ID2D1DeviceContext,
}

/// One monitor's window and swap chain.
pub struct Surface {
    pub hwnd: HWND,
    /// Monitor size in pixels.
    pub size: (u32, u32),
    /// Back buffer size: smaller than `size` while a scene renders below full resolution.
    buffer: Cell<(u32, u32)>,
    swap: IDXGISwapChain1,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: destroys our own wallpaper window; the swap chain is released with `self`.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Where the [`Overlay`]s of one widget window hang.
#[derive(Clone, PartialEq)]
pub struct OverlayRoot {
    _target: IDCompositionTarget,
    visual: IDCompositionVisual,
}

/// A small see-through picture inside a widget window: its own swap chain, placed by offset,
/// so redrawing it touches nothing else. Adding, moving and dropping one shows at the next
/// [`Gpu::commit`].
pub struct Overlay {
    swap: IDXGISwapChain1,
    visual: IDCompositionVisual,
    root: IDCompositionVisual,
}

impl Overlay {
    pub fn move_to(&self, x: i32, y: i32) -> Result<()> {
        // SAFETY: property changes on our own visual.
        unsafe {
            self.visual.SetOffsetX2(x as f32)?;
            self.visual.SetOffsetY2(y as f32)
        }
    }

    /// Moves it to another window, picture and all: at the next [`Gpu::commit`] it leaves the
    /// one and shows on the other in the same frame.
    pub fn hang_on(&mut self, root: &OverlayRoot) -> Result<()> {
        // SAFETY: takes our visual out of one of our trees and puts it into another.
        unsafe {
            self.root.RemoveVisual(&self.visual)?;
            root.visual.AddVisual(&self.visual, false, None::<&IDCompositionVisual>)?;
        }
        self.root = root.visual.clone();
        Ok(())
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // SAFETY: takes our visual out of the tree it was added to.
        unsafe {
            let _ = self.root.RemoveVisual(&self.visual);
        }
    }
}

/// Bitmap properties for a premultiplied BGRA bitmap with `options`.
pub fn bitmap_props(options: D2D1_BITMAP_OPTIONS, premultiplied: bool) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: if premultiplied { D2D1_ALPHA_MODE_PREMULTIPLIED } else { D2D1_ALPHA_MODE_IGNORE },
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: options,
        ..Default::default()
    }
}

/// A D3D11 device on `adapter` (or WARP when `None`).
fn create_device(adapter: Option<&IDXGIAdapter>, flags: D3D11_CREATE_DEVICE_FLAG) -> Result<ID3D11Device> {
    let kind: D3D_DRIVER_TYPE = if adapter.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_WARP };
    let mut device = None;
    // SAFETY: the out-pointer is a local that outlives the call.
    unsafe {
        D3D11CreateDevice(adapter, kind, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, None)?;
    }
    device.ok_or_else(|| Error::from(E_FAIL))
}

impl Gpu {
    /// Sets up drawing on the adapter `policy` picks, falling back to WARP.
    pub fn new(policy: wf_quality::GpuPolicy) -> Result<Self> {
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        let picked = wf_quality::pick_adapter(policy, wf_quality::power().on_battery).ok();
        let (device, adapter) = match picked.and_then(|p| Some((create_device(Some(&p.adapter.cast().ok()?), flags).ok()?, p.info))) {
            Some((d, info)) => (d, Some(info)),
            // WARP may refuse video support; pictures and scenes still work without it.
            None => (create_device(None, flags).or_else(|_| create_device(None, D3D11_CREATE_DEVICE_BGRA_SUPPORT))?, None),
        };
        // SAFETY: standard Media Foundation / DirectComposition / Direct2D setup; every
        // out-pointer is a local that outlives its call.
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            // Media engines decode on their own threads with this device.
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let dxgi: IDXGIDevice = device.cast()?;
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            // Multithreaded so Direct2D takes the device lock the media engines also use.
            let d2d_factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)?;
            let d2d = d2d_factory.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            Ok(Self { device, adapter, factory, dcomp, d2d })
        }
    }

    pub fn d2d(&self) -> &ID2D1DeviceContext {
        &self.d2d
    }

    /// Binds a swap chain to `hwnd`, which already covers a `width` x `height` monitor.
    pub fn surface(&self, hwnd: HWND, width: u32, height: u32) -> Result<Surface> {
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width.max(1),
            Height: height.max(1),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            ..Default::default()
        };
        // SAFETY: COM calls creating resources bound to our own window.
        unsafe {
            let swap = self.factory.CreateSwapChainForComposition(&self.device, &desc, None)?;
            let target = self.dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = self.dcomp.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            self.dcomp.Commit()?;
            Ok(Surface { hwnd, size: (desc.Width, desc.Height), buffer: Cell::new((desc.Width, desc.Height)), swap, _target: target, _visual: visual })
        }
    }

    /// Prepares the window `hwnd` for overlays. A window can have two roots, one in `front` of
    /// the other.
    pub fn overlay_root(&self, hwnd: HWND, front: bool) -> Result<OverlayRoot> {
        // SAFETY: COM calls creating resources bound to our own window.
        unsafe {
            let target = self.dcomp.CreateTargetForHwnd(hwnd, front)?;
            let visual = self.dcomp.CreateVisual()?;
            target.SetRoot(&visual)?;
            Ok(OverlayRoot { _target: target, visual })
        }
    }

    /// Shows added, moved and dropped overlays, all at once.
    pub fn commit(&self) -> Result<()> {
        // SAFETY: applies pending changes to our own visuals.
        unsafe { self.dcomp.Commit() }
    }

    /// A see-through `width` x `height` picture at (`x`, `y`), in front of the others on `root`.
    pub fn overlay(&self, root: &OverlayRoot, (x, y): (i32, i32), (width, height): (u32, u32)) -> Result<Overlay> {
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width.max(1),
            Height: height.max(1),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        };
        // SAFETY: COM calls creating resources under our own visual.
        unsafe {
            let swap = self.factory.CreateSwapChainForComposition(&self.device, &desc, None)?;
            let visual = self.dcomp.CreateVisual()?;
            visual.SetContent(&swap)?;
            // With no reference visual, "above: false" means in front of all of them.
            root.visual.AddVisual(&visual, false, None::<&IDCompositionVisual>)?;
            let overlay = Overlay { swap, visual, root: root.visual.clone() };
            overlay.move_to(x, y)?;
            Ok(overlay)
        }
    }

    /// Clears `overlay` to see-through, lets `paint` draw on it with Direct2D, and presents.
    pub fn draw_overlay(&self, overlay: &Overlay, paint: impl FnOnce(&ID2D1DeviceContext)) -> Result<()> {
        // SAFETY: wraps our own swap chain's back buffer for Direct2D; the target is unbound
        // before presenting.
        unsafe {
            let back: IDXGISurface = overlay.swap.GetBuffer(0)?;
            let props = bitmap_props(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, true);
            let target = self.d2d.CreateBitmapFromDxgiSurface(&back, Some(&props))?;
            self.d2d.SetTarget(&target);
            self.d2d.BeginDraw();
            self.d2d.Clear(Some(&D2D1_COLOR_F::default()));
            paint(&self.d2d);
            let drawn = self.d2d.EndDraw(None, None);
            self.d2d.SetTarget(None::<&ID2D1Image>);
            drawn?;
            overlay.swap.Present(0, DXGI_PRESENT(0)).ok()
        }
    }

    /// Name of the adapter drawing, for the manager.
    pub fn adapter_name(&self) -> String {
        self.adapter.as_ref().map_or_else(|| "Microsoft Basic Render Driver (software)".into(), |a| a.name.clone())
    }

    /// Makes the back buffer `scale` times the monitor size; composition stretches it back.
    fn fit_buffer(&self, surface: &Surface, scale: f32) -> Result<()> {
        let (w, h) = surface.size;
        let want = (((w as f32 * scale).round() as u32).clamp(1, w), ((h as f32 * scale).round() as u32).clamp(1, h));
        if want == surface.buffer.get() {
            return Ok(());
        }
        // SAFETY: no view of the old buffers outlives a draw call, so they can be resized.
        unsafe {
            surface.swap.ResizeBuffers(2, want.0, want.1, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0))?;
            let m = DXGI_MATRIX_3X2_F { _11: w as f32 / want.0 as f32, _22: h as f32 / want.1 as f32, ..Default::default() };
            surface.swap.cast::<IDXGISwapChain2>()?.SetMatrixTransform(&m)?;
        }
        surface.buffer.set(want);
        Ok(())
    }

    /// Direct3D drawing into `surface` at `scale` of its size: `paint(context, target, w, h)`, then present.
    pub fn draw_3d(
        &self,
        surface: &Surface,
        scale: f32,
        paint: impl FnOnce(&ID3D11DeviceContext, &ID3D11RenderTargetView, u32, u32) -> Result<()>,
    ) -> Result<()> {
        self.fit_buffer(surface, scale)?;
        let (w, h) = surface.buffer.get();
        // SAFETY: a render target view of our own swap chain's back buffer, released before presenting.
        unsafe {
            let back: ID3D11Texture2D = surface.swap.GetBuffer(0)?;
            let mut rtv = None;
            self.device.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
            let rtv = rtv.ok_or_else(|| Error::from(E_FAIL))?;
            paint(&self.device.GetImmediateContext()?, &rtv, w, h)?;
            drop(rtv);
            surface.swap.Present(0, DXGI_PRESENT(0)).ok()
        }
    }

    /// Clears `surface` to black, draws `picture` (if any) where its placement says, and presents.
    pub fn draw(&self, surface: &Surface, picture: Option<(&ID2D1Bitmap1, Placement)>) -> Result<()> {
        self.fit_buffer(surface, 1.0)?;
        // SAFETY: wraps our own swap chain's current back buffer for Direct2D, then presents it.
        unsafe {
            let back: IDXGISurface = surface.swap.GetBuffer(0)?;
            let props = bitmap_props(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, false);
            let target = self.d2d.CreateBitmapFromDxgiSurface(&back, Some(&props))?;
            self.paint(&target, picture)?;
            surface.swap.Present(0, DXGI_PRESENT(0)).ok()
        }
    }

    /// Black everywhere, then the `source` part of `bitmap` stretched over `dest`.
    fn paint(&self, target: &ID2D1Bitmap1, picture: Option<(&ID2D1Bitmap1, Placement)>) -> Result<()> {
        // SAFETY: Direct2D drawing on our own context; the target is unbound before returning.
        unsafe {
            self.d2d.SetTarget(target);
            self.d2d.BeginDraw();
            self.d2d.Clear(Some(&BLACK));
            if let Some((bitmap, p)) = picture
                && p.dest.width > 0
                && p.dest.height > 0
            {
                let size = bitmap.GetPixelSize();
                let (w, h) = (f64::from(size.width), f64::from(size.height));
                let src = D2D_RECT_F {
                    left: (p.source.left * w) as f32,
                    top: (p.source.top * h) as f32,
                    right: (p.source.right * w) as f32,
                    bottom: (p.source.bottom * h) as f32,
                };
                let d = p.dest;
                let dst = D2D_RECT_F {
                    left: d.x as f32,
                    top: d.y as f32,
                    right: (d.x + d.width) as f32,
                    bottom: (d.y + d.height) as f32,
                };
                self.d2d.DrawBitmap(bitmap, Some(&dst), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, Some(&src), None);
            }
            let drawn = self.d2d.EndDraw(None, None);
            self.d2d.SetTarget(None::<&ID2D1Image>);
            drawn
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // SAFETY: every media engine was dropped before the Gpu (see field order in App).
        unsafe {
            let _ = MFShutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
    use windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_NONE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
        D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, ID3D11Texture2D,
    };
    use wf_fit::{Fit, Size};

    const W: u32 = 64;
    const H: u32 = 32;

    fn texture(gpu: &Gpu, staging: bool) -> ID3D11Texture2D {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: W,
            Height: H,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: if staging { D3D11_USAGE_STAGING } else { D3D11_USAGE_DEFAULT },
            BindFlags: if staging { 0 } else { D3D11_BIND_RENDER_TARGET.0 as u32 },
            CPUAccessFlags: if staging { D3D11_CPU_ACCESS_READ.0 as u32 } else { 0 },
            ..Default::default()
        };
        let mut t = None;
        // SAFETY: creates a texture on our device into a local out-pointer.
        unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut t)) }.unwrap();
        t.unwrap()
    }

    /// Paints a white square with `fit` into a 64x32 target and reads the pixels back.
    fn paint_square(gpu: &Gpu, fit: Fit) -> Vec<u8> {
        let target_tex = texture(gpu, false);
        // SAFETY: test-only GPU calls on objects created here; the mapped pointer is read
        // within its row pitch before Unmap.
        unsafe {
            let props = bitmap_props(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, false);
            let target = gpu.d2d.CreateBitmapFromDxgiSurface(&target_tex.cast::<IDXGISurface>().unwrap(), Some(&props)).unwrap();
            let white = [255u8; 4 * 4];
            let square = gpu
                .d2d
                .CreateBitmap(D2D_SIZE_U { width: 2, height: 2 }, Some(white.as_ptr().cast()), 8, &bitmap_props(D2D1_BITMAP_OPTIONS_NONE, true))
                .unwrap();
            let placement = wf_fit::place(Size::new(2, 2), Size::new(W as i32, H as i32), fit);
            gpu.paint(&target, Some((&square, placement))).unwrap();

            let staging = texture(gpu, true);
            let ctx = gpu.device.GetImmediateContext().unwrap();
            ctx.CopyResource(&staging, &target_tex);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map)).unwrap();
            let mut out = Vec::with_capacity((W * H * 4) as usize);
            for y in 0..H as usize {
                let row = std::slice::from_raw_parts((map.pData as *const u8).add(y * map.RowPitch as usize), (W * 4) as usize);
                out.extend_from_slice(row);
            }
            ctx.Unmap(&staging, 0);
            out
        }
    }

    fn blue_at(px: &[u8], x: u32, y: u32) -> u8 {
        px[((y * W + x) * 4) as usize]
    }

    #[test]
    fn contain_draws_the_picture_with_black_bars() {
        let Ok(gpu) = Gpu::new(wf_quality::GpuPolicy::Auto) else { return eprintln!("no hardware GPU; skipped") };
        let px = paint_square(&gpu, Fit::Contain);
        // A square on a 2:1 target: 32 px wide in the middle, black on both sides.
        assert_eq!(blue_at(&px, 2, 16), 0, "left bar is black");
        assert_eq!(blue_at(&px, 61, 16), 0, "right bar is black");
        assert_eq!(blue_at(&px, 32, 16), 255, "picture in the middle");
        let px = paint_square(&gpu, Fit::Stretch);
        assert_eq!((blue_at(&px, 2, 16), blue_at(&px, 61, 16)), (255, 255), "stretch fills the target");
    }
}
