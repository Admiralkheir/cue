//! Embeds the app icon and version info in `cue.exe` on Windows. `main` has every window
//! load icon resource 1, so this also sets the title bar, taskbar and Alt+Tab icon.
//! It also gives the main thread as much stack there as macOS and Linux do.

fn main() {
    println!("cargo:rerun-if-changed=../../assets/cue.ico");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Windows reserves 1 MB, which starting Rune in an unoptimized build overflows.
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("../../assets/cue.ico")
            .set("ProductName", "Cue")
            .set("FileDescription", "Cue")
            .set(
                "LegalCopyright",
                "Copyright © 2026 Tugay Ersoy. MIT License.",
            );
        resource
            .compile()
            .expect("failed to embed the Windows icon");
    }
}
