//! Put a file on the clipboard the way Explorer's "Copy" does (CF_HDROP), so it pastes into Discord.

/// DROPFILES header (20 bytes, wide chars) followed by a double-NUL-terminated path list.
pub fn dropfiles_bytes(path: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&20u32.to_le_bytes()); // pFiles: offset of the list
    out.extend_from_slice(&[0u8; 8]); // pt.x, pt.y
    out.extend_from_slice(&0u32.to_le_bytes()); // fNC
    out.extend_from_slice(&1u32.to_le_bytes()); // fWide
    for u in path.encode_utf16().chain([0u16, 0u16]) {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

#[allow(unsafe_code)]
pub fn set_file(hwnd: isize, path: &str) -> anyhow::Result<()> {
    use windows::{
        Win32::{
            Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND},
            System::{
                DataExchange::{
                    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW,
                    SetClipboardData,
                },
                Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            },
        },
        core::w,
    };

    // Allocates a movable block and fills it; ownership passes to the clipboard on success.
    unsafe fn alloc(bytes: &[u8]) -> anyhow::Result<HGLOBAL> {
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
            let p = GlobalLock(h);
            if p.is_null() {
                let _ = GlobalFree(Some(h));
                anyhow::bail!("could not lock clipboard memory");
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.cast::<u8>(), bytes.len());
            let _ = GlobalUnlock(h);
            Ok(h)
        }
    }

    unsafe {
        // The owner must be a real window, or SetClipboardData fails after EmptyClipboard.
        OpenClipboard(Some(HWND(hwnd as *mut _)))?;
        let result = (|| -> anyhow::Result<()> {
            EmptyClipboard()?;
            let files = alloc(&dropfiles_bytes(path))?;
            if let Err(e) = SetClipboardData(15, Some(HANDLE(files.0))) {
                let _ = GlobalFree(Some(files));
                return Err(e.into());
            }
            // Tell the target to copy rather than move the temp file.
            let effect = RegisterClipboardFormatW(w!("Preferred DropEffect"));
            if effect != 0 {
                let h = alloc(&1u32.to_le_bytes())?;
                if SetClipboardData(effect, Some(HANDLE(h.0))).is_err() {
                    let _ = GlobalFree(Some(h));
                }
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropfiles_layout() {
        let b = dropfiles_bytes("C:\\a.mp4");
        assert_eq!(&b[0..4], &20u32.to_le_bytes());
        assert_eq!(&b[16..20], &1u32.to_le_bytes());
        // 8 chars + 2 terminators, UTF-16.
        assert_eq!(b.len(), 20 + 10 * 2);
        assert_eq!(&b[b.len() - 4..], &[0, 0, 0, 0]);
        assert_eq!(b[20], b'C');
    }
}
