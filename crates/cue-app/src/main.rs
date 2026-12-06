// Release builds on Windows are GUI apps; debug builds keep a console for the logs.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app_state;
mod game_editor;
mod hotkeys;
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

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use cue_core::Tier;
use rune::{App, ColorScheme};

use crate::app_state::{AppState, Hub};
use crate::overlay::Overlay;
use crate::settings::Settings;

fn main() {
    logging::init();
    let relaunched = std::env::args().any(|arg| arg == cue_core::update::RELAUNCHED_ARG);
    if relaunched {
        tracing::info!(
            version = cue_core::update::CURRENT_VERSION,
            "restarted after an update"
        );
    }
    let Some(instance) = single_instance::claim(relaunched) else {
        tracing::info!("Cue is already running; asked it to show its settings");
        return;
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
    let hub = Hub::new(AppState::load());

    // The settings window is the app's main window. Closing it leaves Cue running for the
    // hotkeys; the tray icon brings it back, and is where Cue is quit for good. The icon
    // is added once the app runs and kept until it stops.
    let tray = Rc::new(RefCell::new(None));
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
            let (hub, tray) = (hub.clone(), tray.clone());
            move |_| {
                if tray.borrow().is_none() {
                    *tray.borrow_mut() = tray::start(&hub);
                }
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
    instance.on_later_launch({
        let hub = hub.clone();
        move || hub.settings().open()
    });

    // Development aid: `CUE_ASK_AFTER=3` acts as if the fast hotkey was pressed after
    // three seconds, for testing without a keyboard shortcut.
    if let Some(delay) = std::env::var("CUE_ASK_AFTER")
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
    drop(tray.borrow_mut().take());
}
