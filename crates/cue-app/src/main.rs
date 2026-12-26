// Release builds on Windows are GUI apps; debug builds keep a console for the logs.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app_state;
mod game_editor;
mod hotkeys;
mod i18n;
mod logging;
mod model_picker;
mod overlay;
mod platform;
mod settings;
mod single_instance;
mod themes;
mod tray;
mod ui;
mod updates;
mod usage;

use std::time::Duration;

use cue_core::Tier;
use rune::{App, ColorScheme};

use crate::app_state::{AppState, Hub};
use crate::overlay::Overlay;
use crate::settings::Settings;

fn main() {
    let snapshot = std::env::args().any(|arg| arg == "--snap");
    if !snapshot {
        logging::init();
    }
    let relaunched = std::env::args().any(|arg| arg == cue_core::update::RELAUNCHED_ARG);
    if relaunched {
        tracing::info!(
            version = cue_core::update::CURRENT_VERSION,
            "restarted after an update"
        );
    }
    // Rendering a snapshot must not activate a player's running instance.
    let instance = if snapshot {
        None
    } else {
        let Some(instance) = single_instance::claim(relaunched) else {
            tracing::info!("Cue is already running; asked it to show its settings");
            return;
        };
        Some(instance)
    };

    // The icon build.rs embeds in cue.exe, for the title bar, taskbar and Alt+Tab.
    #[cfg(target_os = "windows")]
    rune::set_app_icon_resource(1);
    // Linux has no icon in the executable; X11 takes the window's own.
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Err(err) = rune::set_app_icon(include_bytes!("../../../assets/cue.png").as_slice()) {
        tracing::warn!("couldn't set the window icon: {err}");
    }

    // Every window reads the shared state while drawing, so it comes first.
    let state = if snapshot {
        AppState::snapshot()
    } else {
        AppState::load()
    };
    i18n::set_language(state.config.language);
    let hub = Hub::new(state);

    // The settings window is the app's main window. Closing it leaves Cue running for the
    // hotkeys; the tray icon brings it back, and is where Cue is quit for good. The icon
    // is added once the app runs and kept until it stops.
    let mut app = App::new(settings::spec())
        .init({
            let hub = hub.clone();
            move || Settings::new(hub)
        })
        .keep_running()
        // Games are mostly dark, and so is everything Cue draws.
        .color_scheme(ColorScheme::Dark)
        // Matches packaging/linux/cue.desktop, so Wayland shows the icon.
        .app_id("cue")
        // Runs once the settings window has drawn, and never in headless runs, so those
        // touch neither the keychain nor the network.
        .on_ready({
            let hub = hub.clone();
            move |_| {
                tray::start(&hub);
                hub.settings().update(|settings, _| settings.start());
            }
        });
    let overlay = app.overlay(overlay::configure(&hub), Overlay::new(hub.clone()));
    let (editor, _) = app.window(game_editor::window(&hub));
    // Only there for headless snapshots of the overlay; it's never shown.
    #[cfg(debug_assertions)]
    app.window(overlay::preview::window());
    hub.connect(app.handle(), overlay.clone(), editor);

    // Launching Cue again brings the settings back, reopening them if they were closed.
    if let Some(instance) = instance {
        instance.on_later_launch({
            let hub = hub.clone();
            move || hub.settings().open()
        });
    }

    // Development aid: `CUE_ASK_AFTER=3` acts as if the fast hotkey was pressed after
    // three seconds, for testing without a keyboard shortcut.
    if !snapshot
        && let Some(delay) = std::env::var("CUE_ASK_AFTER")
            .ok()
            .and_then(|s| s.parse().ok())
    {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(delay));
            overlay.update(|overlay, tx| overlay.ask(Tier::Fast, tx));
        });
    }

    app.run();
    // Removed while quitting, by any route: Windows leaves the icon of an exited app in
    // the notification area until the mouse passes over it.
    tray::stop();
}
