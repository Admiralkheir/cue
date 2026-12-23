//! The notification-area icon on Windows and Linux and the menu bar icon on macOS.
//!
//! Closing the settings window leaves Cue running for the hotkeys, so the icon is how the
//! player gets the settings back, or quits Cue for good.

use std::cell::RefCell;

use anyhow::{Context, Result};
use rune::{Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};

use crate::app_state::Hub;
use crate::i18n::tr;

const OPEN_ID: &str = "open";
const QUIT_ID: &str = "quit";

thread_local! {
    // The app creates the icon and changes its menu on the UI thread.
    static ICON: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

fn menu() -> Vec<TrayItem> {
    let quit = if cfg!(target_os = "macos") {
        tr("Quit Cue", "Cue’dan çık")
    } else {
        tr("Exit", "Çıkış")
    };
    vec![
        TrayItem::action(OPEN_ID, tr("Open Cue", "Cue’yu aç")),
        TrayItem::Separator,
        TrayItem::action(QUIT_ID, quit),
    ]
}

pub fn refresh_menu() {
    ICON.with_borrow(|icon| {
        if let Some(icon) = icon {
            icon.set_menu(menu());
        }
    });
}

pub fn stop() {
    ICON.take();
}

/// Icon sizes in pixels, so each platform finds one that needs no scaling: 16 to 48 cover
/// Windows' small icon from 100% to 300% scaling, and 22 and 44 are the macOS menu bar's
/// height at 1× and 2×.
const ICON_SIZES: [u32; 6] = [16, 22, 24, 32, 44, 48];

/// Add the icon once, where the desktop supports it.
pub fn start(hub: &Hub) {
    if ICON.with_borrow(Option::is_some) {
        return;
    }
    match try_start(hub) {
        Ok(tray) => ICON.set(Some(tray)),
        Err(err) => {
            tracing::warn!("couldn't add the tray icon: {err:#}");
        }
    }
}

fn try_start(hub: &Hub) -> Result<Tray> {
    let spec = TraySpec::new("io.github.admiralkheir.cue", "Cue", icon()?)
        .tooltip("Cue")
        .menu(menu())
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
