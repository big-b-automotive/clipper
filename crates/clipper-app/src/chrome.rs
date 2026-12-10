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
