//! Window frame polish: tint the native title bar to the app background (Windows 11 only).

/// Best effort; older Windows ignores the attributes and keeps the default frame.
#[allow(unsafe_code)]
pub fn tint_title_bar(hwnd: isize) {
    use windows::Win32::{
        Foundation::HWND,
        Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute},
    };
    // COLORREF is 0x00BBGGRR.
    let bg: u32 = 0x0011_0e0b; // #0b0e11
    let text: u32 = 0x00e1_e8eb; // #ebe8e1
    let line: u32 = 0x0032_2a22; // #222a32
    for (attr, value) in [(35, bg), (36, text), (34, line)] {
        // DWMWA_CAPTION_COLOR = 35, DWMWA_TEXT_COLOR = 36, DWMWA_BORDER_COLOR = 34.
        unsafe {
            let _ = DwmSetWindowAttribute(
                HWND(hwnd as *mut _),
                DWMWINDOWATTRIBUTE(attr),
                std::ptr::from_ref(&value).cast(),
                size_of::<u32>() as u32,
            );
        }
    }
}

/// Gives the window the logo at the exact sizes Windows draws it. Tauri sets one size only,
/// which the taskbar would scale.
#[allow(unsafe_code)]
pub fn set_icons(hwnd: isize) {
    use windows::{
        Win32::{
            Foundation::{HWND, LPARAM, WPARAM},
            System::LibraryLoader::GetModuleHandleW,
            UI::WindowsAndMessaging::{
                GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW,
                SM_CXICON, SM_CXSMICON, SendMessageW, WM_SETICON,
            },
        },
        core::PCWSTR,
    };
    // SAFETY: our own window and module; the icons live as long as the window, which is the
    // whole run.
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else {
            return;
        };
        for (kind, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
            let size = GetSystemMetrics(metric);
            // 32512 is the id tauri-build gives the program icon.
            let id = PCWSTR(32512usize as *const u16);
            if let Ok(icon) = LoadImageW(
                Some(inst.into()),
                id,
                IMAGE_ICON,
                size,
                size,
                LR_DEFAULTCOLOR,
            ) {
                SendMessageW(
                    HWND(hwnd as *mut _),
                    WM_SETICON,
                    Some(WPARAM(kind as usize)),
                    Some(LPARAM(icon.0 as isize)),
                );
            }
        }
    }
}
