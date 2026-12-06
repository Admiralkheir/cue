//! The notification-area icon on Windows and Linux and the menu bar icon on macOS.
//!
//! Closing the settings window leaves Cue running for the hotkeys, so the icon is how the
//! player gets the settings back, or quits Cue for good.

use anyhow::{Context, Result};
use rune::{Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};

use crate::app_state::Hub;

const OPEN_ID: &str = "open";
const QUIT_ID: &str = "quit";

#[cfg(target_os = "macos")]
const QUIT_LABEL: &str = "Quit Cue";
#[cfg(not(target_os = "macos"))]
const QUIT_LABEL: &str = "Exit";

/// Icon sizes in pixels, so each platform finds one that needs no scaling: 16 to 48 cover
/// Windows' small icon from 100% to 300% scaling, and 22 and 44 are the macOS menu bar's
/// height at 1× and 2×.
const ICON_SIZES: [u32; 6] = [16, 22, 24, 32, 44, 48];

/// Adds the icon. It stays for as long as the returned [`Tray`] lives.
///
/// Returns `None` where the desktop has no tray, or refused the icon.
pub fn start(hub: &Hub) -> Option<Tray> {
    match try_start(hub) {
        Ok(tray) => Some(tray),
        Err(err) => {
            tracing::warn!("couldn't add the tray icon: {err:#}");
            None
        }
    }
}

fn try_start(hub: &Hub) -> Result<Tray> {
    let spec = TraySpec::new("io.github.admiralkheir.cue", "Cue", icon()?)
        .tooltip("Cue")
        .menu(vec![
            TrayItem::action(OPEN_ID, "Open Cue"),
            TrayItem::Separator,
            TrayItem::action(QUIT_ID, QUIT_LABEL),
        ])
        // On Windows and Linux a left click opens the settings, and the menu is on the
        // right button. On macOS both buttons open the menu, as menu bar icons do there.
        .menu_on_primary_click(cfg!(target_os = "macos"));

    let hub = hub.clone();
    Tray::new(spec, move |event| match event {
        TrayEvent::Activate { token: Some(token) } => hub.settings().activate(token),
        TrayEvent::Activate { token: None } => hub.settings().open(),
        TrayEvent::Menu(id) if id == OPEN_ID => hub.settings().open(),
        TrayEvent::Menu(id) if id == QUIT_ID => {
            tracing::info!("quitting from the tray icon");
            hub.settings().quit();
        }
        _ => {}
    })
    .context("couldn't create the tray icon")
}

fn icon() -> Result<TrayIcon> {
    let png = include_bytes!("../../../assets/cue.png");
    let sized =
        |size| TrayIcon::from_png_resized(png, size).context("couldn't decode the app icon");
    let mut icon = sized(ICON_SIZES[0])?;
    for size in &ICON_SIZES[1..] {
        icon = icon.with_representation(sized(*size)?);
    }
    Ok(icon)
}
