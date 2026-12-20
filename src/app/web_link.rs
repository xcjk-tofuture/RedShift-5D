//! Desktop folder launcher and optional RedShift-5D web integrations.
//! Guest nicknames must not be forwarded to another project's profiles.

/// No ranked profiles are hosted by the independent beta service.
pub(crate) fn profile_url(_name: &str) -> Option<String> {
    None
}

/// Show `folder` in the system's file manager. False where none could be
/// started: the browser build has none.
pub(crate) fn open_folder(folder: &std::path::Path) -> bool {
    let folder = folder.to_string_lossy();
    // Explorer takes a path with `/` in it for no path and shows Documents.
    #[cfg(target_os = "windows")]
    let folder = folder.replace('/', "\\");
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    return open_with_system(&folder);
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    {
        log::warn!("Cannot open {folder}");
        false
    }
}

/// Hand `target`, a web address or a folder, to the system's opener. False
/// when the opener could not be started.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
fn open_with_system(target: &str) -> bool {
    use std::process::{Command, Stdio};
    let opener = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let opened = Command::new(opener)
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match opened {
        Ok(mut child) => {
            log::info!("Opening {target}");
            // xdg-open may run the browser itself: reap it when it ends.
            let _ = std::thread::Builder::new()
                .name("vera-web-link".into())
                .spawn(move || child.wait());
            true
        }
        Err(error) => {
            log::warn!("Cannot open {target}: {error}");
            false
        }
    }
}

/// Open `url` in the player's browser: the system's opener on the desktop, a
/// new tab in the browser build.
pub(crate) fn open_in_browser(url: &str) {
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    open_with_system(url);
    #[cfg(all(feature = "wasm", target_arch = "wasm32", target_os = "unknown"))]
    if web_sys::window()
        .and_then(|window| window.open_with_url_and_target(url, "_blank").ok())
        .is_none()
    {
        log::warn!("Cannot open {url}");
    }
    #[cfg(all(not(feature = "wasm"), target_arch = "wasm32", target_os = "unknown"))]
    log::warn!("Cannot open {url}");
}

#[cfg(all(test, tests_app))]
mod tests {
    use super::*;

    #[test]
    fn guest_names_have_no_external_profile() {
        assert!(profile_url("Tanya").is_none());
    }
}
