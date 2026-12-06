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
