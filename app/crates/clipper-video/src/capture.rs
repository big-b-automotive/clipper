//! Windows.Graphics.Capture of one window into a single "latest frame" texture.

use crate::{
    Fail, Target,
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

pub struct Capture {
    pub latest: ID3D11Texture2D,
    pub size: (u32, u32),
    pub has_frame: Arc<AtomicBool>,
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    tokens: (i64, i64),
}

impl Capture {
    pub fn start(gpu: &Gpu, target: Target, fail: Arc<Fail>) -> Result<Self> {
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        // SAFETY: handles are only used as identifiers; invalid ones yield an error.
        let item: GraphicsCaptureItem = match target {
            Target::Window(h) => unsafe { interop.CreateForWindow(HWND(h as *mut _)) }
                .context("cannot capture this window")?,
            Target::Monitor(m) => unsafe { interop.CreateForMonitor(HMONITOR(m as *mut _)) }
                .context("cannot capture this display")?,
        };
        let size = item.Size()?;
        if size.Width <= 0 || size.Height <= 0 {
            bail!("window has no size ({}x{})", size.Width, size.Height);
        }
        let dxgi: IDXGIDevice = gpu.device.cast()?;
        // SAFETY: dxgi is a live device.
        let winrt_dev: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;

        let latest = create_texture(
            gpu,
            size.Width as u32,
            size.Height as u32,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
            D3D11_USAGE_DEFAULT,
            D3D11_CPU_ACCESS_FLAG(0),
        )?;
        let has_frame = Arc::new(AtomicBool::new(false));

        // Free-threaded pool: frames arrive on a pool thread and we only keep the newest one
        // (copied into `latest`), so nothing queues up behind a slow consumer.
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_dev,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )?;
        let (ctx, dst, flag, f2) = (
            gpu.context.clone(),
            latest.clone(),
            has_frame.clone(),
            fail.clone(),
        );
        let t_frame = pool.FrameArrived(&TypedEventHandler::new(
            move |p: windows::core::Ref<Direct3D11CaptureFramePool>, _| {
                let Some(p) = p.as_ref() else { return Ok(()) };
                let frame = p.TryGetNextFrame()?;
                let cs = frame.ContentSize()?;
                if (cs.Width - size.Width).abs() > SIZE_TOLERANCE
                    || (cs.Height - size.Height).abs() > SIZE_TOLERANCE
                {
                    f2.set(format!(
                        "capture size changed from {}x{} to {}x{}",
                        size.Width, size.Height, cs.Width, cs.Height
                    ));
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
        let f3 = fail.clone();
        let t_closed = item.Closed(&TypedEventHandler::new(
            move |_: windows::core::Ref<GraphicsCaptureItem>,
                  _: windows::core::Ref<IInspectable>| {
                f3.set("capture target closed".into());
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
        Ok(Self {
            latest,
            size: (size.Width as u32, size.Height as u32),
            has_frame,
            item,
            pool,
            session,
            tokens: (t_frame, t_closed),
        })
    }

    pub fn stop(self) {
        let _ = self.pool.RemoveFrameArrived(self.tokens.0);
        let _ = self.item.RemoveClosed(self.tokens.1);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
