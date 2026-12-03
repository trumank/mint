//! Keep the bright executable/large window icon, but improve contrast in light captions.
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::io::Cursor;
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmGetWindowAttribute},
    UI::{
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
        Input::KeyboardAndMouse::GetActiveWindow,
        WindowsAndMessaging::{
            CreateIconFromResourceEx, DestroyIcon, HICON, ICON_SMALL, IsWindow, LR_DEFAULTCOLOR,
            SM_CXSMICON, SM_CYSMICON, SendMessageW, WM_GETICON, WM_SETICON,
        },
    },
};

#[derive(Default)]
pub(super) struct TitleBarIcon {
    attempted: bool,
    _owned: Option<OwnedIcon>,
}

impl TitleBarIcon {
    pub(super) fn update(&mut self, frame: &eframe::Frame) {
        if self.attempted {
            return;
        }
        let Ok(handle) = frame.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return;
        };
        let hwnd = HWND(handle.hwnd.get() as _);
        // eframe 0.31 sets both icons in pre_update, once a window is active.
        // Wait for that same condition, then override only the caption icon.
        if unsafe { GetActiveWindow() } != hwnd {
            return;
        }
        self.attempted = true;
        if uses_dark_caption(hwnd) {
            return;
        }
        match install(hwnd) {
            Ok(icon) => self._owned = Some(icon),
            Err(error) => tracing::warn!(%error, "could not set Mintfixed title bar icon"),
        }
    }
}

fn uses_dark_caption(hwnd: HWND) -> bool {
    let mut dark = 0i32;
    // Older Windows versions may not support this query; use the medium mint
    // fallback in that case. The setting is sampled once, at startup.
    let result = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&mut dark as *mut i32).cast(),
            std::mem::size_of_val(&dark) as u32,
        )
    };
    result.is_ok() && dark != 0
}

fn install(hwnd: HWND) -> anyhow::Result<OwnedIcon> {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let width = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) }.max(1);
    let height = unsafe { GetSystemMetricsForDpi(SM_CYSMICON, dpi) }.max(1);
    let mut image =
        image::load_from_memory(include_bytes!("../../assets/icons/mintfixed.png"))?.into_rgba8();
    // Preserve the silhouette and alpha channel exactly; only tint the glyph.
    for pixel in image.pixels_mut() {
        let [_, _, _, alpha] = pixel.0;
        pixel.0 = [0x26, 0x96, 0x6a, alpha];
    }
    let scaled = image::imageops::resize(
        &image,
        width as u32,
        height as u32,
        image::imageops::FilterType::Lanczos3,
    );
    let mut png = Cursor::new(Vec::new());
    scaled.write_to(&mut png, image::ImageFormat::Png)?;
    let png = png.into_inner();
    // CreateIconFromResourceEx accepts PNG resource bytes, but requires
    // DWORD alignment. Check before passing the buffer to Windows.
    anyhow::ensure!(png.as_ptr().align_offset(4) == 0, "unaligned icon buffer");
    let icon = unsafe {
        CreateIconFromResourceEx(&png, true, 0x0003_0000, width, height, LR_DEFAULTCOLOR)?
    };
    let previous = unsafe {
        SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_SMALL as usize)),
            Some(LPARAM(icon.0 as isize)),
        )
    };
    Ok(OwnedIcon {
        hwnd,
        icon,
        previous: previous.0,
    })
}

struct OwnedIcon {
    hwnd: HWND,
    icon: HICON,
    previous: isize,
}

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        // Do not destroy an icon still attached to a live window. Restore the
        // previous icon only if our icon is still installed; it belongs to eframe.
        unsafe {
            if IsWindow(Some(self.hwnd)).as_bool()
                && SendMessageW(
                    self.hwnd,
                    WM_GETICON,
                    Some(WPARAM(ICON_SMALL as usize)),
                    None,
                )
                .0 == self.icon.0 as isize
            {
                SendMessageW(
                    self.hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_SMALL as usize)),
                    Some(LPARAM(self.previous)),
                );
            }
            let _ = DestroyIcon(self.icon);
        }
    }
}
