//! The toast ("Clip saved", or a low disk warning): a small layered window drawn with Direct2D/DirectWrite into a
//! premultiplied-alpha DIB, so edges and text are antialiased and the card can fade.
//! It never takes focus or clicks, is hidden from alt-tab, and is excluded from screen capture
//! so it cannot appear in a recording.

use crate::{detect::Rect, shared::ToastKind};
use anyhow::{Context, anyhow};
use std::{cell::RefCell, ffi::c_void, time::Instant};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::{
            Direct2D::{
                Common::{
                    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
                },
                D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
                D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
                D2D1_LINE_JOIN_ROUND, D2D1_RENDER_TARGET_PROPERTIES,
                D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE,
                D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
                D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1Factory,
                ID2D1SolidColorBrush,
            },
            DirectWrite::{
                DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TRIMMING,
                DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
                DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::{
                AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
                CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HDC,
                HGDIOBJ, SelectObject,
            },
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, HWND_TOPMOST, KillTimer, RegisterClassExW, SW_HIDE,
            SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetTimer,
            SetWindowDisplayAffinity, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow,
            WINDOW_DISPLAY_AFFINITY, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
    core::{PCWSTR, w},
};
use windows_numerics::Vector2;

// Layout in DIPs. The margin leaves room for the drop shadow.
const CARD_W: f32 = 300.0;
const CARD_H: f32 = 80.0;
const MARGIN: f32 = 18.0;
const EDGE: f32 = 24.0;

const SAVED_MS: f32 = 2500.0;
/// A warning has to be read, not just noticed.
const WARN_MS: f32 = 7000.0;
const FADE_IN_MS: f32 = 240.0;
const FADE_OUT_MS: f32 = 320.0;
const SLIDE_DIP: f32 = 14.0;
const TIMER_ID: usize = 1;
const WDA_EXCLUDEFROMCAPTURE: u32 = 0x11;

struct Gfx {
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
}

fn gfx() -> anyhow::Result<Gfx> {
    // SAFETY: plain factory creation.
    unsafe {
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
            .context("create Direct2D factory")?;
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
            .context("create DirectWrite factory")?;
        Ok(Gfx { d2d, dw })
    }
}

/// A rendered toast: a top-down 32-bit premultiplied DIB selected into a memory DC.
pub struct Card {
    hdc: HDC,
    bmp: windows::Win32::Graphics::Gdi::HBITMAP,
    old: HGDIOBJ,
    bits: *mut c_void,
    pub w: i32,
    pub h: i32,
}

impl Card {
    fn new(w: i32, h: i32) -> anyhow::Result<Self> {
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                // Negative: top-down rows.
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: standard DIB section creation; resources are released in Drop.
        unsafe {
            let hdc = CreateCompatibleDC(None);
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(hdc), &bi, DIB_RGB_COLORS, &mut bits, None, 0)
                .context("create DIB")?;
            if bits.is_null() {
                let _ = DeleteObject(bmp.into());
                let _ = DeleteDC(hdc);
                return Err(anyhow!("DIB has no pixels"));
            }
            let old = SelectObject(hdc, bmp.into());
            Ok(Self {
                hdc,
                bmp,
                old,
                bits,
                w,
                h,
            })
        }
    }

    /// BGRA, premultiplied, top-down.
    pub fn pixels(&self) -> &[u8] {
        // SAFETY: the DIB owns `w*h*4` bytes for as long as `self` lives.
        unsafe {
            std::slice::from_raw_parts(self.bits.cast::<u8>(), (self.w * self.h * 4) as usize)
        }
    }
}

impl Drop for Card {
    fn drop(&mut self) {
        // SAFETY: we created these and nothing else uses them.
        unsafe {
            SelectObject(self.hdc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.hdc);
        }
    }
}

fn col(hex: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xff) as f32 / 255.0,
        g: ((hex >> 8) & 0xff) as f32 / 255.0,
        b: (hex & 0xff) as f32 / 255.0,
        a,
    }
}

fn rect(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: l,
        top: t,
        right: r,
        bottom: b,
    }
}

fn text_format(
    g: &Gfx,
    family: PCWSTR,
    weight: DWRITE_FONT_WEIGHT,
    size: f32,
) -> anyhow::Result<IDWriteTextFormat> {
    // SAFETY: COM calls on live objects.
    unsafe {
        let f =
            g.dw.CreateTextFormat(
                family,
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-us"),
            )
            .context("create text format")?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        // Long game names end in an ellipsis instead of running off the card.
        if let Ok(sign) = g.dw.CreateEllipsisTrimmingSign(&f) {
            let trim = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                ..Default::default()
            };
            let _ = f.SetTrimming(&trim, &sign);
        }
        Ok(f)
    }
}

/// Title and subtitle.
pub fn words(kind: ToastKind) -> (&'static str, String) {
    match kind {
        ToastKind::Saved => ("Clip saved", "Nice. Clipped.".into()),
        ToastKind::LowDisk(b) => (
            "Not enough disk space",
            if b < 1 << 30 {
                format!("Only {} MB is free. Make some room.", b >> 20)
            } else {
                format!(
                    "Only {:.1} GB is free. Make some room.",
                    b as f64 / f64::from(1 << 30)
                )
            },
        ),
    }
}

pub struct Text<'a> {
    pub warn: bool,
    pub title: &'a str,
    pub sub: &'a str,
    pub game: &'a str,
}

/// Draws the card at `scale` (1.0 = 96 dpi).
pub fn render(scale: f32, text: &Text) -> anyhow::Result<Card> {
    let g = gfx()?;
    let w = ((CARD_W + 2.0 * MARGIN) * scale).ceil() as i32;
    let h = ((CARD_H + 2.0 * MARGIN) * scale).ceil() as i32;
    let card = Card::new(w, h)?;
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        // Drawing in DIPs lets one code path serve every monitor scale.
        dpiX: 96.0 * scale,
        dpiY: 96.0 * scale,
        usage: D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    // SAFETY: COM drawing calls on objects created here; the DC stays selected for the draw.
    unsafe {
        let rt = g
            .d2d
            .CreateDCRenderTarget(&props)
            .context("create render target")?;
        rt.BindDC(
            card.hdc,
            &RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
        )
        .context("bind DC")?;
        // ClearType needs an opaque target; grayscale keeps edges clean over the alpha.
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let brush = |hex: u32, a: f32| -> anyhow::Result<ID2D1SolidColorBrush> {
            Ok(rt.CreateSolidColorBrush(&col(hex, a), None)?)
        };

        rt.BeginDraw();
        rt.Clear(Some(&col(0x000000, 0.0)));

        let (x0, y0, x1, y1) = (MARGIN, MARGIN, MARGIN + CARD_W, MARGIN + CARD_H);
        // Soft shadow: stacked translucent rounded rects, widest and faintest first.
        let shadow = brush(0x000000, 0.05)?;
        for i in 0..9 {
            let s = (9 - i) as f32;
            let rr = D2D1_ROUNDED_RECT {
                rect: rect(x0 - s, y0 - s + 5.0, x1 + s, y1 + s + 5.0),
                radiusX: 14.0 + s,
                radiusY: 14.0 + s,
            };
            rt.FillRoundedRectangle(&rr, &shadow);
        }

        let body = D2D1_ROUNDED_RECT {
            rect: rect(x0, y0, x1, y1),
            radiusX: 14.0,
            radiusY: 14.0,
        };
        rt.FillRoundedRectangle(&body, &brush(0x16161d, 0.97)?);
        let edge = D2D1_ROUNDED_RECT {
            rect: rect(x0 + 0.5, y0 + 0.5, x1 - 0.5, y1 - 0.5),
            radiusX: 13.5,
            radiusY: 13.5,
        };
        rt.DrawRoundedRectangle(&edge, &brush(0xffffff, 0.09)?, 1.0, None);

        // Badge with a check mark.
        let (cx, cy) = (x0 + 14.0 + 21.0, (y0 + y1) / 2.0);
        let ring = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: 25.0,
            radiusY: 25.0,
        };
        let accent = if text.warn { 0xc98a1b } else { 0x7c5cff };
        rt.FillEllipse(&ring, &brush(accent, 0.16)?);
        let disc = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: 21.0,
            radiusY: 21.0,
        };
        rt.FillEllipse(&disc, &brush(accent, 1.0)?);
        let style = g.d2d.CreateStrokeStyle(
            &D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 1.0,
                ..Default::default()
            },
            None,
        )?;
        let white = brush(0xffffff, 1.0)?;
        let p = |x: f32, y: f32| Vector2 {
            X: cx + x,
            Y: cy + y,
        };
        if text.warn {
            rt.DrawLine(p(0.0, -8.0), p(0.0, 1.5), &white, 3.0, &style);
            rt.DrawLine(p(0.0, 7.5), p(0.0, 7.6), &white, 3.6, &style);
        } else {
            rt.DrawLine(p(-7.5, 0.5), p(-2.5, 5.5), &white, 3.0, &style);
            rt.DrawLine(p(-2.5, 5.5), p(7.5, -5.0), &white, 3.0, &style);
        }

        let tx = cx + 21.0 + 16.0;
        let title = text_format(
            &g,
            w!("Segoe UI Variable Display"),
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            16.0,
        )?;
        let sub = text_format(
            &g,
            w!("Segoe UI Variable Text"),
            DWRITE_FONT_WEIGHT_NORMAL,
            12.5,
        )?;
        let small = text_format(
            &g,
            w!("Segoe UI Variable Text"),
            DWRITE_FONT_WEIGHT_NORMAL,
            11.0,
        )?;
        let line = |s: &str, f: &IDWriteTextFormat, t: f32, b: f32, color: ID2D1SolidColorBrush| {
            let u: Vec<u16> = s.encode_utf16().collect();
            rt.DrawText(
                &u,
                f,
                &rect(tx, t, x1 - 16.0, b),
                &color,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        };
        line(
            text.title,
            &title,
            y0 + 11.0,
            y0 + 35.0,
            brush(0xffffff, 1.0)?,
        );
        line(text.sub, &sub, y0 + 35.0, y0 + 54.0, brush(0xb6b6c6, 1.0)?);
        line(
            text.game,
            &small,
            y0 + 54.0,
            y0 + 71.0,
            brush(0x7d7d8f, 1.0)?,
        );

        rt.EndDraw(None, None).context("draw toast")?;
    }
    Ok(card)
}

/// Writes the card over a gradient as a 32-bit BMP, for visual checks without capturing the screen.
pub fn write_preview_bmp(
    path: &std::path::Path,
    scale: f32,
    kind: ToastKind,
) -> anyhow::Result<()> {
    let (title, sub) = words(kind);
    let card = render(
        scale,
        &Text {
            title,
            sub: &sub,
            game: "Hades II",
            warn: kind != ToastKind::Saved,
        },
    )?;
    let (w, h) = (card.w as usize, card.h as usize);
    let src = card.pixels();
    let mut out = Vec::with_capacity(54 + w * h * 4);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((54 + w * h * 4) as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(-(h as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for y in 0..h {
        for x in 0..w {
            // A stand-in game scene: gradient, so transparency and the shadow are visible.
            let bg = [
                (60 + 120 * x / w) as f32,
                (110 + 60 * y / h) as f32,
                (150 - 50 * x / w) as f32,
            ];
            let i = (y * w + x) * 4;
            let a = f32::from(src[i + 3]) / 255.0;
            for c in 0..3 {
                let v = f32::from(src[i + c]) + (1.0 - a) * bg[c];
                out.push(v.clamp(0.0, 255.0) as u8);
            }
            out.push(255);
        }
    }
    std::fs::write(path, out).context("write bmp")
}

struct State {
    hwnd: HWND,
    card: Option<((ToastKind, String, i32), Card)>,
    total_ms: f32,
    started: Instant,
    pos: (i32, i32),
    slide_px: f32,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_TIMER && wp.0 == TIMER_ID {
        tick();
        return LRESULT(0);
    }
    // SAFETY: default handling for everything else.
    unsafe { DefWindowProcW(h, msg, wp, lp) }
}

/// Creates the hidden toast window. `capturable` is only for tests that screenshot it.
pub fn create(capturable: bool) -> anyhow::Result<()> {
    // SAFETY: registers a class and creates a window on this (UI) thread.
    unsafe {
        let inst = GetModuleHandleW(None)?;
        let class = w!("ClipperToast");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: inst.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let h = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            class,
            w!("Clipper toast"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(inst.into()),
            None,
        )
        .context("create toast window")?;
        if !capturable {
            // Unsupported on very old Windows only; a failure just means the toast may be captured.
            if SetWindowDisplayAffinity(h, WINDOW_DISPLAY_AFFINITY(WDA_EXCLUDEFROMCAPTURE)).is_err()
            {
                tracing::warn!("toast could not be excluded from capture");
            }
        }
        STATE.with(|s| {
            *s.borrow_mut() = Some(State {
                hwnd: h,
                card: None,
                total_ms: SAVED_MS,
                started: Instant::now(),
                pos: (0, 0),
                slide_px: 0.0,
            });
        });
    }
    Ok(())
}

/// Shows the toast bottom-right of `work` (the game's monitor work area).
pub fn show(kind: ToastKind, game: &str, work: Rect, scale: f32) {
    let r = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let st = s.as_mut().ok_or_else(|| anyhow!("toast not created"))?;
        let key = (kind, game.to_string(), (scale * 100.0) as i32);
        st.total_ms = if kind == ToastKind::Saved {
            SAVED_MS
        } else {
            WARN_MS
        };
        if st.card.as_ref().is_none_or(|(k, _)| *k != key) {
            let (title, sub) = words(kind);
            let card = render(
                scale,
                &Text {
                    title,
                    sub: &sub,
                    game,
                    warn: kind != ToastKind::Saved,
                },
            )?;
            st.card = Some((key, card));
        }
        let card = &st.card.as_ref().ok_or_else(|| anyhow!("no card"))?.1;
        // The window includes the shadow margin, so the card itself sits EDGE from the corner.
        let x = work.right - card.w + ((MARGIN - EDGE) * scale) as i32;
        let y = work.bottom - card.h + ((MARGIN - EDGE) * scale) as i32;
        st.pos = (x, y);
        st.slide_px = SLIDE_DIP * scale;
        st.started = Instant::now();
        // SAFETY: valid window owned by this thread.
        unsafe {
            let _ = SetWindowPos(
                st.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                card.w,
                card.h,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
            let _ = ShowWindow(st.hwnd, SW_SHOWNOACTIVATE);
            SetTimer(Some(st.hwnd), TIMER_ID, 16, None);
        }
        Ok::<(), anyhow::Error>(())
    });
    match r {
        Ok(()) => tick(),
        Err(e) => tracing::warn!("toast failed: {e:#}"),
    }
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// (alpha 0-1, vertical offset as a fraction of the slide distance) at `ms` into the toast.
pub fn animation(ms: f32, total: f32) -> (f32, f32) {
    if ms < FADE_IN_MS {
        let e = ease_out(ms / FADE_IN_MS);
        (e, 1.0 - e)
    } else if ms > total - FADE_OUT_MS {
        let e = ((ms - (total - FADE_OUT_MS)) / FADE_OUT_MS).clamp(0.0, 1.0);
        // Drifts down slightly while fading, mirroring the entrance.
        (1.0 - e, -0.35 * e)
    } else {
        (1.0, 0.0)
    }
}

fn tick() {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let Some(st) = s.as_mut() else { return };
        let ms = st.started.elapsed().as_secs_f32() * 1000.0;
        // SAFETY: valid window and DC owned by this thread.
        unsafe {
            if ms >= st.total_ms {
                let _ = KillTimer(Some(st.hwnd), TIMER_ID);
                let _ = ShowWindow(st.hwnd, SW_HIDE);
                return;
            }
            let Some((_, card)) = &st.card else { return };
            let (alpha, off) = animation(ms, st.total_ms);
            let pt = POINT {
                x: st.pos.0,
                y: st.pos.1 + (off * st.slide_px) as i32,
            };
            let size = SIZE {
                cx: card.w,
                cy: card.h,
            };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: (alpha * 255.0) as u8,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                st.hwnd,
                None,
                Some(&pt),
                Some(&size),
                Some(card.hdc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animation_fades_in_and_out() {
        assert!(animation(0.0, SAVED_MS).0 < 0.01);
        assert!((animation(1000.0, SAVED_MS).0 - 1.0).abs() < 1e-6);
        assert!(animation(SAVED_MS - 1.0, SAVED_MS).0 < 0.05);
        let (a, off) = animation(100.0, SAVED_MS);
        assert!(a > 0.0 && a < 1.0 && off > 0.0);
    }

    #[test]
    fn card_renders_antialiased_with_transparent_corners() {
        let c = render(
            1.0,
            &Text {
                title: "Clip saved",
                sub: "Nice. Clipped.",
                game: "Test",
                warn: false,
            },
        )
        .expect("render");
        let px = c.pixels();
        assert_eq!(px.len(), (c.w * c.h * 4) as usize);
        // Outer corner is fully transparent; card centre is nearly opaque.
        assert_eq!(px[3], 0);
        let mid = ((c.h / 2 * c.w + c.w - 40) * 4 + 3) as usize;
        assert!(px[mid] > 200, "alpha {}", px[mid]);
        // Partial alpha exists, i.e. edges are antialiased.
        assert!(
            px.as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] > 10 && p[3] < 245)
        );
    }
}
