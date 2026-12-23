//! Checking for and installing new releases, shown in the settings window.

use cue_core::update::{self, Release};

use crate::app_state::Hub;
use crate::i18n::tr;

/// Where the update check stands, in `AppState::update`.
#[derive(Debug, Clone, Default)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Installing(Release),
    Restarting(Release),
    Failed {
        /// Kept when installing failed, so the user can try again.
        release: Option<Release>,
        error: String,
    },
}

impl UpdateStatus {
    pub fn busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Installing(_) | Self::Restarting(_)
        )
    }
}

/// Runs `work` off the UI thread. Everything here blocks on the network or the disk.
fn in_background(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(err) = std::thread::Builder::new().name(name.into()).spawn(work) {
        tracing::error!("couldn't start the {name} thread: {err}");
    }
}

/// Cleans up after the last update and, if the user wants it, checks for the next one.
pub fn on_startup(hub: &Hub) {
    in_background("cue-update-cleanup", || {
        // Probes the install folder, so it's worked out here rather than on first render.
        let _ = update::install_blocker();
        let removed = update::clean_up();
        if removed > 0 {
            tracing::info!(removed, "cleaned up after the last update");
        }
    });

    let settings = hub.state().config.updates;
    if settings.checks_on_startup() {
        check(settings.install_automatically, hub);
    }
}

/// Asks GitHub for a newer release; with `install_if_newer`, installs it and restarts into it.
pub fn check(install_if_newer: bool, hub: &Hub) {
    if hub.state().update.busy() {
        return;
    }
    set_status(UpdateStatus::Checking, hub);
    let hub = hub.clone();
    in_background("cue-update-check", move || match update::check() {
        Ok(Some(release)) => {
            tracing::info!(version = %release.version, "a new version is available");
            if install_if_newer && update::install_blocker().is_none() {
                install(release, &hub);
            } else {
                set_status(UpdateStatus::Available(release), &hub);
            }
        }
        Ok(None) => {
            tracing::info!("Cue is up to date");
            set_status(UpdateStatus::UpToDate, &hub);
        }
        Err(err) => {
            tracing::warn!("couldn't check for updates: {err}");
            set_status(
                UpdateStatus::Failed {
                    release: None,
                    error: format!(
                        "{}: {err}",
                        tr("Couldn't check for updates", "Güncellemeler denetlenemedi")
                    ),
                },
                &hub,
            );
        }
    });
}

/// Downloads and installs `release`, then restarts Cue into it.
pub fn install(release: Release, hub: &Hub) {
    {
        let mut state = hub.state();
        if matches!(
            state.update,
            UpdateStatus::Installing(_) | UpdateStatus::Restarting(_)
        ) {
            return;
        }
        state.update = UpdateStatus::Installing(release.clone());
    }
    hub.refresh();
    tracing::info!(version = %release.version, "installing the update");

    let hub = hub.clone();
    in_background("cue-update-install", move || {
        let installed = match update::install(&release) {
            Ok(installed) => installed,
            Err(err) => {
                tracing::error!("couldn't install the update: {err}");
                set_status(
                    UpdateStatus::Failed {
                        error: format!(
                            "{} Cue {}: {err}",
                            tr("Couldn't install", "Yüklenemedi:"),
                            release.version
                        ),
                        release: Some(release),
                    },
                    &hub,
                );
                return;
            }
        };
        tracing::info!(version = %release.version, "update installed; restarting");
        match installed.relaunch() {
            Ok(()) => {
                set_status(UpdateStatus::Restarting(release), &hub);
                hub.settings().quit();
            }
            Err(err) => {
                tracing::error!("couldn't restart into the update: {err}");
                set_status(
                    UpdateStatus::Failed {
                        error: format!(
                            "Cue {} {} ({err}). {}",
                            release.version,
                            tr(
                                "is installed but couldn't restart",
                                "yüklendi ancak yeniden başlatılamadı"
                            ),
                            tr(
                                "It runs the next time you open Cue.",
                                "Yeni sürüm bir sonraki açılışta kullanılacak."
                            )
                        ),
                        release: None,
                    },
                    &hub,
                );
            }
        }
    });
}

fn set_status(status: UpdateStatus, hub: &Hub) {
    hub.state().update = status;
    hub.refresh();
}
