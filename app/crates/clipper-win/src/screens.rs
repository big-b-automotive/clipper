//! The attached screens: which there are, and a small picture of each.
//! Sizes are real pixels, which needs a per-monitor DPI aware process (both programs are).

use anyhow::{Context, Result};
use std::mem::size_of;
use windows::{
    Win32::{
        Foundation::{LPARAM, RECT},
        Graphics::Gdi::*,
        UI::WindowsAndMessaging::{EDD_GET_DEVICE_INTERFACE_NAME, MONITORINFOF_PRIMARY},
    },
    core::{BOOL, PCWSTR},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    /// The HMONITOR. Windows may hand out another one after any display change.
    pub handle: isize,
    /// Stays the same across restarts and display changes, so it can be saved.
    pub id: String,
    /// Windows' display number (`\\.\DISPLAY2` is 2).
    pub number: u32,
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

fn text(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

fn describe(handle: HMONITOR) -> Option<Screen> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: cbSize says the buffer is the extended struct, which starts with MONITORINFO.
    if !unsafe { GetMonitorInfoW(handle, &mut info.monitorInfo) }.as_bool() {
        return None;
    }
    let device = text(&info.szDevice);
    let mut dd = DISPLAY_DEVICEW {
        cb: size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    // SAFETY: szDevice is null-terminated and `dd` is a sized out-param.
    let found = unsafe {
        EnumDisplayDevicesW(
            PCWSTR(info.szDevice.as_ptr()),
            0,
            &mut dd,
            EDD_GET_DEVICE_INTERFACE_NAME,
        )
    }
    .as_bool();
    let interface = if found {
        text(&dd.DeviceID)
    } else {
        String::new()
    };
    let r = info.monitorInfo.rcMonitor;
    Some(Screen {
        handle: handle.0 as isize,
        number: device
            .trim_start_matches(|c: char| !c.is_ascii_digit())
            .parse()
            .unwrap_or(0),
        id: if interface.is_empty() {
            device
        } else {
            interface
        },
        left: r.left,
        top: r.top,
        width: (r.right - r.left).max(0) as u32,
        height: (r.bottom - r.top).max(0) as u32,
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
    })
}

/// Every attached screen, in Windows' numbering.
pub fn list() -> Vec<Screen> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
        // SAFETY: `out` is the Vec owned by `list` for the length of the enumeration.
        let out = unsafe { &mut *(out.0 as *mut Vec<Screen>) };
        out.extend(describe(m));
        true.into()
    }
    let mut out: Vec<Screen> = Vec::new();
    // SAFETY: the callback only uses the pointer passed here.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out.sort_by_key(|s| s.number);
    out
}

/// A PNG of what the screen shows now, `max_width` pixels wide or less.
pub fn preview_png(screen: &Screen, max_width: u32) -> Result<Vec<u8>> {
    let w = screen.width.min(max_width).max(1);
    let h =
        (u64::from(screen.height) * u64::from(w) / u64::from(screen.width.max(1))).max(1) as u32;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            // Negative: rows run top to bottom.
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: every handle is checked and released below; `bits` covers w * h BGRA pixels
    // for as long as the bitmap lives, and is copied out before it is deleted.
    let mut pixels = unsafe {
        let desktop = GetDC(None);
        let memory = CreateCompatibleDC(Some(desktop));
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(desktop), &info, DIB_RGB_COLORS, &mut bits, None, 0);
        let copied = bitmap.as_ref().is_ok_and(|b| {
            let old = SelectObject(memory, (*b).into());
            SetStretchBltMode(memory, HALFTONE);
            let ok = StretchBlt(
                memory,
                0,
                0,
                w as i32,
                h as i32,
                Some(desktop),
                screen.left,
                screen.top,
                screen.width as i32,
                screen.height as i32,
                SRCCOPY | CAPTUREBLT,
            )
            .as_bool();
            let _ = GdiFlush();
            SelectObject(memory, old);
            ok
        });
        let pixels = (copied && !bits.is_null())
            .then(|| std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize).to_vec());
        if let Ok(b) = bitmap {
            let _ = DeleteObject(b.into());
        }
        let _ = DeleteDC(memory);
        ReleaseDC(None, desktop);
        pixels.context("cannot picture this screen")?
    };
    // BGRA from GDI; the fourth byte is not an alpha.
    for p in pixels.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
        p[3] = 255;
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&pixels)?;
    Ok(out)
}
