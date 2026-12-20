//! RedShift-5D desktop icons. Both variants are embedded, including before
//! an original game installation is selected.

use std::path::Path;
use winit::window::{Icon, Window, WindowAttributes};

pub(super) struct WindowIcon {
    #[cfg(target_os = "macos")]
    file: &'static [u8],
    rgba: image::RgbaImage,
}

impl WindowIcon {
    pub(super) fn chosen(light: bool, _ra2_dir: Option<&Path>) -> Option<Self> {
        if cfg!(all(
            feature = "wasm",
            target_arch = "wasm32",
            target_os = "unknown"
        )) {
            return None;
        }
        let file: &'static [u8] = if light {
            include_bytes!("redshift_light.png")
        } else {
            include_bytes!("redshift.png")
        };
        let rgba = image::load_from_memory_with_format(file, image::ImageFormat::Png)
            .inspect_err(|err| log::warn!("RedShift-5D icon unreadable: {err}"))
            .ok()?
            .into_rgba8();
        Some(Self {
            #[cfg(target_os = "macos")]
            file,
            rgba,
        })
    }

    fn icon(&self) -> Option<Icon> {
        #[cfg(windows)]
        let pixels =
            image::imageops::resize(&self.rgba, 24, 24, image::imageops::FilterType::Lanczos3);
        #[cfg(not(windows))]
        let pixels = &self.rgba;
        Self::from_pixels(&pixels)
    }

    // WM_SETICON has two slots. Supply a crisp large image to the taskbar
    // instead of reusing a title-bar bitmap on high-DPI displays.
    #[cfg(windows)]
    fn taskbar(&self) -> Option<Icon> {
        let pixels =
            image::imageops::resize(&self.rgba, 64, 64, image::imageops::FilterType::Lanczos3);
        Self::from_pixels(&pixels)
    }

    fn from_pixels(pixels: &image::RgbaImage) -> Option<Icon> {
        Icon::from_rgba(pixels.as_raw().clone(), pixels.width(), pixels.height())
            .inspect_err(|err| log::warn!("Window icon rejected: {err}"))
            .ok()
    }

    /// The window icon, and on Windows the taskbar icon. winit ignores both on
    /// macOS; see [`Self::set_dock_icon`].
    pub(super) fn apply(&self, attributes: WindowAttributes) -> WindowAttributes {
        let Some(icon) = self.icon() else {
            return attributes;
        };
        #[cfg(windows)]
        let attributes = {
            use winit::platform::windows::WindowAttributesExtWindows;
            attributes
                .with_class_name("RedShift5D.GameWindow")
                .with_taskbar_icon(self.taskbar().or_else(|| Some(icon.clone())))
        };
        attributes.with_window_icon(Some(icon))
    }

    /// Explorer can consult the class before the per-window icons are available.
    /// Keep both class slots valid for the lifetime of the executable module.
    #[cfg(windows)]
    pub(super) fn install_class_icons(window: &Window) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GCLP_HICON, GCLP_HICONSM, GWLP_HINSTANCE, GetSystemMetrics, GetWindowLongPtrW,
            IMAGE_ICON, LR_SHARED, LoadImageW, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON,
            SetClassLongPtrW,
        };
        let Ok(handle) = window.window_handle() else { return };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
        let hwnd = handle.hwnd.get() as *mut std::ffi::c_void;
        // SAFETY: the UI thread owns this live HWND. The executable embeds icon
        // group 1. MAKEINTRESOURCEW(1) is a resource identifier, not a string.
        // LR_SHARED leaves ownership with Windows across window recreation.
        unsafe {
            let module = GetWindowLongPtrW(hwnd, GWLP_HINSTANCE) as *mut std::ffi::c_void;
            if module.is_null() {
                return;
            }
            for (slot, width, height) in [
                (GCLP_HICON, SM_CXICON, SM_CYICON),
                (GCLP_HICONSM, SM_CXSMICON, SM_CYSMICON),
            ] {
                let icon = LoadImageW(
                    module,
                    1usize as *const u16,
                    IMAGE_ICON,
                    GetSystemMetrics(width),
                    GetSystemMetrics(height),
                    LR_SHARED,
                );
                if !icon.is_null() {
                    SetClassLongPtrW(hwnd, slot, icon as isize);
                }
            }
        }
    }

    /// [`Self::apply`] and [`Self::set_dock_icon`] for a window that is already
    /// open: the light-icon option changes the icon at once.
    pub(super) fn show_on(&self, window: &Window) {
        if let Some(icon) = self.icon() {
            #[cfg(windows)]
            {
                use winit::platform::windows::WindowExtWindows;
                window.set_taskbar_icon(self.taskbar().or_else(|| Some(icon.clone())));
            }
            window.set_window_icon(Some(icon));
        }
        #[cfg(target_os = "macos")]
        self.set_dock_icon();
    }

    /// macOS has no per-window icon: the Dock and app switcher show the
    /// application's icon image. Call on the main thread once the window exists.
    #[cfg(target_os = "macos")]
    pub(super) fn set_dock_icon(&self) {
        use objc2::{AllocAnyThread, MainThreadMarker};
        use objc2_app_kit::{NSApplication, NSImage};
        use objc2_foundation::NSData;

        let Some(mtm) = MainThreadMarker::new() else {
            log::warn!("Dock icon not set: not on the main thread");
            return;
        };
        let data = NSData::with_bytes(self.file);
        let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
            log::warn!("Dock icon not set: AppKit could not read the icon");
            return;
        };
        // SAFETY: called on the main thread (checked above) with a valid image;
        // the setter's only documented hazard is passing `None`.
        unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image)) };
    }
}

#[cfg(all(test, tests_app))]
mod tests {
    use super::*;

    #[test]
    fn both_fork_icons_are_available_without_retail_data() {
        let dark = WindowIcon::chosen(false, None).unwrap();
        let light = WindowIcon::chosen(true, None).unwrap();
        assert_eq!(dark.rgba.dimensions(), (256, 256));
        assert_eq!(light.rgba.dimensions(), (256, 256));
        assert_ne!(dark.rgba, light.rgba);
    }
}
