//! Program icons as PNG, for the library's game and app pictures. Windows only.

use std::{ffi::c_void, os::windows::ffi::OsStrExt, path::Path};
use windows::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC,
        GetDIBits, GetObjectW, HBITMAP, HGDIOBJ, ReleaseDC,
    },
    Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES,
    UI::{
        Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW},
        WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO, PrivateExtractIconsW},
    },
};

const SIZE: i32 = 64;
/// Icons are small; anything bigger is not one.
const MAX_SIDE: i32 = 512;

/// The executable's icon, about 64 px, as a PNG. `None` if it has none or anything fails.
pub fn png_from_exe(path: &Path) -> Option<Vec<u8>> {
    let icon = Icon(extract(path)?);
    let (w, h, bgra, mask) = icon.pixels()?;
    encode(w, h, &bgra, mask.as_deref())
}

/// Owns an `HICON` so every exit path destroys it.
struct Icon(HICON);

impl Drop for Icon {
    fn drop(&mut self) {
        // SAFETY: the handle came from an extract call and is destroyed once.
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

fn extract(path: &Path) -> Option<HICON> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.len() < 260 {
        let mut name = [0u16; 260];
        name[..wide.len()].copy_from_slice(&wide);
        let mut icons = [HICON::default()];
        // SAFETY: `name` is NUL-terminated and `icons` holds the one icon we ask for. The
        // function picks the closest size in the file and scales it to SIZE.
        let n = unsafe { PrivateExtractIconsW(&name, 0, SIZE, SIZE, Some(&mut icons), None, 0) };
        if n == 1 && !icons[0].is_invalid() {
            return Some(icons[0]);
        }
    }
    // Older or unusual files: the shell's 32 px icon, which also covers non-exe files.
    let mut w = wide;
    w.push(0);
    let mut info = SHFILEINFOW::default();
    // SAFETY: `w` is NUL-terminated and `info` is sized for the call.
    let ok = unsafe {
        SHGetFileInfoW(
            windows::core::PCWSTR(w.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    (ok != 0 && !info.hIcon.is_invalid()).then_some(info.hIcon)
}

/// Frees a GDI bitmap on drop.
struct Bitmap(HBITMAP);

impl Drop for Bitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: the bitmap came from GetIconInfo, which hands ownership to the caller.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0.0));
            }
        }
    }
}

impl Icon {
    /// Width, height, top-down BGRA of the colour bitmap, and the 32-bit mask if any.
    #[allow(clippy::type_complexity)]
    fn pixels(&self) -> Option<(u32, u32, Vec<u8>, Option<Vec<u8>>)> {
        let mut info = ICONINFO::default();
        // SAFETY: `info` is a valid out-parameter; on success both bitmaps are ours to free.
        unsafe { GetIconInfo(self.0, &mut info).ok()? };
        let (color, mask) = (Bitmap(info.hbmColor), Bitmap(info.hbmMask));
        // A monochrome icon has no colour bitmap; not worth supporting.
        if color.0.is_invalid() {
            return None;
        }
        let mut bm = BITMAP::default();
        // SAFETY: `bm` is the size GetObjectW is told.
        let got = unsafe {
            GetObjectW(
                HGDIOBJ(color.0.0),
                size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut _ as *mut c_void),
            )
        };
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        if got == 0 || w <= 0 || h <= 0 || w > MAX_SIDE || h > MAX_SIDE {
            return None;
        }
        // SAFETY: the DC is released below on every path.
        let dc = unsafe { GetDC(Some(HWND::default())) };
        let bgra = dib(dc, &color, w, h);
        let mask_px = (!mask.0.is_invalid())
            .then(|| dib(dc, &mask, w, h))
            .flatten();
        // SAFETY: releases the DC taken above.
        unsafe { ReleaseDC(Some(HWND::default()), dc) };
        Some((w as u32, h as u32, bgra?, mask_px))
    }
}

fn dib(dc: windows::Win32::Graphics::Gdi::HDC, bmp: &Bitmap, w: i32, h: i32) -> Option<Vec<u8>> {
    let mut bmi = BITMAPINFO {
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
    let mut buf = vec![0u8; (w * h * 4) as usize];
    // SAFETY: `buf` holds exactly h rows of w 32-bit pixels, as `bmi` describes, and the
    // bitmap is not selected into any DC.
    let rows = unsafe {
        GetDIBits(
            dc,
            bmp.0,
            0,
            h as u32,
            Some(buf.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    (rows == h).then_some(buf)
}

/// BGRA (as GDI returns it) to straight RGBA. Icons without an alpha channel have all alpha
/// bytes at 0: their transparency is in `mask`, where a black pixel is opaque.
fn to_rgba(bgra: &[u8], mask: Option<&[u8]>) -> Vec<u8> {
    let px = bgra.as_chunks::<4>().0;
    let has_alpha = px.iter().any(|p| p[3] != 0);
    let mut out = Vec::with_capacity(bgra.len());
    for (i, p) in px.iter().enumerate() {
        let alpha = if has_alpha {
            p[3]
        } else {
            match mask.and_then(|m| m.get(i * 4..i * 4 + 3)) {
                Some(m) if m.iter().any(|&b| b != 0) => 0,
                _ => 255,
            }
        };
        out.extend_from_slice(&[p[2], p[1], p[0], alpha]);
    }
    out
}

fn encode(w: u32, h: u32, bgra: &[u8], mask: Option<&[u8]>) -> Option<Vec<u8>> {
    let rgba = to_rgba(bgra, mask);
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().ok()?;
    writer.write_image_data(&rgba).ok()?;
    writer.finish().ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn straight_alpha_is_kept_and_channels_swapped() {
        let bgra = [10, 20, 30, 128, 1, 2, 3, 255];
        assert_eq!(to_rgba(&bgra, None), [30, 20, 10, 128, 3, 2, 1, 255]);
        // A mask is ignored when there is real alpha.
        assert_eq!(to_rgba(&bgra, Some(&[255; 8])), to_rgba(&bgra, None));
    }

    #[test]
    fn icons_without_alpha_use_the_mask() {
        let bgra = [9, 8, 7, 0, 1, 2, 3, 0];
        // First pixel masked out (white), second opaque (black).
        let mask = [255, 255, 255, 0, 0, 0, 0, 0];
        assert_eq!(to_rgba(&bgra, Some(&mask)), [7, 8, 9, 0, 3, 2, 1, 255]);
        // No mask at all: opaque.
        assert_eq!(to_rgba(&bgra, None), [7, 8, 9, 255, 3, 2, 1, 255]);
    }

    #[test]
    fn a_system_exe_gives_a_real_png() {
        let dir =
            std::env::var_os("SystemRoot").map_or("C:\\Windows".into(), std::path::PathBuf::from);
        let png = png_from_exe(&dir.join("System32").join("notepad.exe")).expect("icon");
        let img = png::Decoder::new(std::io::Cursor::new(&png));
        let mut reader = img.read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert!(info.width >= 32 && info.width <= 256 && info.width == info.height);
        assert_eq!(info.color_type, png::ColorType::Rgba);
        // Not blank.
        assert!(buf.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
        assert!(png_from_exe(Path::new("C:\\definitely\\missing.exe")).is_none());
    }
}
