//! The translucent panel that floats above the game: capture, question, streamed answer.

use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cue_core::providers::{self, Completion, Event, Options, ProviderError, Search, StopReason};
use cue_core::search::SearxNg;
use cue_core::{
    AnswerSettings, Capture, CaptureError, Conversation, OverlayPosition, ProviderAccount, Role,
    TextSize, Tier, WebSearchMode, capture_focused_window, secrets,
};
use rune::{
    Align, Availability, ConfiguredOverlay, Cursor, Cx, El, Key, KeyEvent, KeyPolicy, OverlayInput,
    OverlayOptions, OverlayPlacement, OverlaySpec, Pixels, ScreenEdge, ScrollSpec, SurfaceFit,
    TextEdit, TextStyle, Tx, col, el, icon, row, text,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, IconButton, IconButtonVariant, Keybind,
    KeybindVariant, Kit, Markdown, Spinner, TextInput, glyphs,
};

use crate::app_state::Hub;
use crate::hotkeys::{self, Press};
use crate::themes::{self, OverlayTheme};
use crate::{game_editor, platform, ui};

/// The overlay's window at its normal size, in points. Only the panel inside it is drawn and
/// takes clicks; the rest stays clear, for the panel to grow into.
const SIZE: (f32, f32) = (420.0, 600.0);
const MARGIN: f32 = 24.0;
/// How far the text size setting and the system's own text size can shrink or enlarge the
/// overlay between them. Any larger and the panel outgrows a 1080p display.
const ZOOM: std::ops::RangeInclusive<f32> = 0.75..=1.6;
/// How long the overlay has to sit still after a drag before its position is saved.
const SAVE_POSITION_AFTER: Duration = Duration::from_millis(500);
/// The thumbnail of the capture, in points; decoded at twice that for sharp displays.
const THUMBNAIL: (f32, f32) = (96.0, 54.0);

const PANEL_KEY: &str = "panel";
const QUESTION_KEY: &str = "question";
const CONVERSATION_KEY: &str = "conversation";

/// Questions offered under a fresh capture, for when typing mid-game is a chore.
const SUGGESTIONS: [&str; 3] = [
    "What should I do here?",
    "Explain what's on screen",
    "Any tips for this part?",
];

const TITLE: TextStyle = TextStyle::new(14.0, 600.0);
const BODY: TextStyle = TextStyle::new(13.0, 400.0);
const SMALL: TextStyle = TextStyle::new(11.5, 400.0);

enum Status {
    Idle,
    Capturing(Tier),
    Failed(Failure),
    Session(Box<Session>),
}

/// Why there's no capture to ask about.
struct Failure {
    message: String,
    /// The system hasn't let Cue record the screen, which only its settings can change.
    needs_screen_access: bool,
}

/// One capture and the questions asked about it.
struct Session {
    id: u64,
    tier: Tier,
    capture: Capture,
    thumbnail: Option<Pixels>,
    conversation: Conversation,
    /// The answer still streaming in; it joins `conversation` once complete.
    pending: Option<Pending>,
    note: Option<Note>,
}

struct Pending {
    /// Which request this is, so a stopped one that reports late isn't taken for the next.
    request: u64,
    text: String,
    /// A web search is running: its query, or an empty one when the provider doesn't say.
    searching: Option<String>,
    cancel: Arc<AtomicBool>,
}

/// What the request thread sends back while the answer streams in.
enum Update {
    Text(String),
    Searching(Option<String>),
}

enum Note {
    Info(String),
    Error(String),
}

/// The capture's thumbnail as RGBA pixels, decoded off the UI thread.
struct Thumbnail {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

pub struct Overlay {
    hub: Hub,
    click_through: bool,
    /// An answer stays on screen after the player went back to the game without Esc.
    left_on_screen: bool,
    /// Esc hid the overlay; it stays hidden until a hotkey or the settings bring it back.
    hidden: bool,
    /// Key presses go to the overlay.
    has_keyboard: bool,
    status: Status,
    next_session_id: u64,
    next_request: u64,
    input: TextEdit,
    /// Where the overlay is on screen, once it has been laid out.
    origin: Option<(f32, f32)>,
    moved_at: Instant,
    /// A thread is waiting for the overlay to stop moving, to save where it ended up.
    saving_position: bool,
    /// The system's text size, as the view last read it; 1 until the overlay is first drawn.
    system_text_scale: f32,
    /// The zoom the overlay's window is sized for.
    window_zoom: f32,
    /// The window was resized in its default corner and hasn't reported where that put it.
    resized_in_corner: bool,
}

/// How much larger than normal the overlay is drawn: the player's text size on top of the
/// system's.
fn zoom_for(text_size: TextSize, system_text_scale: f32) -> f32 {
    let system = if system_text_scale.is_finite() && system_text_scale > 0.0 {
        system_text_scale
    } else {
        1.0
    };
    (text_size.scale() * system).clamp(*ZOOM.start(), *ZOOM.end())
}

/// The window that holds the panel at `zoom`.
fn window_size(zoom: f32) -> (f32, f32) {
    (SIZE.0 * zoom, SIZE.1 * zoom)
}

impl Overlay {
    pub fn new(hub: Hub) -> Self {
        // What `configure` sizes the window for, before the system's text size is known.
        let window_zoom = zoom_for(hub.state().config.overlay.text_size, 1.0);
        Self {
            system_text_scale: 1.0,
            window_zoom,
            resized_in_corner: false,
            hub,
            click_through: true,
            left_on_screen: false,
            hidden: false,
            has_keyboard: false,
            status: Status::Idle,
            next_session_id: 0,
            next_request: 0,
            input: TextEdit::new(""),
            origin: None,
            moved_at: Instant::now(),
            saving_position: false,
        }
    }

    pub fn click_through(&self) -> bool {
        self.click_through
    }

    /// Lets mouse events fall through the overlay to whatever is underneath it, the game,
    /// or has the panel take them.
    pub fn set_click_through(&mut self, enabled: bool) {
        self.click_through = enabled;
        self.hub.state().overlay_click_through = enabled;
        self.hub.overlay().set_input(if enabled {
            OverlayInput::None
        } else {
            // The panel is the one region; around it clicks still reach the game.
            OverlayInput::Regions
        });
        // The settings window shows which it is.
        self.hub.settings().update(|_, _| {});
    }

    fn zoom(&self) -> f32 {
        zoom_for(
            self.hub.state().config.overlay.text_size,
            self.system_text_scale,
        )
    }

    /// Resizes the window to hold the panel at its current zoom. Call it after the text size
    /// setting changes; the view zooms by itself, but only into the window it's given.
    pub fn fit_window(&mut self) {
        let zoom = self.zoom();
        // A headless preview draws the panel alone, with no overlay window to resize.
        if zoom == self.window_zoom || !self.hub.is_connected() {
            return;
        }
        self.window_zoom = zoom;
        let (width, height) = window_size(zoom);
        let saved = self.hub.state().config.overlay.position;
        let overlay = self.hub.overlay();
        overlay.resize((width, height));
        match saved {
            // Where the player put it, the panel keeps its top-left corner.
            Some(saved) => {
                let (x, y) = self.origin.unwrap_or((saved.x, saved.y));
                overlay.set_placement(Some(OverlayPlacement::Rect {
                    x,
                    y,
                    width,
                    height,
                }));
            }
            // In its default corner it stays against the screen's edges, so its origin shifts
            // without the player having moved it.
            None => self.resized_in_corner = true,
        }
    }

    /// The view read the system's text size, which only it can.
    fn system_text_scale_is(&mut self, scale: f32) {
        if self.system_text_scale != scale {
            self.system_text_scale = scale;
            self.fit_window();
        }
    }

    fn session_mut(&mut self, id: u64) -> Option<&mut Session> {
        match &mut self.status {
            Status::Session(session) if session.id == id => Some(session.as_mut()),
            _ => None,
        }
    }

    /// Answers a hotkey press.
    pub fn press(&mut self, press: Press, tx: &mut Tx) {
        match press {
            Press::Ask(tier) => self.ask(tier, tx),
            Press::Show => self.show(tx),
        }
    }

    /// Captures the game and starts a new conversation about it.
    ///
    /// When an answer was left on screen, the press brings that conversation back instead,
    /// for a follow-up or Esc; pressing again from there captures anew.
    pub fn ask(&mut self, tier: Tier, tx: &mut Tx) {
        if self.left_on_screen {
            self.show(tx);
            return;
        }
        match &self.status {
            Status::Capturing(_) => return,
            Status::Session(session) => {
                if let Some(pending) = &session.pending {
                    pending.cancel.store(true, Ordering::Relaxed);
                }
            }
            _ => {}
        }
        self.status = Status::Capturing(tier);
        // A hotkey isn't input in this window, so the change has to ask for its motion.
        tx.animated();

        // Capture before showing the overlay: on Windows, focusing it first would make
        // the overlay the foreground window instead of the game.
        let own_pid = std::process::id();
        // Read here, on the main thread, where AppKit keeps it current.
        let frontmost_pid = platform::frontmost_app_pid();
        let overlay = self.hub.overlay().clone();
        in_background("cue-capture", move || {
            let capture = capture_focused_window(own_pid, frontmost_pid);
            let thumbnail = capture.as_ref().ok().and_then(thumbnail_of);
            overlay.update(move |overlay, tx| overlay.start_session(tier, capture, thumbnail, tx));
        });
    }

    fn start_session(
        &mut self,
        tier: Tier,
        capture: Result<Capture, CaptureError>,
        thumbnail: Option<Thumbnail>,
        tx: &mut Tx,
    ) {
        self.status = match capture {
            Ok(capture) => {
                self.next_session_id += 1;
                let conversation = {
                    let mut state = self.hub.state();
                    state.remember_window(&capture.app_name, &capture.title);
                    let game = state.config.game_for(&capture.app_name, &capture.title);
                    tracing::info!(
                        app = %capture.app_name,
                        profile = game.is_some(),
                        width = capture.frame.width,
                        height = capture.frame.height,
                        kb = capture.frame.jpeg.len() / 1024,
                        "captured the game window"
                    );
                    Conversation::about(&capture, game)
                };
                // The settings window lists recently captured windows.
                self.hub.settings().update(|_, _| {});
                Status::Session(Box::new(Session {
                    id: self.next_session_id,
                    tier,
                    conversation,
                    thumbnail: thumbnail.map(|thumbnail| {
                        Pixels::from_rgba(thumbnail.width, thumbnail.height, thumbnail.rgba)
                    }),
                    capture,
                    pending: None,
                    note: None,
                }))
            }
            Err(err) => {
                tracing::warn!("capture failed: {err}");
                Status::Failed(Failure {
                    needs_screen_access: matches!(err, CaptureError::NoScreenAccess),
                    message: err.to_string(),
                })
            }
        };

        self.bring_up(tx);
        tx.animated();

        // The OS may refuse to hand Cue the keyboard. Clicking the panel still works, since
        // a click gives the overlay the keyboard without activating Cue.
        let id = self.next_session_id;
        let overlay = self.hub.overlay().clone();
        in_background("cue-keyboard-check", move || {
            std::thread::sleep(Duration::from_millis(400));
            overlay.update_if(move |overlay, tx| {
                if overlay.has_keyboard {
                    return false;
                }
                let Some(session) = overlay.session_mut(id) else {
                    return false;
                };
                session.note = Some(Note::Info("Click the question box to start typing.".into()));
                tx.animated();
                true
            });
        });
    }

    /// Shows the overlay and asks for the keyboard, so the player can type.
    ///
    /// The overlay takes the keys without Cue becoming the active app where the platform
    /// allows it (macOS); elsewhere the game loses focus until the overlay is hidden again.
    fn bring_up(&mut self, tx: &mut Tx) {
        self.hidden = false;
        self.left_on_screen = false;
        let overlay = self.hub.overlay().clone();
        overlay.show();
        self.set_click_through(false);
        overlay.request_keys();
        self.input.focused = true;
        tx.focus_when_shown(QUESTION_KEY, false);
    }

    fn submit(&mut self, tx: &mut Tx) {
        let question = self.input.text.trim().to_owned();
        let hub = self.hub.clone();
        let Status::Session(session) = &mut self.status else {
            return;
        };
        if question.is_empty() || session.pending.is_some() {
            return;
        }

        let (target, answers) = {
            let state = hub.state();
            let config = &state.config;
            let game = config.game_for(&session.capture.app_name, &session.capture.title);
            // Notes may have changed since the capture.
            session.conversation.refresh_game(&session.capture, game);
            let target = config.model_for_game(session.tier, game).and_then(|model| {
                Some((
                    config.account(&model.account_id)?.clone(),
                    model.model.clone(),
                ))
            });
            (target, config.answers.clone())
        };
        let Some((account, model)) = target else {
            let tier = match session.tier {
                Tier::Fast => "fast",
                Tier::Deep => "deep",
            };
            session.note = Some(Note::Error(format!(
                "Pick a {tier} model in Cue's settings first."
            )));
            return;
        };

        session.conversation.push(Role::User, question);
        let cancel = Arc::new(AtomicBool::new(false));
        self.next_request += 1;
        let request = self.next_request;
        session.pending = Some(Pending {
            request,
            text: String::new(),
            searching: None,
            cancel: cancel.clone(),
        });
        session.note = None;
        let (id, tier, conversation) = (session.id, session.tier, session.conversation.clone());
        self.input.clear();
        tx.scroll_to_bottom(CONVERSATION_KEY);

        // Shown under the answer, so it's clear which key paid for it.
        let label = format!("{model} · {}", account.display_name());
        let overlay = hub.overlay().clone();
        in_background("cue-request", move || {
            let question = Question {
                account: &account,
                model: &model,
                tier,
                answers: &answers,
                conversation: &conversation,
            };
            let result = request_answer(question, &cancel, &|update| {
                overlay.update(move |overlay, _| overlay.apply(id, request, update));
            })
            .map(|completion| (label, completion));
            overlay.update(move |overlay, tx| overlay.finish(id, request, result, tx));
        });
    }

    /// Asks one of the suggested questions.
    fn suggest(&mut self, question: &str, tx: &mut Tx) {
        self.input.replace_text(question);
        self.submit(tx);
    }

    /// Stops the answer on its way. What has arrived stays; with nothing yet, the question
    /// goes back into the box.
    fn stop(&mut self) {
        let Status::Session(session) = &mut self.status else {
            return;
        };
        let Some(pending) = session.pending.take() else {
            return;
        };
        pending.cancel.store(true, Ordering::Relaxed);
        if !pending.text.is_empty() {
            session.conversation.push(Role::Assistant, pending.text);
            session.note = Some(Note::Info("Stopped.".into()));
        } else if let Some(question) = session.conversation.turns.pop() {
            self.input.replace_text(question.text);
        }
    }

    fn apply(&mut self, id: u64, request: u64, update: Update) {
        let Some(pending) = self
            .session_mut(id)
            .and_then(|session| session.pending.as_mut())
            .filter(|pending| pending.request == request)
        else {
            return;
        };
        match update {
            Update::Text(piece) => {
                pending.searching = None;
                pending.text.push_str(&piece);
            }
            Update::Searching(query) => pending.searching = Some(query.unwrap_or_default()),
        }
    }

    fn finish(
        &mut self,
        id: u64,
        request: u64,
        result: Result<(String, Completion), String>,
        tx: &mut Tx,
    ) {
        let Some(session) = self.session_mut(id) else {
            return;
        };
        // A request that was stopped has nothing left to finish.
        let Some(pending) = session
            .pending
            .take_if(|pending| pending.request == request)
        else {
            return;
        };
        // The usage note rises in under the answer.
        tx.animated();

        let completion = match result {
            Ok((label, completion)) => Some((label, completion)),
            Err(message) => {
                session.note = Some(Note::Error(message));
                None
            }
        };
        let answered = matches!(&completion, Some((_, c)) if c.stop != StopReason::Cancelled)
            && !pending.text.is_empty();
        let mut unanswered = None;
        if answered {
            session.conversation.push(Role::Assistant, pending.text);
        } else if let Some(question) = session.conversation.turns.pop() {
            // No answer: put the question back so it can be retried or edited.
            unanswered = Some(question.text);
        }
        if let Some((label, Completion { stop, usage })) = completion {
            session.note = match stop {
                StopReason::EndTurn => {
                    let searches = match usage.web_searches {
                        0 => String::new(),
                        1 => " · 1 web search".to_owned(),
                        count => format!(" · {count} web searches"),
                    };
                    let cached = match usage.cached_input_tokens {
                        0 => String::new(),
                        count => format!(" ({count} cached)"),
                    };
                    Some(Note::Info(format!(
                        "{label} · {} in{cached} / {} out tokens{searches}",
                        usage.input_tokens, usage.output_tokens
                    )))
                }
                StopReason::MaxTokens => {
                    Some(Note::Error("The answer hit the length limit.".into()))
                }
                StopReason::Refusal(explanation) => Some(Note::Error(match explanation {
                    Some(explanation) => format!("The model declined to answer: {explanation}"),
                    None => "The model declined to answer.".into(),
                })),
                StopReason::Cancelled => None,
                StopReason::Other(reason) => Some(Note::Info(format!("Stopped: {reason}"))),
            };
        }
        if let Some(question) = unanswered {
            self.input.replace_text(question);
        }
        // The finished answer can lay out a little taller than the streamed text did.
        tx.scroll_to_bottom(CONVERSATION_KEY);
    }

    /// Brings the overlay back without a new capture. With a capture on hand it takes the
    /// keyboard, so the conversation can go on; otherwise it just shows the hint.
    pub fn show(&mut self, tx: &mut Tx) {
        tx.animated();
        if matches!(self.status, Status::Session(_)) {
            self.bring_up(tx);
        } else {
            self.hidden = false;
            self.left_on_screen = false;
            self.hub.overlay().show();
        }
    }

    /// The player went back to the game, or another window, without Esc.
    ///
    /// An answer, finished or on its way, stays on screen to be read, but the overlay
    /// stops catching the clicks meant for the game underneath; a hotkey brings it back
    /// (see [`Self::ask`]). With nothing to read, say a capture that was never asked about,
    /// the overlay just goes away.
    fn leave(&mut self) {
        // Hiding the overlay takes its focus too; that isn't the player leaving it.
        if self.hidden {
            return;
        }
        // What went wrong stays up until it's closed or the capture is tried again. It would
        // otherwise be gone before it could be read: the system's own prompt for the screen
        // takes the focus the moment the capture fails.
        if matches!(self.status, Status::Failed(_)) {
            return;
        }
        let has_answer = match &self.status {
            Status::Session(session) => {
                session.pending.is_some()
                    || session
                        .conversation
                        .turns
                        .iter()
                        .any(|turn| turn.role == Role::Assistant)
            }
            Status::Idle | Status::Capturing(_) | Status::Failed(_) => false,
        };
        if !has_answer {
            // The idle hint never had the keyboard, so there's nothing to leave.
            if matches!(self.status, Status::Session(_)) {
                self.dismiss();
            }
            return;
        }
        self.left_on_screen = true;
        if !self.click_through {
            self.set_click_through(true);
        }
    }

    /// Hides the overlay and hands the keyboard back to the game.
    fn dismiss(&mut self) {
        tracing::debug!("hiding the overlay");
        self.note_native_position();
        self.hidden = true;
        self.left_on_screen = false;
        self.hub.overlay().hide();
        self.set_click_through(true);
    }

    /// Asks the system where the overlay is, for a move Rune didn't report (a drag on macOS),
    /// and remembers it the way [`Self::moved_to`] does. Called whenever the player leaves the
    /// overlay, which is when a drag is over.
    fn note_native_position(&mut self) {
        let origin = self
            .hub
            .overlay()
            .window_number()
            .and_then(platform::window_origin);
        if let Some((x, y)) = origin {
            self.moved_to(x, y);
        }
    }

    /// Remembers where the player dragged the overlay, once it has stopped moving.
    fn moved_to(&mut self, x: f32, y: f32) {
        // Within half a point it's the same place: a zoomed panel's origin is worked back
        // from its padding, which doesn't come out exact.
        let here =
            |(from_x, from_y): (f32, f32)| (from_x - x).abs() < 0.5 && (from_y - y).abs() < 0.5;
        if self.origin.is_some_and(here) {
            return;
        }
        // The first report is where the overlay opened, and the first after a resize in the
        // default corner is where that put it. Neither is a move.
        let placed = self.origin.is_none() || std::mem::take(&mut self.resized_in_corner);
        self.origin = Some((x, y));
        if placed {
            return;
        }
        self.moved_at = Instant::now();
        if self.saving_position {
            return;
        }
        self.saving_position = true;
        let overlay = self.hub.overlay().clone();
        in_background("cue-save-position", move || {
            loop {
                std::thread::sleep(SAVE_POSITION_AFTER);
                let (settled_tx, settled) = std::sync::mpsc::channel();
                overlay.update_if(move |overlay, _| {
                    let _ = settled_tx.send(overlay.save_position_if_settled());
                    false
                });
                // The overlay is gone when nothing answers.
                if settled.recv().unwrap_or(true) {
                    break;
                }
            }
        });
    }

    /// Saves the position unless the overlay moved again in the meantime. Returns whether
    /// it has settled.
    fn save_position_if_settled(&mut self) -> bool {
        if self.moved_at.elapsed() < SAVE_POSITION_AFTER {
            return false;
        }
        self.saving_position = false;
        let Some((x, y)) = self.origin else {
            return true;
        };
        let position = OverlayPosition { x, y };
        let mut state = self.hub.state();
        if state.config.overlay.position != Some(position) {
            state.config.overlay.position = Some(position);
            if let Err(err) = state.save() {
                tracing::error!("couldn't save the overlay position: {err:#}");
            }
        }
        true
    }
}

/// Runs `work` off the UI thread.
fn in_background(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(err) = std::thread::Builder::new().name(name.into()).spawn(work) {
        tracing::error!("couldn't start the {name} thread: {err}");
    }
}

/// A small copy of the capture, cropped to the thumbnail's shape.
fn thumbnail_of(capture: &Capture) -> Option<Thumbnail> {
    let image = image::load_from_memory_with_format(&capture.frame.jpeg, image::ImageFormat::Jpeg)
        .inspect_err(|err| tracing::warn!("couldn't decode the capture for its thumbnail: {err}"))
        .ok()?;
    let (width, height) = (THUMBNAIL.0 as u32 * 2, THUMBNAIL.1 as u32 * 2);
    let small = image
        .resize_to_fill(width, height, image::imageops::FilterType::Triangle)
        .into_rgba8();
    Some(Thumbnail {
        width: small.width(),
        height: small.height(),
        rgba: small.into_raw(),
    })
}

fn label(content: impl Into<String>, style: TextStyle, color: rune::Color) -> El {
    text(content.into())
        .font(style)
        .color(color)
        .wrap()
        .w_full()
}

/// Keycaps in the overlay's quiet style, then what they do.
fn key_hint(k: &Kit, theme: &OverlayTheme, key: &str, keys: &[String], does: &str) -> El {
    row()
        .key(key)
        .gap(6.0)
        .items_center()
        .child(Keybind::new(keys).variant(KeybindVariant::Neutral).build(k))
        .child(text(does).font(SMALL).color(theme.muted()))
}

/// A spinner beside what the overlay is waiting for.
fn waiting(k: &Kit, theme: &OverlayTheme, key: &str, what: impl Into<String>) -> El {
    row()
        .key(key)
        .w_full()
        .gap(8.0)
        .items_center()
        .transition(ui::rise())
        .child(Spinner::new().size(14.0).color(theme.accent()).build(k))
        .child(
            text(what.into())
                .font(BODY)
                .color(theme.muted())
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
}

/// The player's own words, set apart from the answers on the right.
fn question_bubble(theme: &OverlayTheme, key: String, question: &str) -> El {
    row()
        .key(key)
        .w_full()
        .justify_end()
        .transition(ui::rise())
        .child(
            el().key("bubble")
                .max_w(310.0)
                .shrink()
                .min_w(0.0)
                .px(10.0)
                .py(6.0)
                .radius(12.0)
                .fill(theme.accent().alpha(0.18))
                .child(
                    text(question.to_owned())
                        .font(BODY)
                        .color(theme.text())
                        .wrap()
                        .shrink()
                        .min_w(0.0),
                ),
        )
}

fn suggestions(theme: &'static OverlayTheme) -> El {
    let chips = SUGGESTIONS
        .into_iter()
        .enumerate()
        .map(|(index, question)| {
            el().key(format!("suggestion-{index}"))
                .role("button")
                .label(question)
                .focusable(true)
                .px(10.0)
                .py(5.0)
                .radius(13.0)
                .border(1.0, theme.border())
                .hover(theme.text().alpha(0.08))
                .press_scale(0.97)
                .cursor(Cursor::Pointer)
                .on_press_tx(move |overlay: &mut Overlay, tx| overlay.suggest(question, tx))
                .child(text(question).font(SMALL).color(theme.text()))
        });
    col()
        .key("suggestions")
        .w_full()
        .gap(8.0)
        .transition(ui::rise())
        .child(
            text("Ask anything, or start with one of these")
                .font(SMALL)
                .color(theme.muted()),
        )
        .child(
            row()
                .key("chips")
                .w_full()
                .flex_wrap()
                .gap(6.0)
                .children(chips),
        )
}

fn session_view(
    session: &Session,
    overlay: &Overlay,
    theme: &'static OverlayTheme,
    k: &Kit,
    resume: &[String],
) -> El {
    let hub = &overlay.hub;
    let capture = &session.capture;
    let (title, notes_label) = {
        let state = hub.state();
        let game = state.config.game_for(&capture.app_name, &capture.title);
        // A profile names the game; otherwise show what was captured.
        let title = match game {
            Some(game) => game.name.clone(),
            None if capture.title.is_empty() || capture.title == capture.app_name => {
                capture.app_name.clone()
            }
            None => format!("{} — {}", capture.app_name, capture.title),
        };
        let notes_label = match game {
            Some(game) if !game.notes.is_empty() => "Edit notes",
            Some(_) => "Add notes",
            None => "Add a profile",
        };
        (title, notes_label)
    };

    let mut thumbnail = el()
        .key("thumbnail")
        .size(THUMBNAIL.0, THUMBNAIL.1)
        .clip_rounded(6.0)
        .fill(theme.border());
    if let Some(pixels) = &session.thumbnail {
        thumbnail = thumbnail.pixels_fit(pixels, SurfaceFit::Fill);
    }
    let (app, window_title) = (capture.app_name.clone(), capture.title.clone());
    let about = col()
        .key("about")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(text(title).font(BODY).color(theme.text()).truncate())
        .child(
            text(format!(
                "Captured at {}×{}",
                capture.frame.width, capture.frame.height,
            ))
            .font(SMALL)
            .color(theme.muted()),
        )
        .child(
            row().child(
                text(notes_label)
                    .key("game-notes")
                    .role("link")
                    .font(SMALL)
                    .color(theme.accent())
                    .cursor(Cursor::Pointer)
                    .on_press(move |overlay: &mut Overlay| {
                        game_editor::edit_window(&overlay.hub, &app, &window_title)
                    }),
            ),
        );

    let turns = session
        .conversation
        .turns
        .iter()
        .enumerate()
        .map(|(index, turn)| match turn.role {
            Role::User => question_bubble(theme, format!("turn-{index}"), &turn.text),
            Role::Assistant => col()
                .key(format!("turn-{index}"))
                .w_full()
                .child(Markdown::new(turn.text.clone()).selectable(true).build(k)),
        });
    // A direct child of the conversation, keyed like the turn it becomes, so finishing
    // keeps the rendered text instead of building it again.
    let pending_index = session.conversation.turns.len();
    let pending_answer = session
        .pending
        .as_ref()
        .filter(|pending| !pending.text.is_empty())
        .map(|pending| {
            col().key(format!("turn-{pending_index}")).w_full().child(
                Markdown::new(pending.text.clone())
                    .streaming(true)
                    .selectable(true)
                    .build(k),
            )
        });
    let status = session
        .pending
        .as_ref()
        .and_then(|pending| match pending.searching.as_deref() {
            Some("") => Some("Searching the web…".to_owned()),
            Some(query) => Some(format!("Searching the web for “{query}”…")),
            None if pending.text.is_empty() => Some("Thinking…".to_owned()),
            None => None,
        })
        .map(|status| waiting(k, theme, "status", status));
    let fresh = session.conversation.turns.is_empty() && session.pending.is_none();

    let note = session.note.as_ref().map(|note| {
        match note {
            Note::Info(text) => label(text.clone(), SMALL, theme.muted()),
            Note::Error(text) => label(text.clone(), SMALL, theme.error()),
        }
        .key("note")
        .transition(ui::rise())
    });

    // Back in the game, the panel is only there to be read: the question box gives way to
    // how to pick the conversation up again.
    let composer = if overlay.left_on_screen {
        row()
            .key("resume")
            .w_full()
            .transition(ui::rise())
            .child(key_hint(
                k,
                theme,
                "resume-keys",
                resume,
                "to reply or hide",
            ))
    } else {
        let action = if session.pending.is_some() {
            IconButton::new(&ui::STOP)
                .label("Stop answering")
                .on_press(Overlay::stop)
                .build(k)
        } else {
            IconButton::new(&ui::SEND)
                .label("Send")
                .on_press_tx(|overlay: &mut Overlay, tx| overlay.submit(tx))
                .build(k)
        };
        col()
            .key("composer")
            .w_full()
            .gap(8.0)
            .child(
                el().key(QUESTION_KEY).w_full().child(
                    TextInput::new(&overlay.input)
                        .width(None)
                        .label("Question")
                        .placeholder("Ask about this screen…")
                        .trailing(action)
                        .on_edit(|overlay: &mut Overlay| &mut overlay.input)
                        .on_submit(|overlay: &mut Overlay, tx| overlay.submit(tx))
                        .build(k),
                ),
            )
            .child(
                row()
                    .key("keys")
                    .gap(12.0)
                    .child(key_hint(k, theme, "send-key", &["↩".to_owned()], "send"))
                    .child(key_hint(k, theme, "hide-key", &["Esc".to_owned()], "hide")),
            )
    };

    col()
        .key(format!("session-{}", session.id))
        .w_full()
        .gap(12.0)
        .transition(ui::rise())
        .child(
            row()
                .key("capture")
                .w_full()
                .gap(12.0)
                .items_center()
                .child(thumbnail)
                .child(about),
        )
        .child(
            col()
                .key(CONVERSATION_KEY)
                .w_full()
                .gap(10.0)
                .max_h(320.0)
                .scroll(ScrollSpec::stick_bottom())
                .children(fresh.then(|| suggestions(theme)))
                .children(turns)
                .children(pending_answer)
                .children(status),
        )
        .children(note)
        .child(composer)
}

fn view(overlay: &Overlay, cx: &mut Cx<Overlay>) -> El {
    let hub = &overlay.hub;
    let (theme, opacity, text_size, ask, ask_deep, ready) = {
        let state = hub.state();
        let config = &state.config;
        (
            themes::find(&config.overlay.theme),
            config.overlay.opacity(),
            config.overlay.text_size,
            hotkeys::keycaps(&config.hotkeys.ask),
            hotkeys::keycaps(&config.hotkeys.ask_deep),
            config.fast_model.is_some() || config.deep_model.is_some(),
        )
    };
    // Everything below is laid out at the normal size and drawn this much larger, as a
    // browser zooms a page; `Overlay::fit_window` sizes the window to match.
    let system_text_scale = cx.system_text_scale();
    let zoom = zoom_for(text_size, system_text_scale);
    cx.zoom(zoom);
    let k = theme.kit();
    let k = &*k;
    let tier = match &overlay.status {
        Status::Capturing(tier) => Some(*tier),
        Status::Session(session) => Some(session.tier),
        Status::Idle | Status::Failed(_) => None,
    };
    let body = match &overlay.status {
        Status::Idle => col()
            .key("hint")
            .w_full()
            .gap(10.0)
            .transition(ui::rise())
            .child(label("Ask about what's on your screen", BODY, theme.text()))
            .child(key_hint(k, theme, "ask", &ask, "Quick answer"))
            .child(key_hint(k, theme, "ask-deep", &ask_deep, "Deeper answer"))
            .children((!ready).then(|| {
                label(
                    "First add a provider key in Cue's settings.",
                    SMALL,
                    k.c.warning.fg,
                )
                .key("not-ready")
            })),
        Status::Capturing(_) => waiting(k, theme, "capturing", "Looking at your game…"),
        Status::Failed(failure) => col()
            .key("failed")
            .w_full()
            .gap(8.0)
            .transition(ui::rise())
            .child(
                row()
                    .key("problem")
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(
                        el().key("icon")
                            .size(16.0, 18.0)
                            .center()
                            .child(icon(&glyphs::WARNING, 16.0).color(theme.error())),
                    )
                    .child(
                        text(failure.message.clone())
                            .font(BODY)
                            .color(theme.text())
                            .wrap()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    ),
            )
            .children(
                (failure.needs_screen_access && cfg!(target_os = "macos")).then(|| {
                    row().key("open-settings").child(
                        Button::new("Open System Settings")
                            .variant(ButtonVariant::Outline)
                            .on_press(|_: &mut Overlay| platform::open_screen_recording_settings())
                            .build(k),
                    )
                }),
            )
            .child(key_hint(k, theme, "retry", &ask, "to try again")),
        Status::Session(session) => session_view(session, overlay, theme, k, &ask),
    };

    // The header is the drag handle; its buttons sit beside the handle, so a press on one
    // isn't the start of a drag.
    let handle = row()
        .key("drag-handle")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h(26.0)
        .gap(8.0)
        .items_center()
        .cursor(Cursor::Grab)
        .window_drag()
        .child(text("Cue").font(TITLE).color(theme.text()))
        .children(tier.map(|tier| {
            el().key("tier").transition(ui::rise()).child(
                Badge::new(match tier {
                    Tier::Fast => "Fast",
                    Tier::Deep => "Deep",
                })
                .variant(BadgeVariant::Accent)
                .build(k),
            )
        }));
    // Only while the panel takes clicks; otherwise they'd be buttons that can't be pressed.
    let buttons = (!overlay.click_through).then(|| {
        row()
            .key("header-buttons")
            .gap(2.0)
            .child(
                IconButton::new(&ui::SLIDERS)
                    .variant(IconButtonVariant::Ghost)
                    .label("Open Cue's settings")
                    .on_press(|overlay: &mut Overlay| overlay.hub.settings().open())
                    .build(k),
            )
            .child(
                IconButton::new(k.glyph.close)
                    .variant(IconButtonVariant::Ghost)
                    .label("Hide (Esc)")
                    .on_press(Overlay::dismiss)
                    .build(k),
            )
    });
    let header = row()
        .key("header")
        .w_full()
        .gap(8.0)
        .items_center()
        .child(handle)
        .children(buttons);

    // The window is transparent; only this rounded panel is drawn.
    let panel = col()
        .key(PANEL_KEY)
        .hit()
        .w_full()
        .gap(12.0)
        .padding(16.0)
        .radius(14.0)
        .fill(theme.background(opacity))
        .border(1.0, theme.border())
        .shadow(8.0, 24.0, rune::Color::BLACK.alpha(0.35))
        .on_screen_layout(move |overlay: &mut Overlay, [x, y, _, _]| {
            overlay.system_text_scale_is(system_text_scale);
            // The panel sits one padding inside the window, and the padding is zoomed too.
            overlay.moved_to(x - PADDING * zoom, y - PADDING * zoom)
        })
        .child(header)
        .child(body);

    col()
        .key("overlay")
        .w_full()
        .padding(PADDING)
        .on_key_preview(|overlay: &mut Overlay, event: &KeyEvent, tx: &mut Tx| {
            on_key(overlay, event, tx)
        })
        .child(panel)
}

/// Room around the panel for its shadow.
const PADDING: f32 = 8.0;

/// Esc hides the overlay, whether or not the question box has the keyboard.
fn on_key(overlay: &mut Overlay, event: &KeyEvent, _: &mut Tx) -> bool {
    if event.key != Key::Escape {
        return false;
    }
    overlay.dismiss();
    true
}

/// Says in the log whether the platform could show the overlay: without it Cue has nothing
/// to answer in, and the reason is what a bug report needs.
fn on_availability(overlay: &mut Overlay, availability: Availability, _: &mut Tx) {
    let handle = overlay.hub.overlay();
    match availability {
        Availability::Available => tracing::info!(
            surface = handle.surface_description().as_deref().unwrap_or("unknown"),
            "the overlay is ready"
        ),
        Availability::Unavailable => tracing::error!(
            reason = handle.failure().as_deref().unwrap_or("unknown"),
            "the overlay can't be shown"
        ),
        Availability::Unknown => {}
    }
}

fn on_focus(overlay: &mut Overlay, focused: bool, _: &mut Tx) {
    tracing::debug!(
        focused,
        hidden = overlay.hidden,
        "the overlay's keyboard focus changed"
    );
    overlay.has_keyboard = focused;
    if !focused {
        overlay.note_native_position();
        overlay.leave();
    }
}

/// The overlay as Rune should make it: where the player last left it, or in the top-right
/// corner of the primary display, above the game and without taking its focus. While idle it
/// lets clicks through to the game.
pub fn configure(hub: &Hub) -> ConfiguredOverlay<Overlay> {
    let (saved, text_size) = {
        let state = hub.state();
        (
            state.config.overlay.position,
            state.config.overlay.text_size,
        )
    };
    // The system's text size isn't known until the overlay is drawn; it's resized then.
    let size = window_size(zoom_for(text_size, 1.0));
    OverlaySpec {
        name: "Cue",
        size,
        edge: ScreenEdge::Top,
        margin: MARGIN,
        align: Align::End,
        inset: MARGIN,
        interactive: true,
        view,
    }
    .options(OverlayOptions {
        placement: saved.map(|position| placement_at(position, size)),
        // The overlay takes the keyboard when asked to, never by just being shown.
        keys: KeyPolicy::OnDemand,
        input: OverlayInput::None,
        ..OverlayOptions::default()
    })
    .on_key(on_key)
    .on_focus(on_focus)
    .on_availability(on_availability)
}

fn placement_at(position: OverlayPosition, (width, height): (f32, f32)) -> OverlayPlacement {
    OverlayPlacement::Rect {
        x: position.x,
        y: position.y,
        width,
        height,
    }
}

/// Puts the overlay back in its default corner if the saved position is on a display that
/// has been unplugged since. Call it on the UI thread once the app is running.
pub fn keep_on_screen(hub: &Hub) {
    let Some(position) = hub.state().config.overlay.position else {
        return;
    };
    let displays = rune::displays();
    let on_a_display = displays.iter().any(|display| {
        // Saved positions are in points; a display reports desktop pixels.
        let scale = display.scale.max(0.1) as f32;
        let left = display.position.0 as f32 / scale;
        let top = display.position.1 as f32 / scale;
        let (width, height) = (display.size.0 as f32 / scale, display.size.1 as f32 / scale);
        (left..left + width).contains(&position.x) && (top..top + height).contains(&position.y)
    });
    if !displays.is_empty() && !on_a_display {
        tracing::info!("the overlay's saved position is off screen; using the default corner");
        hub.overlay().set_placement(None);
    }
}

/// Everything one request needs to know.
struct Question<'a> {
    account: &'a ProviderAccount,
    model: &'a str,
    tier: Tier,
    answers: &'a AnswerSettings,
    conversation: &'a Conversation,
}

/// Runs one streamed request on a background thread, forwarding text as it arrives.
fn request_answer(
    question: Question<'_>,
    cancel: &AtomicBool,
    updates: &dyn Fn(Update),
) -> Result<Completion, String> {
    let Question {
        account,
        model,
        tier,
        answers,
        conversation,
    } = question;
    let name = account.display_name();
    let provider = account.kind.slug();
    let effort = answers.effort(tier);
    let searxng =
        (answers.web_search == WebSearchMode::Searxng).then(|| SearxNg::new(&answers.searxng_url));
    let options = Options {
        effort,
        search: match (&searxng, answers.web_search) {
            (Some(searxng), _) => Search::Tool(searxng),
            (None, WebSearchMode::Provider) => Search::Provider,
            (None, _) => Search::Off,
        },
    };
    let started = Instant::now();
    tracing::info!(
        provider,
        model,
        ?tier,
        ?effort,
        web_search = ?answers.web_search,
        turns = conversation.turns.len(),
        "asking"
    );
    let describe = |err: ProviderError| {
        let rejected_key = matches!(
            err,
            ProviderError::MissingKey
                | ProviderError::Http {
                    status: 401 | 403,
                    ..
                }
        );
        let hint = if rejected_key {
            " Check this key, or pick a model from another key in Cue's settings."
        } else {
            ""
        };
        format!("{name}: {err}{hint}")
    };
    let result = secrets::api_key(&account.id)
        .map_err(|err| format!("{name}: {err}"))
        .and_then(|key| providers::connect(account, key).map_err(describe))
        .and_then(|client| {
            stream_answer(&*client, model, options, conversation, cancel, updates).map_err(describe)
        });
    let elapsed_ms = started.elapsed().as_millis() as u64;
    match &result {
        Ok(completion) => tracing::info!(
            provider,
            model,
            stop = ?completion.stop,
            input_tokens = completion.usage.input_tokens,
            cached_input_tokens = completion.usage.cached_input_tokens,
            output_tokens = completion.usage.output_tokens,
            web_searches = completion.usage.web_searches,
            elapsed_ms,
            "answered"
        ),
        Err(err) => tracing::warn!(provider, model, elapsed_ms, "request failed: {err}"),
    }
    result
}

fn stream_answer(
    client: &dyn providers::Provider,
    model: &str,
    options: Options<'_>,
    conversation: &Conversation,
    cancel: &AtomicBool,
    updates: &dyn Fn(Update),
) -> Result<Completion, ProviderError> {
    client.stream(model, options, conversation, &mut |event| {
        if cancel.load(Ordering::Relaxed) {
            return ControlFlow::Break(());
        }
        updates(match event {
            Event::Text(piece) => Update::Text(piece.to_owned()),
            Event::Searching(query) => Update::Searching(query.map(str::to_owned)),
        });
        ControlFlow::Continue(())
    })
}

/// A stand-in for the overlay as an ordinary hidden window, filled with a sample
/// conversation. Rune's headless tools can't draw overlays, so this is how the panel gets
/// snapshotted: `cue --window overlay-preview --snap overlay.png [--scene idle]`.
#[cfg(debug_assertions)]
pub mod preview {
    use cue_core::{Capture, Conversation, EncodedFrame, Role, TextSize, Tier};
    use rune::{AppSpec, Cx, El, Pixels, WindowOptions, WindowSpec, el};

    use super::{Note, Overlay, Pending, SIZE, Session, Status, THUMBNAIL, ZOOM, window_size};
    use crate::app_state::{AppState, Hub};

    pub const WINDOW_KEY: &str = "overlay-preview";

    const ANSWER: &str = "The **Tree Sentinel** hits hard this early. Two ways through:\n\n\
        1. Come back later: grab the grace at the *Church of Elleh* first.\n\
        2. Fight on horseback and stay behind its shield arm.\n\n\
        Its halberd sweep reaches further than it looks, so dodge `into` it rather than away.";

    fn sample(hub: Hub) -> Overlay {
        let capture = Capture {
            app_name: "eldenring".into(),
            title: "ELDEN RING".into(),
            source_width: 2560,
            source_height: 1440,
            frame: EncodedFrame {
                width: 1920,
                height: 1080,
                jpeg: vec![0; 412 * 1024],
            },
        };
        let mut conversation = Conversation::about(&capture, None);
        conversation.push(
            Role::User,
            "How do I beat this guy on the horse? He keeps knocking me down before I can get close",
        );
        conversation.push(Role::Assistant, ANSWER);
        conversation.push(Role::User, "Where is that church?");

        // A plain gradient where the capture's thumbnail goes.
        let (width, height) = (THUMBNAIL.0 as u32 * 2, THUMBNAIL.1 as u32 * 2);
        let rgba = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let shade = |value: u32, of: u32| (60 + value * 120 / of) as u8;
                [shade(x, width), shade(y, height), 110, 255]
            })
            .collect();

        let mut overlay = Overlay::new(hub);
        overlay.click_through = false;
        overlay.status = Status::Session(Box::new(Session {
            id: 1,
            tier: Tier::Fast,
            capture,
            thumbnail: Some(Pixels::from_rgba(width, height, rgba)),
            conversation,
            pending: Some(Pending {
                request: 1,
                text: "Just north of where you start: follow the road past the".into(),
                searching: None,
                cancel: Default::default(),
            }),
            note: Some(Note::Info(
                "claude-haiku-5-5 · Anthropic (Claude) · 1840 in / 96 out tokens".into(),
            )),
        }));
        overlay
    }

    /// Not connected to the real windows, and with default settings rather than the
    /// user's, so snapshots come out the same on every machine.
    fn detached() -> Overlay {
        sample(Hub::new(AppState::in_memory()))
    }

    /// The overlay's own view over a mid-grey backdrop, standing in for the game. The view
    /// zooms itself, so it gets the overlay's width at the normal size, in a window with
    /// room for the largest zoom.
    fn view(overlay: &Overlay, cx: &mut Cx<Overlay>) -> El {
        el().key("backdrop")
            .w_full()
            .h_full()
            .fill(crate::themes::rgb(0x5a6068))
            .child(el().key("window").w(SIZE.0).child(super::view(overlay, cx)))
    }

    pub fn window() -> WindowSpec<Overlay> {
        let spec = AppSpec {
            scenes: &[
                ("idle", |overlay: &mut Overlay| {
                    overlay.click_through = true;
                    overlay.status = Status::Idle
                }),
                ("capturing", |overlay: &mut Overlay| {
                    overlay.click_through = true;
                    overlay.status = Status::Capturing(Tier::Deep)
                }),
                ("failed", |overlay: &mut Overlay| {
                    overlay.status = Status::Failed(super::Failure {
                        message: cue_core::CaptureError::NoScreenAccess.to_string(),
                        needs_screen_access: true,
                    })
                }),
                ("searching", |overlay: &mut Overlay| {
                    if let Status::Session(session) = &mut overlay.status {
                        session.note = None;
                        session.pending = Some(Pending {
                            request: 1,
                            text: String::new(),
                            searching: Some("church of elleh location".into()),
                            cancel: Default::default(),
                        });
                    }
                }),
                ("fresh", |overlay: &mut Overlay| {
                    if let Status::Session(session) = &mut overlay.status {
                        session.conversation.turns.clear();
                        session.pending = None;
                        session.note = None;
                    }
                }),
                ("left", |overlay: &mut Overlay| {
                    overlay.click_through = true;
                    overlay.left_on_screen = true;
                    if let Status::Session(session) = &mut overlay.status {
                        session.pending = None;
                    }
                }),
                ("extra-large", |overlay: &mut Overlay| {
                    overlay.hub.state().config.overlay.text_size = TextSize::ExtraLarge
                }),
                ("small", |overlay: &mut Overlay| {
                    overlay.hub.state().config.overlay.text_size = TextSize::Small
                }),
                ("error", |overlay: &mut Overlay| {
                    if let Status::Session(session) = &mut overlay.status {
                        session.pending = None;
                        session.note = Some(Note::Error(
                            "Anthropic (Claude): the key was rejected. Check this key, or \
                             pick a model from another key in Cue's settings."
                                .into(),
                        ));
                    }
                }),
            ],
            ..AppSpec::new("Overlay preview", window_size(*ZOOM.end()), detached, view)
        };
        WindowSpec::new(WINDOW_KEY, spec).options(WindowOptions {
            visible: false,
            ..WindowOptions::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_state::AppState;

    #[test]
    fn zoom_is_the_text_size_on_top_of_the_systems() {
        assert_eq!(zoom_for(TextSize::Normal, 1.0), 1.0);
        assert_eq!(zoom_for(TextSize::Large, 1.0), 1.15);
        assert!((zoom_for(TextSize::Small, 1.25) - 1.125).abs() < 1e-6);
        // Windows offers up to 225%, which no display has room for.
        assert_eq!(zoom_for(TextSize::ExtraLarge, 2.25), *ZOOM.end());
        assert_eq!(zoom_for(TextSize::Small, 0.5), *ZOOM.start());
        assert_eq!(zoom_for(TextSize::Normal, f32::NAN), 1.0);
        assert_eq!(zoom_for(TextSize::Large, 0.0), 1.15);
    }

    #[test]
    fn the_window_grows_with_the_zoom() {
        assert_eq!(window_size(1.0), SIZE);
        assert_eq!(window_size(1.5), (630.0, 900.0));
    }

    #[test]
    fn a_resize_in_the_default_corner_is_not_a_move() {
        let mut overlay = Overlay::new(Hub::new(AppState::in_memory()));
        overlay.moved_to(1000.0, 24.0);
        assert_eq!(overlay.origin, Some((1000.0, 24.0)), "where it opened");

        overlay.resized_in_corner = true;
        // The zoom changes a frame before the window does: the same place, less exactly.
        overlay.moved_to(1000.2, 24.0);
        assert!(overlay.resized_in_corner);
        assert_eq!(overlay.origin, Some((1000.0, 24.0)));

        // The wider window keeps its right edge, so its origin shifts left.
        overlay.moved_to(937.0, 24.0);
        assert!(!overlay.resized_in_corner);
        assert_eq!(overlay.origin, Some((937.0, 24.0)));
        assert!(
            !overlay.saving_position,
            "nothing to save: the player moved nothing"
        );
    }
}
