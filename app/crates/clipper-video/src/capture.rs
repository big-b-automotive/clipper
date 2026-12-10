//! Windows.Graphics.Capture of one window into a single "latest frame" texture.

use crate::{
    Target,
    gpu::{Gpu, create_texture},
};
use anyhow::{Context, Result, bail};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use windows::{
    Foundation::TypedEventHandler,
    Graphics::{
        Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::HWND,
        Graphics::{
            Direct3D11::*,
            Dxgi::{Common::DXGI_FORMAT_B8G8R8A8_UNORM, IDXGIDevice},
            Gdi::HMONITOR,
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
        },
    },
    core::{IInspectable, Interface},
};

/// Size changes beyond this (pixels, either axis) need a restart. A few pixels of jitter
/// happen while a window is being dragged and are harmless.
const SIZE_TOLERANCE: i32 = 8;

/// What `Capture::resume` found.
pub enum Resume {
    Live,
    /// The target no longer matches the texture, so everything built on it must be rebuilt.
    SizeChanged,
}

pub struct Capture {
    pub latest: ID3D11Texture2D,
    pub size: (u32, u32),
    pub has_frame: Arc<AtomicBool>,
    /// Set by the capture callbacks when the target closed or changed size.
    pub lost: Arc<AtomicBool>,
    rtv: ID3D11RenderTargetView,
    live: Option<Live>,
}

/// One running Windows.Graphics.Capture session.
struct Live {
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    tokens: (i64, i64),
}

fn create_item(target: Target) -> Result<GraphicsCaptureItem> {
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    // SAFETY: handles are only used as identifiers; invalid ones yield an error.
    match target {
        Target::Window(h) => unsafe { interop.CreateForWindow(HWND(h as *mut _)) }
            .context("cannot capture this window"),
        Target::Monitor(m) => unsafe { interop.CreateForMonitor(HMONITOR(m as *mut _)) }
            .context("cannot capture this display"),
    }
}

fn differs(a: SizeInt32, b: (u32, u32)) -> bool {
    (a.Width - b.0 as i32).abs() > SIZE_TOLERANCE || (a.Height - b.1 as i32).abs() > SIZE_TOLERANCE
}

impl Capture {
    pub fn start(gpu: &Gpu, target: Target) -> Result<Self> {
        let item = create_item(target)?;
        let size = item.Size()?;
        if size.Width <= 0 || size.Height <= 0 {
            bail!("window has no size ({}x{})", size.Width, size.Height);
        }
        let latest = create_texture(
            gpu,
            size.Width as u32,
            size.Height as u32,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
            D3D11_USAGE_DEFAULT,
            D3D11_CPU_ACCESS_FLAG(0),
        )?;
        let mut rtv = None;
        // SAFETY: `latest` was created with the render-target bind flag on this device.
        unsafe {
            gpu.device
                .CreateRenderTargetView(&latest, None, Some(&mut rtv))?
        };
        let mut cap = Self {
            latest,
            size: (size.Width as u32, size.Height as u32),
            has_frame: Arc::new(AtomicBool::new(false)),
            lost: Arc::new(AtomicBool::new(false)),
            rtv: rtv.context("no render target view")?,
            live: None,
        };
        cap.live = Some(cap.start_live(gpu, item, size)?);
        Ok(cap)
    }

    fn start_live(&self, gpu: &Gpu, item: GraphicsCaptureItem, size: SizeInt32) -> Result<Live> {
        let dxgi: IDXGIDevice = gpu.device.cast()?;
        // SAFETY: dxgi is a live device.
        let winrt_dev: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        // Free-threaded pool: frames arrive on a pool thread and we only keep the newest one
        // (copied into `latest`), so nothing queues up behind a slow consumer.
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_dev,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )?;
        let (ctx, dst, flag, lost) = (
            gpu.context.clone(),
            self.latest.clone(),
            self.has_frame.clone(),
            self.lost.clone(),
        );
        let t_frame = pool.FrameArrived(&TypedEventHandler::new(
            move |p: windows::core::Ref<Direct3D11CaptureFramePool>, _| {
                let Some(p) = p.as_ref() else { return Ok(()) };
                let frame = p.TryGetNextFrame()?;
                let cs = frame.ContentSize()?;
                if (cs.Width - size.Width).abs() > SIZE_TOLERANCE
                    || (cs.Height - size.Height).abs() > SIZE_TOLERANCE
                {
                    lost.store(true, Ordering::Release);
                    return Ok(());
                }
                let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
                // SAFETY: the surface is a D3D11 texture on our device.
                let tex: ID3D11Texture2D = unsafe { access.GetInterface()? };
                // SAFETY: same format and size as `dst` (pool was created at this size).
                unsafe { ctx.CopyResource(&dst, &tex) };
                flag.store(true, Ordering::Release);
                // Hand the buffer back to the pool right away.
                let _ = frame.Close();
                Ok(())
            },
        ))?;
        let lost = self.lost.clone();
        let t_closed = item.Closed(&TypedEventHandler::new(
            move |_: windows::core::Ref<GraphicsCaptureItem>,
                  _: windows::core::Ref<IInspectable>| {
                lost.store(true, Ordering::Release);
                Ok(())
            },
        ))?;
        let session = pool.CreateCaptureSession(&item)?;
        // Both are best-effort: older builds lack the border toggle.
        let _ = session.SetIsCursorCaptureEnabled(true);
        if let Err(e) = session.SetIsBorderRequired(false) {
            tracing::debug!("cannot hide capture border: {e}");
        }
        session.StartCapture().context("StartCapture")?;
        Ok(Live {
            item,
            pool,
            session,
            tokens: (t_frame, t_closed),
        })
    }

    pub fn is_live(&self) -> bool {
        self.live.is_some()
    }

    /// Stops capturing and leaves black behind, so the encoder keeps getting frames.
    pub fn pause(&mut self, gpu: &Gpu) {
        if let Some(l) = self.live.take() {
            l.stop();
        }
        self.lost.store(false, Ordering::Release);
        // SAFETY: `rtv` views `latest`, both on this device.
        unsafe {
            gpu.context
                .ClearRenderTargetView(&self.rtv, &[0.0, 0.0, 0.0, 1.0])
        };
    }

    /// Starts capturing `target` into the existing texture, if it still fits.
    pub fn resume(&mut self, gpu: &Gpu, target: Target) -> Result<Resume> {
        let item = create_item(target)?;
        let size = item.Size()?;
        if size.Width <= 0 || size.Height <= 0 {
            bail!("window has no size ({}x{})", size.Width, size.Height);
        }
        if differs(size, self.size) {
            return Ok(Resume::SizeChanged);
        }
        self.lost.store(false, Ordering::Release);
        self.live = Some(self.start_live(gpu, item, size)?);
        Ok(Resume::Live)
    }

    pub fn stop(mut self) {
        if let Some(l) = self.live.take() {
            l.stop();
        }
    }
}

impl Live {
    fn stop(self) {
        let _ = self.pool.RemoveFrameArrived(self.tokens.0);
        let _ = self.item.RemoveClosed(self.tokens.1);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
