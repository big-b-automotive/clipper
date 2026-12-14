//! D3D11 plumbing: device, video-processor scalers and the feature readback.
//! `unsafe` is confined to these thin wrappers.

use crate::features::{FeatureExtractor, THUMB_H, THUMB_W, luma_from_bgra};
use anyhow::{Context, Result};
use clipper_core::types::VideoFeat;
use parking_lot::Mutex;
use std::{mem::ManuallyDrop, sync::Arc};
use windows::{
    Win32::{
        Foundation::{HMODULE, RECT},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1},
            Direct3D11::*,
            Dxgi::Common::*,
        },
    },
    core::Interface,
};

#[derive(Clone)]
pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
}

pub fn create_device() -> Result<Gpu> {
    let (mut device, mut context) = (None, None);
    // SAFETY: out-pointers are valid for the call.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .context("D3D11CreateDevice")?;
    }
    let device = device.context("no D3D11 device")?;
    let context = context.context("no D3D11 context")?;
    // The capture callback, the pacing thread and the encoder's own threads all share this
    // device, so its immediate context must serialize calls.
    let mt: ID3D11Multithread = device.cast()?;
    // SAFETY: plain COM call.
    unsafe {
        let _ = mt.SetMultithreadProtected(true);
    }
    Ok(Gpu { device, context })
}

pub fn create_texture(
    gpu: &Gpu,
    w: u32,
    h: u32,
    format: DXGI_FORMAT,
    bind: D3D11_BIND_FLAG,
    usage: D3D11_USAGE,
    cpu: D3D11_CPU_ACCESS_FLAG,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: usage,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: cpu.0 as u32,
        MiscFlags: 0,
    };
    let mut tex = None;
    // SAFETY: desc outlives the call; no initial data.
    unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut tex)) }
        .with_context(|| format!("CreateTexture2D {w}x{h} {format:?}"))?;
    tex.context("no texture")
}

/// D3D11_VIDEO_PROCESSOR_COLOR_SPACE bitfield: Usage:1, RGB_Range:1, YCbCr_Matrix:1,
/// YCbCr_xvYCC:1, Nominal_Range:2.
const fn color_space(
    rgb_full: bool,
    bt709: bool,
    nominal: u32,
) -> D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
    let mut bits = 0u32;
    if !rgb_full {
        bits |= 1 << 1; // RGB_Range 1 = limited
    }
    if bt709 {
        bits |= 1 << 2;
    }
    bits |= nominal << 4;
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: bits }
}

/// The largest centered `(x, y, width, height)` inside `out` with the shape of `src`,
/// on even pixels as NV12 needs.
fn letterbox(src: (u32, u32), out: (u32, u32)) -> (u32, u32, u32, u32) {
    let (sw, sh) = (u64::from(src.0.max(1)), u64::from(src.1.max(1)));
    let (ow, oh) = (u64::from(out.0), u64::from(out.1));
    let (w, h) = if sw * oh >= sh * ow {
        (ow, (sh * ow / sw).max(2))
    } else {
        ((sw * oh / sh).max(2), oh)
    };
    let even = |v: u64| (v as u32) & !1;
    (even((ow - w) / 2), even((oh - h) / 2), even(w), even(h))
}

/// A video processor that scales (and optionally converts) one fixed input texture.
pub struct Scaler {
    vctx: ID3D11VideoContext,
    vdev: ID3D11VideoDevice,
    enumerator: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    input: ID3D11VideoProcessorInputView,
}

pub struct OutView(ID3D11VideoProcessorOutputView);

impl Scaler {
    /// `nv12_out` selects BT.709 limited-range YCbCr output; otherwise full-range RGB.
    pub fn new(
        gpu: &Gpu,
        src: &ID3D11Texture2D,
        (sw, sh): (u32, u32),
        (ow, oh): (u32, u32),
        nv12_out: bool,
    ) -> Result<Self> {
        let vdev: ID3D11VideoDevice = gpu.device.cast().context("no ID3D11VideoDevice")?;
        let vctx: ID3D11VideoContext = gpu.context.cast().context("no ID3D11VideoContext")?;
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputWidth: sw,
            InputHeight: sh,
            OutputWidth: ow,
            OutputHeight: oh,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            ..Default::default()
        };
        // SAFETY: all descriptors/pointers are valid for each call; views keep the resources alive.
        unsafe {
            let enumerator = vdev
                .CreateVideoProcessorEnumerator(&desc)
                .context("vp enumerator")?;
            let vp = vdev.CreateVideoProcessor(&enumerator, 0).context("vp")?;
            let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };
            let mut input = None;
            vdev.CreateVideoProcessorInputView(src, &enumerator, &in_desc, Some(&mut input))
                .context("vp input view")?;
            let input = input.context("no input view")?;

            // Capture frames are sRGB-ish full-range RGB. The output is tagged BT.709 limited
            // in the encoder, so the converter must produce exactly that.
            vctx.VideoProcessorSetStreamColorSpace(&vp, 0, &color_space(true, true, 0));
            if nv12_out {
                vctx.VideoProcessorSetOutputColorSpace(&vp, &color_space(true, true, 1));
            } else {
                vctx.VideoProcessorSetOutputColorSpace(&vp, &color_space(true, true, 0));
            }
            // Skip the driver's "enhancement" passes; they cost GPU time and alter colors.
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            let src_rect = RECT {
                left: 0,
                top: 0,
                right: sw as i32,
                bottom: sh as i32,
            };
            let whole = RECT {
                left: 0,
                top: 0,
                right: ow as i32,
                bottom: oh as i32,
            };
            // The video keeps its size when another screen or resolution takes over, so bars
            // fill what the picture does not. Feature thumbnails are stretched instead.
            let dst_rect = if nv12_out {
                let (x, y, w, h) = letterbox((sw, sh), (ow, oh));
                RECT {
                    left: x as i32,
                    top: y as i32,
                    right: (x + w) as i32,
                    bottom: (y + h) as i32,
                }
            } else {
                whole
            };
            // Black, as RGBA.
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    RGBA: D3D11_VIDEO_COLOR_RGBA {
                        R: 0.0,
                        G: 0.0,
                        B: 0.0,
                        A: 1.0,
                    },
                },
            };
            vctx.VideoProcessorSetOutputBackgroundColor(&vp, false, &black);
            vctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&src_rect));
            vctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&dst_rect));
            vctx.VideoProcessorSetOutputTargetRect(&vp, true, Some(&whole));
            Ok(Self {
                vctx,
                vdev,
                enumerator,
                vp,
                input,
            })
        }
    }

    pub fn output_view(&self, tex: &ID3D11Texture2D) -> Result<OutView> {
        let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut v = None;
        // SAFETY: valid descriptor and resources.
        unsafe {
            self.vdev
                .CreateVideoProcessorOutputView(tex, &self.enumerator, &desc, Some(&mut v))?;
        }
        Ok(OutView(v.context("no output view")?))
    }

    pub fn blt(&self, out: &OutView) -> Result<()> {
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: ManuallyDrop::new(Some(self.input.clone())),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        };
        // SAFETY: the stream borrows one cloned COM ref which we release right after the call;
        // the struct is ManuallyDrop-wrapped by the bindings so it would otherwise leak.
        let r = unsafe {
            let r = self
                .vctx
                .VideoProcessorBlt(&self.vp, &out.0, 0, std::slice::from_ref(&stream));
            ManuallyDrop::drop(&mut stream.pInputSurface);
            r
        };
        r.context("VideoProcessorBlt")
    }
}

/// Feature sampling: downscale to a thumbnail on the GPU, read it back one sample later
/// without waiting, and run the pure feature math.
pub struct FeatureSampler {
    scaler: Scaler,
    small: ID3D11Texture2D,
    view: OutView,
    staging: ID3D11Texture2D,
    pending: bool,
    due: bool,
    extractor: FeatureExtractor,
    luma: Vec<u8>,
    out: Arc<Mutex<VideoFeat>>,
}

impl FeatureSampler {
    pub fn new(
        gpu: &Gpu,
        src: &ID3D11Texture2D,
        size: (u32, u32),
        out: Arc<Mutex<VideoFeat>>,
    ) -> Result<Self> {
        let (w, h) = (THUMB_W as u32, THUMB_H as u32);
        let scaler = Scaler::new(gpu, src, size, (w, h), false)?;
        let small = create_texture(
            gpu,
            w,
            h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_RENDER_TARGET,
            D3D11_USAGE_DEFAULT,
            D3D11_CPU_ACCESS_FLAG(0),
        )?;
        let staging = create_texture(
            gpu,
            w,
            h,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_FLAG(0),
            D3D11_USAGE_STAGING,
            D3D11_CPU_ACCESS_READ,
        )?;
        let view = scaler.output_view(&small)?;
        Ok(Self {
            scaler,
            small,
            view,
            staging,
            pending: false,
            due: false,
            extractor: FeatureExtractor::default(),
            luma: Vec::new(),
            out,
        })
    }

    /// Call once per tick. `sample_due` is true on the ticks where a new sample should start.
    pub fn tick(&mut self, gpu: &Gpu, sample_due: bool) {
        self.due |= sample_due;
        if self.pending {
            self.try_read(gpu);
        }
        if self.due && !self.pending && self.scaler.blt(&self.view).is_ok() {
            // SAFETY: both textures have identical desc apart from usage/bind.
            unsafe { gpu.context.CopyResource(&self.staging, &self.small) };
            self.pending = true;
            self.due = false;
        }
    }

    fn try_read(&mut self, gpu: &Gpu) {
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        // DO_NOT_WAIT: if the copy has not finished we try again next tick instead of stalling.
        // SAFETY: staging is a CPU-readable texture; the mapped slice is only used before Unmap.
        let mapped = unsafe {
            gpu.context.Map(
                &self.staging,
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                Some(&mut m),
            )
        };
        if mapped.is_err() {
            return;
        }
        let pitch = m.RowPitch as usize;
        // SAFETY: the mapping spans RowPitch * height bytes.
        let data = unsafe { std::slice::from_raw_parts(m.pData as *const u8, pitch * THUMB_H) };
        luma_from_bgra(data, pitch, THUMB_W, THUMB_H, &mut self.luma);
        // SAFETY: matches the successful Map above; `data` is not used afterwards.
        unsafe { gpu.context.Unmap(&self.staging, 0) };
        *self.out.lock() = self.extractor.update(&self.luma);
        self.pending = false;
    }
}

#[cfg(test)]
mod tests {
    use super::letterbox;

    #[test]
    fn keeps_the_shape_and_centers() {
        assert_eq!(letterbox((3840, 2160), (1920, 1080)), (0, 0, 1920, 1080));
        assert_eq!(letterbox((3440, 1440), (1920, 1080)), (0, 138, 1920, 802));
        assert_eq!(letterbox((1080, 1920), (1920, 1080)), (656, 0, 606, 1080));
    }
}
