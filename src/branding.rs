use eframe::egui::{self, Color32, IconData};
use windows_sys::Win32::{
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Shell::SetCurrentProcessExplicitAppUserModelID,
        WindowsAndMessaging::{ICON_BIG, LoadIconW, SendMessageW, WM_SETICON},
    },
};

const APP_ID: windows_sys::core::PCWSTR = windows_sys::w!("AISwitching.App");
pub const PRIMARY: Color32 = Color32::from_rgb(79, 70, 229);
pub const VIOLET: Color32 = Color32::from_rgb(139, 92, 246);
pub const CYAN: Color32 = Color32::from_rgb(34, 211, 238);

pub fn init_taskbar() {
    unsafe { SetCurrentProcessExplicitAppUserModelID(APP_ID) };
}

// winit sets ICON_SMALL from the viewport, but Windows uses ICON_BIG for Alt-Tab.
// LoadIconW returns a shared handle to RT_GROUP_ICON #1 in this executable.
pub fn set_large_icon(hwnd: isize) {
    unsafe {
        let icon = LoadIconW(GetModuleHandleW(std::ptr::null()), 1 as *const u16);
        if !icon.is_null() {
            SendMessageW(hwnd as _, WM_SETICON, ICON_BIG as usize, icon as isize);
        }
    }
}

macro_rules! png {
    ($size:literal) => {
        include_bytes!(concat!("../assets/icon/aiswitching-", $size, ".png")).as_slice()
    };
}

fn decode(bytes: &[u8]) -> IconData {
    eframe::icon_data::from_png_bytes(bytes).expect("Invalid AISwitching PNG")
}

pub fn window_icon() -> IconData {
    decode(png!(256))
}

pub fn sidebar_logo(ctx: &egui::Context) -> egui::TextureHandle {
    let icon = decode(png!(64));
    let size = [icon.width as usize, icon.height as usize];
    let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
    ctx.load_texture("AISwitching", image, egui::TextureOptions::LINEAR)
}

pub fn tray_png(px: i32, warning: bool) -> &'static [u8] {
    if warning {
        return png!("alert");
    }
    match px {
        ..=16 => png!(16),
        ..=24 => png!(24),
        ..=32 => png!(32),
        ..=48 => png!(48),
        _ => png!(64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ico_contains_all_sizes() {
        let ico = include_bytes!("../assets/icon/aiswitching.ico");
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 7, 0]);
        let mut sizes = Vec::new();
        for entry in ico[6..6 + 7 * 16].chunks_exact(16) {
            assert_eq!(entry[0], entry[1]);
            let size = if entry[0] == 0 { 256 } else { entry[0] as u32 };
            let len = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
            let start = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
            assert!(len > 0 && start + len <= ico.len());
            sizes.push(size);
        }
        sizes.sort_unstable();
        assert_eq!(sizes, [16, 24, 32, 48, 64, 128, 256]);
    }

    #[test]
    fn png_dimensions_and_rgba() {
        for (size, bytes) in [
            (16, png!(16)), (24, png!(24)), (32, png!(32)), (48, png!(48)),
            (64, png!(64)), (64, png!("alert")), (128, png!(128)), (256, png!(256)), (2048, png!("master")),
        ] {
            let icon = decode(bytes);
            assert_eq!((icon.width, icon.height), (size, size));
            assert_eq!(icon.rgba.len(), (size * size * 4) as usize);
        }
    }

    #[test]
    fn window_sidebar_and_dpi_sizes() {
        let icon = window_icon();
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(sidebar_logo(&egui::Context::default()).size(), [64, 64]);
        for (px, size) in [(16, 16), (20, 24), (24, 24), (32, 32), (40, 48), (64, 64)] {
            let icon = decode(tray_png(px, false));
            assert_eq!((icon.width, icon.height), (size, size));
        }
    }
}
