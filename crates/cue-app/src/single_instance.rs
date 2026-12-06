//! Keeps Cue to one running copy.
//!
//! A second copy couldn't register the hotkeys, which the first one holds. On Windows,
//! launching Cue again from the Start menu would start one, so a later launch asks the
//! running copy to show its settings and exits. macOS does this itself for app bundles.

/// This process's claim on being the running copy of Cue.
pub struct Instance {
    #[cfg(target_os = "windows")]
    event: Option<win32::Event>,
}

/// Claims the running copy for this process.
///
/// Returns `None` when Cue is already running: that copy has been asked to show its
/// settings, and this one should exit.
///
/// With `wait_for_previous`, set when an update restarts Cue, a running copy is the old
/// version on its way out: this waits a while for it to exit instead.
pub fn claim(wait_for_previous: bool) -> Option<Instance> {
    #[cfg(target_os = "windows")]
    return win32::claim(wait_for_previous).map(|event| Instance { event });
    #[cfg(not(target_os = "windows"))]
    {
        let _ = wait_for_previous;
        Some(Instance {})
    }
}

impl Instance {
    /// Calls `show_settings`, on a thread of its own, whenever a later launch of Cue hands
    /// over to this one.
    pub fn on_later_launch(self, show_settings: impl Fn() + Send + 'static) {
        #[cfg(target_os = "windows")]
        if let Some(event) = self.event {
            win32::listen(event, show_settings);
        }
        #[cfg(not(target_os = "windows"))]
        let _ = show_settings;
    }
}

#[cfg(target_os = "windows")]
mod win32 {
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, INFINITE, SetEvent, WaitForSingleObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    use windows::core::w;

    /// How long a restarted copy waits for the old one to exit.
    const RESTART_WAIT: Duration = Duration::from_secs(15);

    /// The named event later launches set. Kept open for as long as this copy runs.
    pub struct Event(HANDLE);

    // SAFETY: a kernel handle isn't tied to the thread that opened it.
    unsafe impl Send for Event {}

    /// `Some(None)` means Cue runs without the event: later launches can't find this copy.
    pub fn claim(wait_for_previous: bool) -> Option<Option<Event>> {
        let deadline = Instant::now() + RESTART_WAIT;
        loop {
            match try_claim() {
                Claim::Taken(event) if wait_for_previous && Instant::now() < deadline => {
                    // SAFETY: `event` is the handle just opened; it's not used again.
                    unsafe {
                        let _ = CloseHandle(event);
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                Claim::Taken(event) if wait_for_previous => {
                    // Handing over would leave no Cue at all once the old copy is gone, so
                    // run anyway and share the event: later launches still find this copy.
                    tracing::warn!("the previous copy of Cue is still running; starting anyway");
                    return Some(Some(Event(event)));
                }
                Claim::Taken(event) => {
                    // SAFETY: `event` is the handle just opened. Only the foreground app may
                    // hand the foreground on, and a freshly launched one is it: without the
                    // grant, Windows would only flash the running copy's taskbar button.
                    unsafe {
                        let _ = AllowSetForegroundWindow(ASFW_ANY);
                        let _ = SetEvent(event);
                    }
                    return None;
                }
                Claim::Ours(event) => return Some(event),
            }
        }
    }

    enum Claim {
        /// Another copy holds the event, opened here as well.
        Taken(HANDLE),
        Ours(Option<Event>),
    }

    fn try_claim() -> Claim {
        // The first copy creates the event and keeps it open for as long as it runs; later
        // launches open the same one and set it. "Local\" keeps it to this sign-in session,
        // so other users on the machine run their own copy.
        // SAFETY: plain call with a static name; the handle is checked below.
        let event = match unsafe {
            CreateEventW(
                None,
                false,
                false,
                w!("Local\\Admiralkheir.Cue.ShowSettings"),
            )
        } {
            Ok(event) => event,
            Err(err) => {
                tracing::warn!("couldn't check for a running copy of Cue: {err}");
                return Claim::Ours(None);
            }
        };
        // SAFETY: read right after the call that set it.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Claim::Taken(event);
        }
        Claim::Ours(Some(Event(event)))
    }

    /// Calls `on_set` each time a later launch sets `event`, for the rest of the run.
    pub fn listen(event: Event, on_set: impl Fn() + Send + 'static) {
        let spawned = std::thread::Builder::new()
            .name("cue-single-instance".into())
            .spawn(move || {
                // The whole wrapper moves in, so the closure is `Send` through it.
                let event = event;
                // SAFETY: the handle is never closed while the process runs.
                while unsafe { WaitForSingleObject(event.0, INFINITE) } == WAIT_OBJECT_0 {
                    on_set();
                }
            });
        if let Err(err) = spawned {
            tracing::warn!("couldn't wait for later launches of Cue: {err}");
        }
    }
}
