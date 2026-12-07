//! The little of the platform that Rune doesn't cover.

/// The process id of the frontmost app, where the platform can tell reliably.
///
/// On macOS this must run on the main thread, where AppKit keeps it current.
pub fn frontmost_app_pid() -> Option<u32> {
    #[cfg(target_os = "macos")]
    {
        let app = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication()?;
        u32::try_from(app.processIdentifier()).ok()
    }
    #[cfg(not(target_os = "macos"))]
    None
}

/// Where the window with this window number is, as the top-left corner of its frame in points
/// from the top-left of the primary display: the space an overlay is placed in. macOS only;
/// on the main thread.
///
/// Rune doesn't yet report where a dragged overlay panel ends up on macOS, so Cue asks
/// AppKit itself.
pub fn window_origin(window_number: u32) -> Option<(f32, f32)> {
    #[cfg(target_os = "macos")]
    {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSApplication, NSScreen};

        let mtm = MainThreadMarker::new()?;
        let window =
            NSApplication::sharedApplication(mtm).windowWithWindowNumber(window_number as _)?;
        let frame = window.frame();
        // AppKit counts up from the primary display's bottom edge.
        let primary = NSScreen::screens(mtm).firstObject()?.frame();
        let top = primary.size.height - (frame.origin.y + frame.size.height);
        Some((frame.origin.x as f32, top as f32))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window_number;
        None
    }
}

/// Opens the system's list of apps allowed to record the screen, where Cue has to be turned
/// on before it can see a game. Only macOS keeps such a list.
pub fn open_screen_recording_settings() {
    #[cfg(target_os = "macos")]
    {
        const PANE: &str =
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
        if let Err(err) = std::process::Command::new("open").arg(PANE).spawn() {
            tracing::warn!("couldn't open System Settings: {err}");
        }
    }
}
