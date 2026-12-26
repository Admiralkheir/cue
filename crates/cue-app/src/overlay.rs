//! The translucent panel that floats above the game: capture, question, streamed answer.

mod actions;
mod area;
mod dictation;
mod fallback;
mod plan;
mod read_aloud;
mod refresh;
mod voice;

use std::cell::Cell;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cue_core::providers::{self, Completion, Event, Options, ProviderError, Search, StopReason};
use cue_core::search::SearxNg;
use cue_core::{
    AnswerSettings, Capture, CaptureError, Config, Conversation, GameProfile, HintLevel,
    OverlayPosition, OverlaySettings, ProviderAccount, Role, TextSize, Tier, WebSearchMode,
    capture::capture_focused, secrets,
};
use rune::{
    Align, Availability, ConfiguredOverlay, Cursor, Cx, El, Key, KeyEvent, KeyPolicy, OverlayInput,
    OverlayOptions, OverlayPlacement, OverlaySpec, Pixels, ScreenEdge, ScrollSpec, SurfaceFit,
    TextEdit, TextStyle, Tx, WakeKey, col, el, icon, row, text,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant,
    Keybind, KeybindVariant, Kit, Markdown, SegmentedControl, Spinner, TextInput, glyphs,
};

use crate::app_state::Hub;
use crate::hotkeys::{self, Press};
use crate::i18n::{account_label, hint_level_label, tr};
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
/// The thumbnail of the capture, in points.
const THUMBNAIL: (f32, f32) = (96.0, 54.0);

const PANEL_KEY: &str = "panel";
const QUESTION_KEY: &str = "question";
const CONVERSATION_KEY: &str = "conversation";
const CAPTURE_AGE_WAKE: WakeKey = WakeKey::new(0);
const REQUEST_WAKE: WakeKey = WakeKey::new(3);
const MIN_READING_OPACITY: f32 = 0.9;

const TITLE: TextStyle = TextStyle::new(14.0, 600.0);
const BODY: TextStyle = TextStyle::new(13.0, 400.0);
const SMALL: TextStyle = TextStyle::new(11.5, 400.0);

static EXPAND: rune::Icon = rune::Icon {
    name: "cue-expand-capture",
    view: 16.0,
    body: r#"<path d="M3 6L8 11L13 6" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static COLLAPSE: rune::Icon = rune::Icon {
    name: "cue-collapse-capture",
    view: 16.0,
    body: r#"<path d="M3 10L8 5L13 10" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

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

/// One game window, its latest capture and the questions asked about it.
struct Session {
    id: u64,
    tier: Tier,
    capture: Capture,
    captured_at: Instant,
    capture_age_minutes: u64,
    area: area::Picker,
    /// None shows the normal suggestions. Favorites are private until opened.
    favorite_page: Option<usize>,
    details: bool,
    tactics: bool,
    /// Picked for this conversation, instead of the game's or the global level.
    hint_level: Option<HintLevel>,
    refreshing: bool,
    thumbnail: Option<Pixels>,
    conversation: Conversation,
    /// The answer still streaming in; it joins `conversation` once complete.
    pending: Option<Pending>,
    note: Option<Note>,
}

impl Session {
    fn history_label<'a>(&'a self, config: &'a Config) -> &'a str {
        self.game(config)
            .map_or(&self.capture.app_name, |game| &game.name)
    }

    fn game<'a>(&self, config: &'a Config) -> Option<&'a GameProfile> {
        config.game_for(&self.capture.app_name, &self.capture.title)
    }

    fn hint_level(&self, config: &Config) -> HintLevel {
        self.hint_level
            .or_else(|| self.game(config)?.hint_level)
            .unwrap_or(config.answers.hint_level)
    }

    /// The current streamed text takes precedence as soon as there is something to read.
    fn latest_answer(&self) -> Option<&str> {
        if let Some(pending) = &self.pending
            && !pending.text.trim().is_empty()
        {
            return Some(&pending.text);
        }
        self.conversation
            .turns
            .iter()
            .rev()
            .find(|turn| turn.role == Role::Assistant && !turn.text.trim().is_empty())
            .map(|turn| turn.text.as_str())
    }

    fn has_response(&self) -> bool {
        self.pending.is_some()
            || self.latest_answer().is_some()
            || matches!(self.note, Some(Note::Error(_)))
    }
}

struct Pending {
    /// Which request this is, so a stopped one that reports late isn't taken for the next.
    request: u64,
    text: String,
    /// A web search is running: its query, or an empty one when the provider doesn't say.
    searching: Option<String>,
    /// The fallback model, once it's the one being asked.
    fallback: Option<String>,
    cancel: Arc<AtomicBool>,
    started: Instant,
    first_text: Option<Duration>,
    waiting_seconds: u64,
}

impl Pending {
    fn new(request: u64) -> Self {
        Self {
            request,
            text: String::new(),
            searching: None,
            fallback: None,
            cancel: Default::default(),
            started: Instant::now(),
            first_text: None,
            waiting_seconds: 0,
        }
    }

    fn poll_wait(&mut self, tx: &mut Tx) -> bool {
        if self.first_text.is_some() {
            return false;
        }
        let elapsed = self.started.elapsed();
        let seconds = elapsed.as_secs();
        tx.wake_after_key(REQUEST_WAKE, Duration::from_secs(seconds + 1) - elapsed);
        std::mem::replace(&mut self.waiting_seconds, seconds) != seconds
    }
}

/// What the request thread sends back while the answer streams in.
enum Update {
    Text(String),
    Searching(Option<String>),
    /// The picked model failed, and this one is asked instead.
    Fallback(String),
}

enum Note {
    Info(String),
    Usage(String),
    /// Another model than the picked one answered. The details say why.
    Fallback {
        notice: String,
        details: String,
    },
    Error(String),
}

/// A finished answer, on its way back from the request thread.
struct Answer {
    /// The model and account that answered, and the cost if its rates are known.
    label: String,
    completion: Completion,
    switched: Option<fallback::Switched>,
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
    voice: voice::Voice,
    /// What the Windows recognizer understands, once the voice panel has asked.
    spoken_language: Option<dictation::SpokenLanguage>,
    playback: Option<read_aloud::Playback>,
    saving_chat: Option<u64>,
    /// Where the overlay is on screen, once it has been laid out.
    origin: Option<(f32, f32)>,
    moved_at: Instant,
    /// A thread is waiting for the overlay to stop moving, to save where it ended up.
    saving_position: bool,
    /// The system's text size, as the view last read it; 1 until the overlay is first drawn.
    system_text_scale: f32,
    /// The zoom the overlay's window is sized for.
    window_zoom: f32,
    wide: bool,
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
fn window_size(zoom: f32, wide: bool) -> (f32, f32) {
    ((if wide { 520.0 } else { SIZE.0 }) * zoom, SIZE.1 * zoom)
}

impl Overlay {
    pub fn new(hub: Hub) -> Self {
        // What `configure` sizes the window for, before the system's text size is known.
        let window_zoom = zoom_for(hub.state().config.overlay.text_size, 1.0);
        let wide = hub.state().config.panel.wide;
        Self {
            wide,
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
            voice: voice::Voice::Closed,
            spoken_language: None,
            playback: None,
            saving_chat: None,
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
        if enabled {
            self.voice = voice::Voice::Closed;
        }
        // Making the panel interactive from Settings restores its controls too.
        if !enabled {
            self.left_on_screen = false;
        }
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

    fn appearance<'a>(&self, config: &'a Config) -> &'a OverlaySettings {
        let profile = match &self.status {
            Status::Session(session) => session.game(config),
            _ => None,
        };
        profile
            .and_then(|game| game.overlay.as_ref())
            .unwrap_or(&config.overlay)
    }

    /// Resizes the window to hold the panel at its current zoom. Call it after the text size
    /// setting changes; the view zooms by itself, but only into the window it's given.
    pub fn fit_window(&mut self) {
        let text_size = self.appearance(&self.hub.state().config).text_size;
        self.fit_window_at(zoom_for(text_size, self.system_text_scale));
    }

    fn fit_window_at(&mut self, zoom: f32) {
        // A headless preview draws the panel alone, with no overlay window to resize.
        let wide = self.hub.state().config.panel.wide;
        if (zoom == self.window_zoom && wide == self.wide) || !self.hub.is_connected() {
            return;
        }
        self.wide = wide;
        self.window_zoom = zoom;
        let (width, height) = window_size(zoom, wide);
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
        self.voice = voice::Voice::Closed;
        self.playback = None;
        self.status = Status::Capturing(tier);
        // A hotkey isn't input in this window, so the change has to ask for its motion.
        tx.animated();

        // Capture before showing the overlay: on Windows, focusing it first would make
        // the overlay the foreground window instead of the game.
        let own_pid = std::process::id();
        // Read here, on the main thread, where AppKit keeps it current.
        let frontmost_pid = platform::frontmost_app_pid();
        let performance = self.hub.state().config.panel.performance;
        let overlay = self.hub.overlay().clone();
        in_background("cue-capture", move || {
            let capture = capture_focused(own_pid, frontmost_pid, performance);
            let captured_at = Instant::now();
            let thumbnail = capture
                .as_ref()
                .ok()
                .and_then(|capture| thumbnail_of(&capture.frame));
            overlay.update(move |overlay, tx| {
                overlay.start_session(tier, capture, captured_at, thumbnail, tx)
            });
        });
    }

    fn start_session(
        &mut self,
        tier: Tier,
        capture: Result<Capture, CaptureError>,
        captured_at: Instant,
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
                    captured_at,
                    capture_age_minutes: 0,
                    area: Default::default(),
                    refreshing: false,
                    favorite_page: None,
                    details: false,
                    tactics: false,
                    hint_level: None,
                    pending: None,
                    note: None,
                }))
            }
            Err(err) => {
                tracing::warn!(kind = err.kind(), "capture failed");
                Status::Failed(Failure {
                    needs_screen_access: matches!(err, CaptureError::NoScreenAccess),
                    message: capture_error(&err),
                })
            }
        };

        self.bring_up(tx);
        tx.animated();
    }

    /// Shows the overlay and asks for the keyboard, so the player can type.
    ///
    /// The overlay takes the keys without Cue becoming the active app where the platform
    /// allows it (macOS); elsewhere the game loses focus until the overlay is hidden again.
    fn bring_up(&mut self, tx: &mut Tx) {
        self.hidden = false;
        self.left_on_screen = false;
        self.fit_window();
        let overlay = self.hub.overlay().clone();
        overlay.show();
        self.set_click_through(false);
        overlay.request_keys();
        self.input.focused = true;
        tx.focus_when_shown(QUESTION_KEY, true);
    }

    fn submit(&mut self, tx: &mut Tx) {
        if self.voice.is_open() {
            return;
        }
        let question = self.input.text.trim().to_owned();
        let hub = self.hub.clone();
        let Status::Session(session) = &mut self.status else {
            return;
        };
        if question.is_empty()
            || session.pending.is_some()
            || session.area.is_open()
            || session.refreshing
        {
            return;
        }

        let (targets, answers, performance, hint_level) = {
            let state = hub.state();
            let config = &state.config;
            let game = session.game(config);
            // Notes may have changed since the capture.
            let hint_level = session.hint_level(config);
            session
                .conversation
                .refresh_game(&session.capture, game, hint_level);
            session.conversation.apply_language(config.answers.language);
            (
                fallback::targets(config, session.tier, game),
                config.answers.clone(),
                config.panel.performance,
                hint_level,
            )
        };
        let Some((picked, fallback)) = targets else {
            session.note = Some(Note::Error(missing_model(session.tier).into()));
            return;
        };

        // A detached preview can show sample model names, but must never send a request.
        if !hub.is_connected() {
            return;
        }
        self.playback = None;
        session.tactics = false;
        session.conversation.push(Role::User, question);
        self.next_request += 1;
        let request = self.next_request;
        let pending = Pending::new(request);
        let cancel = pending.cancel.clone();
        session.pending = Some(pending);
        session.note = None;
        let (id, tier) = (session.id, session.tier);
        let conversation = session
            .conversation
            .for_request(hint_level, answers.language);
        self.input.clear();
        tx.scroll_to_bottom(CONVERSATION_KEY);

        let overlay = hub.overlay().clone();
        in_background("cue-request", move || {
            let send = |update| {
                overlay.update(move |overlay, _| overlay.apply(id, request, update));
            };
            let has_text = Cell::new(false);
            let switch = |fallback: &fallback::Target| {
                let welcome = !has_text.get() && !cancel.load(Ordering::Relaxed);
                if welcome {
                    send(Update::Fallback(fallback.model.clone()));
                }
                welcome
            };
            let result = fallback::ask(&picked, fallback.as_ref(), &switch, &|target| {
                let question = Question {
                    account: &target.account,
                    model: &target.model,
                    tier,
                    answers: &answers,
                    conversation: &conversation,
                    performance,
                };
                request_answer(question, &cancel, &|update| {
                    if matches!(&update, Update::Text(text) if !text.trim().is_empty()) {
                        has_text.set(true);
                    }
                    send(update);
                })
            })
            .map(|answered| {
                let fallback::Target { account, model } = answered.target;
                let completion = answered.answer;
                let cost = hub
                    .state()
                    .record_usage(&account.id, model, &completion.usage);
                hub.settings().update(|_, _| {});
                // Shown under the answer, so it's clear which key paid for it.
                let label = answered.target.label();
                let label = match cost {
                    Some(usd) => format!("{label} · ≈ {}", crate::usage::format_usd(usd)),
                    None => label,
                };
                Answer {
                    label,
                    completion,
                    switched: answered.switched,
                }
            });
            overlay.update(move |overlay, tx| overlay.finish(id, request, result, tx));
        });
    }

    /// Puts the suggestion in the editor, where it can be changed before sending.
    fn suggest(&mut self, question: &str, tx: &mut Tx) {
        self.input.replace_text_recorded(question);
        if !self.has_keyboard && self.hub.is_connected() {
            self.hub.overlay().request_keys();
        }
        self.focus_question(tx);
    }

    /// Lets the player type right away. The key alone would focus the first button in the
    /// question box, the microphone.
    fn focus_question(&mut self, tx: &mut Tx) {
        self.input.focused = true;
        tx.focus(QUESTION_KEY, true);
    }

    fn choose_tactic(&mut self, question: &str, tx: &mut Tx) {
        let Status::Session(session) = &mut self.status else {
            return;
        };
        if !session.tactics
            || session.pending.is_some()
            || !cue_core::games::is_dota_app(&session.capture.app_name)
        {
            return;
        }
        session.tactics = false;
        let draft = self.input.text.trim();
        if draft.is_empty() || draft == question {
            self.suggest(question, tx);
        } else {
            self.suggest(&format!("{draft} {question}"), tx);
        }
    }

    fn select_tier(&mut self, tier: Tier) {
        if let Status::Session(session) = &mut self.status
            && session.pending.is_none()
        {
            session.tier = tier;
        }
    }

    /// Only for this conversation, from the next question on.
    fn change_hint_level(&mut self, tx: &mut Tx) {
        let Status::Session(session) = &mut self.status else {
            return;
        };
        if session.pending.is_some() {
            return;
        }
        let level = session.hint_level(&self.hub.state().config);
        session.hint_level = Some(level.next());
        self.focus_question(tx);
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
        if !pending.text.trim().is_empty() {
            session.conversation.push(Role::Assistant, pending.text);
            session.note = Some(Note::Info(tr("Stopped.", "Durduruldu.").into()));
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
                if pending.first_text.is_none() && !piece.trim().is_empty() {
                    pending.first_text = Some(pending.started.elapsed());
                }
                pending.searching = None;
                pending.text.push_str(&piece);
            }
            Update::Searching(query) => pending.searching = Some(query.unwrap_or_default()),
            Update::Fallback(model) => {
                pending.searching = None;
                pending.text.clear();
                pending.fallback = Some(model);
            }
        }
    }

    fn finish(&mut self, id: u64, request: u64, result: Result<Answer, String>, tx: &mut Tx) {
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

        let answer = match result {
            Ok(answer) => Some(answer),
            Err(message) => {
                session.note = Some(Note::Error(message));
                None
            }
        };
        let stop = answer.as_ref().map(|answer| &answer.completion.stop);
        let answered = stop.is_some_and(|stop| *stop != StopReason::Cancelled)
            && !pending.text.trim().is_empty();
        let successful = answered && stop == Some(&StopReason::EndTurn);
        let mut unanswered = None;
        if answered {
            session.conversation.push(Role::Assistant, pending.text);
        } else if let Some(question) = session.conversation.turns.pop() {
            // No answer: put the question back so it can be retried or edited.
            unanswered = Some(question.text);
        }
        if let Some(Answer {
            label,
            completion: Completion { stop, usage },
            switched,
        }) = answer
        {
            session.note = match stop {
                StopReason::EndTurn if !answered => Some(Note::Error(
                    tr(
                        "The model returned an empty answer. Try again.",
                        "Model boş yanıt döndürdü. Yeniden deneyin.",
                    )
                    .into(),
                )),
                StopReason::EndTurn => {
                    let searches = match usage.web_searches {
                        0 => String::new(),
                        1 => tr(" · 1 web search", " · 1 web araması").to_owned(),
                        count => format!(" · {count} {}", tr("web searches", "web araması")),
                    };
                    let cached = match usage.cached_input_tokens {
                        0 => String::new(),
                        count => format!(" ({count} {})", tr("cached", "önbellekten")),
                    };
                    let timing = pending.first_text.map_or_else(String::new, |first| {
                        format!(
                            " · {} {} · {} {}",
                            tr("First text", "İlk metin"),
                            crate::i18n::elapsed_label(first),
                            tr("Total", "Toplam"),
                            crate::i18n::elapsed_label(pending.started.elapsed()),
                        )
                    });
                    let usage = format!(
                        "{label} · {} {}{cached} / {} {}{searches}{timing}",
                        usage.input_tokens,
                        tr("input tokens", "girdi tokenı"),
                        usage.output_tokens,
                        tr("output tokens", "çıktı tokenı"),
                    );
                    Some(match switched {
                        Some(switched) => Note::Fallback {
                            notice: switched.notice,
                            details: format!("{}\n{usage}", switched.error),
                        },
                        None => Note::Usage(usage),
                    })
                }
                StopReason::MaxTokens => Some(Note::Error(
                    tr(
                        "The answer hit the length limit.",
                        "Yanıt uzunluk sınırına ulaştı.",
                    )
                    .into(),
                )),
                StopReason::Refusal(explanation) => Some(Note::Error(match explanation {
                    Some(explanation) => format!(
                        "{} {explanation}",
                        tr(
                            "The model declined to answer.",
                            "Model yanıt vermeyi reddetti."
                        )
                    ),
                    None => tr(
                        "The model declined to answer.",
                        "Model yanıt vermeyi reddetti.",
                    )
                    .into(),
                })),
                StopReason::Cancelled => None,
                StopReason::Other(reason) => Some(Note::Info(format!(
                    "{} {reason}",
                    tr("Stopped.", "Durduruldu.")
                ))),
            };
        }
        if let Some(question) = unanswered {
            self.input.replace_text(question);
        }
        // The finished answer can lay out a little taller than the streamed text did.
        tx.scroll_to_bottom(CONVERSATION_KEY);
        if successful {
            self.hub.mark_answered();
        }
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
        self.voice = voice::Voice::Closed;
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
        if !matches!(&self.status, Status::Session(session) if session.has_response()) {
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
        self.playback = None;
        self.voice = voice::Voice::Closed;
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

fn capture_error(error: &CaptureError) -> String {
    match error {
        CaptureError::NoScreenAccess => tr(
            "Allow Cue under System Settings › Privacy & Security › Screen & System Audio Recording, then reopen Cue. If Cue is already allowed, remove it and add it again.",
            "Sistem Ayarları › Gizlilik ve Güvenlik › Ekran ve Sistem Sesi Kaydı bölümünde Cue’ya izin verip uygulamayı yeniden açın. İzin zaten varsa Cue’yu listeden kaldırıp yeniden ekleyin.",
        )
        .into(),
        CaptureError::NoTarget => tr(
            "Bring the game window to the front and try again.",
            "Oyun penceresini öne getirip yeniden deneyin.",
        )
        .into(),
        CaptureError::Capture(error) => format!("{} {error}", tr("Couldn’t capture the screen.", "Ekran görüntüsü alınamadı.")),
        CaptureError::Encode(error) => format!("{} {error}", tr("Couldn’t encode the capture.", "Ekran görüntüsü kodlanamadı.")),
    }
}

fn request_target<'a>(
    config: &'a Config,
    tier: Tier,
    game: Option<&'a GameProfile>,
) -> Option<(&'a ProviderAccount, &'a str)> {
    let model = config.model_for_game(tier, game)?;
    Some((config.account(&model.account_id)?, &model.model))
}

fn missing_model(tier: Tier) -> &'static str {
    match tier {
        Tier::Fast => tr(
            "Pick a fast model in Cue’s settings.",
            "Cue ayarlarından hızlı bir model seçin.",
        ),
        Tier::Deep => tr(
            "Pick a deep model in Cue’s settings.",
            "Cue ayarlarından derinlemesine yanıt veren bir model seçin.",
        ),
    }
}

fn tier_label(tier: Tier) -> &'static str {
    match tier {
        Tier::Fast => tr("Fast", "Hızlı"),
        Tier::Deep => tr("Deep", "Ayrıntılı"),
    }
}

/// Runs `work` off the UI thread.
fn in_background(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(err) = std::thread::Builder::new().name(name.into()).spawn(work) {
        tracing::error!("couldn't start the {name} thread: {err}");
    }
}

/// Use the same uncropped preview for the thumbnail and the larger area picker.
fn thumbnail_of(frame: &cue_core::EncodedFrame) -> Option<Thumbnail> {
    let image = image::load_from_memory_with_format(&frame.jpeg, image::ImageFormat::Jpeg)
        .inspect_err(|err| tracing::warn!("couldn't decode the capture for its thumbnail: {err}"))
        .ok()?;
    let small = image.thumbnail(720, 384).into_rgba8();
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

fn suggested_questions<'a>(
    game: Option<&'a GameProfile>,
    app: &str,
    language: cue_core::Language,
) -> Vec<&'a str> {
    let questions: Vec<_> = game
        .into_iter()
        .flat_map(|game| &game.questions)
        .map(|question| question.trim())
        .filter(|question| !question.is_empty())
        .take(GameProfile::MAX_QUESTIONS)
        .collect();
    if questions.is_empty() && cue_core::games::is_dota_app(app) {
        cue_core::games::dota_questions(game.and_then(GameProfile::dota_profile), language).into()
    } else if questions.is_empty() {
        vec![
            tr("What should I do here?", "Burada ne yapmalıyım?"),
            tr("Explain what’s on screen", "Ekrandakileri açıklar mısın?"),
            tr("Any tips for this part?", "Bu bölüm için ipucu var mı?"),
        ]
    } else {
        questions
    }
}

#[derive(Default)]
struct Favorites {
    count: usize,
    page: Option<usize>,
    questions: Vec<String>,
}

impl Favorites {
    const PER_PAGE: usize = 3;

    fn for_session(session: &Session, state: &crate::app_state::AppState) -> Self {
        let Ok(library) = state.history.try_lock() else {
            return Self::default();
        };
        let items = library.favorite_questions(session.history_label(&state.config));
        let count = items.len();
        if count == 0 {
            return Self::default();
        }
        let page = session
            .favorite_page
            .map(|n| n.min((count - 1) / Self::PER_PAGE));
        let questions = page.map_or_else(Vec::new, |n| {
            items
                .into_iter()
                .skip(n * Self::PER_PAGE)
                .take(Self::PER_PAGE)
                .map(str::to_owned)
                .collect()
        });
        Self {
            count,
            page,
            questions,
        }
    }

    fn controls(&self, k: &Kit) -> El {
        let title = format!("{} ({})", tr("Favorites", "Favoriler"), self.count);
        let pages = self.count.div_ceil(Self::PER_PAGE);
        row()
            .key("question-source")
            .w_full()
            .items_center()
            .justify_between()
            .child(
                SegmentedControl::new(
                    &[tr("Suggestions", "Öneriler"), &title],
                    Some(usize::from(self.page.is_some())),
                )
                .label(tr("Question source", "Soru kaynağı"))
                .fit()
                .on_pick(|overlay: &mut Overlay, choice, _| {
                    if let Status::Session(session) = &mut overlay.status {
                        session.favorite_page = (choice == 1).then_some(0);
                    }
                })
                .build(k)
                .key("question-tabs"),
            )
            .children(self.page.filter(|_| pages > 1).map(|page| {
                Button::new(format!("{} {}/{} ›", tr("Page", "Sayfa"), page + 1, pages))
                    .variant(ButtonVariant::Outline)
                    .on_press(move |overlay: &mut Overlay| {
                        if let Status::Session(session) = &mut overlay.status {
                            session.favorite_page = Some((page + 1) % pages);
                        }
                    })
                    .build(k)
                    .key("next-favorites")
            }))
    }
}

fn suggestions(theme: &OverlayTheme, k: &Kit, questions: Vec<String>, favorites: Favorites) -> El {
    let heading = if favorites.count > 0 {
        favorites.controls(k)
    } else {
        text(tr(
            "Start with a question you can edit",
            "Düzenleyebileceğiniz bir soruyla başlayın",
        ))
        .font(SMALL)
        .color(theme.muted())
    };
    let questions = if favorites.page.is_some() {
        favorites.questions
    } else {
        questions
    };
    let chips = questions.into_iter().enumerate().map(|(index, question)| {
        let caption = question.clone();
        el().key(format!("suggestion-{index}"))
            .role("button")
            .label(caption.clone())
            .description(tr("Fill in the question box", "Soruyu metin kutusuna ekle"))
            .focusable(true)
            .focus_ring(2.0, 2.0, theme.accent())
            .max_w(SIZE.0 - 72.0)
            .px(10.0)
            .py(5.0)
            .radius(13.0)
            .border(1.0, theme.border())
            .hover(theme.text().alpha(0.08))
            .press_scale(0.97)
            .cursor(Cursor::Pointer)
            .on_press_tx(move |overlay: &mut Overlay, tx| overlay.suggest(&question, tx))
            .child(
                text(caption)
                    .font(SMALL)
                    .color(theme.text())
                    .wrap_anywhere()
                    .max_lines(2),
            )
    });
    col()
        .key("suggestions")
        .w_full()
        .gap(8.0)
        .transition(ui::rise())
        .child(heading)
        .child(
            row()
                .key("chips")
                .w_full()
                .flex_wrap()
                .gap(6.0)
                .children(chips),
        )
}

fn pending_status(pending: &Pending) -> Option<String> {
    match pending.searching.as_deref() {
        Some("") => Some(tr("Searching the web…", "Web’de aranıyor…").into()),
        Some(query) => Some(
            tr(
                "Searching the web for “{query}”…",
                "Web’de “{query}” aranıyor…",
            )
            .replace("{query}", query),
        ),
        None if pending.text.trim().is_empty() => {
            let thinking = match &pending.fallback {
                Some(model) => {
                    tr("Asking {model} instead…", "{model} deneniyor…").replace("{model}", model)
                }
                None => tr("Thinking…", "Düşünüyor…").to_owned(),
            };
            Some(match pending.waiting_seconds {
                0 => thinking,
                seconds => format!("{thinking} · {seconds} {}", tr("s", "sn")),
            })
        }
        None => None,
    }
}

fn capture_age(minutes: u64) -> String {
    match minutes {
        0 => tr("Just now", "Az önce").into(),
        _ => format!("{minutes} {}", tr("min ago", "dk önce")),
    }
}

fn resume_hint(k: &Kit, theme: &OverlayTheme, resume: &[String]) -> El {
    key_hint(
        k,
        theme,
        "resume-keys",
        resume,
        tr("resume chat", "sohbete dön"),
    )
}

/// The click-through panel cannot be scrolled. Let Rune ellipsize at a line
/// boundary and preserve the original Markdown in the full conversation.
fn compact_text(markdown: &str) -> String {
    plain_text(markdown, 5)
}

fn plain_text(markdown: &str, blocks: usize) -> String {
    rune_kit::markdown::Rendered::new(markdown)
        .texts()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .take(blocks)
        .collect::<Vec<_>>()
        .join("\n")
}

fn compact_view(session: &Session, theme: &OverlayTheme, k: &Kit) -> El {
    let status = session.pending.as_ref().map(|pending| {
        if pending.searching.is_some() {
            tr("Searching the web…", "Web’de aranıyor…").into()
        } else {
            pending_status(pending).unwrap_or_else(|| tr("Answering…", "Yanıtlanıyor…").into())
        }
    });
    let error = match &session.note {
        Some(Note::Error(error)) => Some(error),
        _ => None,
    };
    col()
        .key("compact")
        .w_full()
        .gap(4.0)
        .children(status.map(|status| waiting(k, theme, "status", status)))
        .children(session.latest_answer().map(|answer| {
            if session.pending.is_none()
                && let Some(plan) = plan::compact(answer, theme, k)
            {
                return plan;
            }
            text(compact_text(answer))
                .key("latest-answer")
                .w_full()
                .font(rune::TextStyle::new(14.0, 450.0))
                .color(theme.text())
                .wrap_anywhere()
                .max_lines(4)
        }))
        .children(error.map(|message| {
            label(message, SMALL, theme.error())
                .key("note")
                .max_lines(2)
        }))
}

fn tactic_buttons(
    theme: &OverlayTheme,
    tactics: impl IntoIterator<Item = (&'static str, &'static str)>,
) -> El {
    let buttons = tactics
        .into_iter()
        .enumerate()
        .map(|(i, (label, question))| {
            let color = if i == 0 { theme.accent() } else { theme.text() };
            row()
                .key(format!("tactic-{i}"))
                .role("button")
                .label(label)
                .description(question)
                .focusable(true)
                .focus_ring(2.0, 2.0, theme.accent())
                .cursor(Cursor::Pointer)
                .grow(1.0)
                .center()
                .px(6.0)
                .h(26.0)
                .radius(6.0)
                .fill(color.alpha(if i == 0 { 0.14 } else { 0.06 }))
                .border(
                    1.0,
                    if i == 0 {
                        color.alpha(0.5)
                    } else {
                        theme.border()
                    },
                )
                .hover(color.alpha(0.17))
                .press_scale(0.97)
                .on_press_tx(move |overlay: &mut Overlay, tx| overlay.choose_tactic(question, tx))
                .child(text(label).font(TextStyle::new(12.0, 500.0)).color(color))
        });
    col()
        .key("tactics")
        .w_full()
        .gap(5.0)
        .child(
            text(tr(
                "Choose a topic to add a question",
                "Taslağa soru eklemek için konu seçin",
            ))
            .font(SMALL)
            .color(theme.muted()),
        )
        .child(row().w_full().flex_wrap().gap(5.0).children(buttons))
}

fn response_note(theme: &OverlayTheme, message: &str, is_error: bool) -> El {
    let color = if is_error {
        theme.error()
    } else {
        theme.text()
    };
    col()
        .key("note")
        .w_full()
        .max_h(52.0)
        .scroll(ScrollSpec::default())
        .transition(ui::rise())
        .child(label(message, SMALL, color))
}

fn request_model_row(
    tier: Tier,
    model: Option<String>,
    other_tier: Option<Tier>,
    hint_level: HintLevel,
    theme: &OverlayTheme,
    k: &Kit,
) -> El {
    let model_color = if model.is_some() {
        theme.text()
    } else {
        theme.error()
    };
    row()
        .key("request-model")
        .w_full()
        .gap(8.0)
        .items_center()
        .child(
            text(model.unwrap_or_else(|| missing_model(tier).into()))
                .font(SMALL)
                .color(model_color)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            Button::new(format!(
                "{}: {}",
                tr("Help", "Yardım"),
                hint_level_label(hint_level)
            ))
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Regular)
            .on_press_tx(Overlay::change_hint_level)
            .build(k)
            .key("hint-level"),
        )
        .children(other_tier.map(|tier| {
            let action = match tier {
                Tier::Fast => tr("Use Fast", "Hızlıya geç"),
                Tier::Deep => tr("Use Deep", "Ayrıntılıya geç"),
            };
            Button::new(action)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press(move |overlay: &mut Overlay| overlay.select_tier(tier))
                .build(k)
        }))
}

fn session_view(
    session: &Session,
    overlay: &Overlay,
    theme: &OverlayTheme,
    k: &Kit,
    resume: &[String],
) -> El {
    let hub = &overlay.hub;
    let capture = &session.capture;
    let fresh = session.conversation.turns.is_empty() && session.pending.is_none();
    if overlay.voice.is_open() {
        return voice::view(overlay, theme, k);
    }
    if session.area.is_open() {
        return area::view(session, theme, k);
    }
    let frame = session
        .conversation
        .image
        .as_ref()
        .unwrap_or(&capture.frame);
    let dota = cue_core::games::is_dota_app(&capture.app_name);
    let show_tactics =
        dota && session.tactics && session.pending.is_none() && !overlay.left_on_screen;
    let (title, notes_label, suggestions_to_show, model, other_tier, hint_level, tactics) = {
        let state = hub.state();
        let config = &state.config;
        let game = session.game(config);
        // A profile names the game; otherwise show what was captured.
        let title = match game {
            Some(game) => game.name.clone(),
            None if capture.title.is_empty() || capture.title == capture.app_name => {
                capture.app_name.clone()
            }
            None if capture
                .title
                .replace(' ', "")
                .eq_ignore_ascii_case(&capture.app_name) =>
            {
                capture.title.clone()
            }
            None => format!("{} — {}", capture.app_name, capture.title),
        };
        let notes_label = match game {
            Some(game) if !game.notes.is_empty() => tr("Edit notes", "Notları düzenle"),
            Some(_) => tr("Add notes", "Not ekle"),
            None => tr("Add a profile", "Profil ekle"),
        };
        let tactics = show_tactics.then(|| {
            cue_core::games::dota_tactics(game.and_then(GameProfile::dota_profile), config.language)
        });
        let suggestions_to_show = (fresh && !overlay.left_on_screen && !show_tactics).then(|| {
            let questions = suggested_questions(game, &capture.app_name, config.language)
                .into_iter()
                .map(str::to_owned)
                .collect();
            (questions, Favorites::for_session(session, &state))
        });
        let alternate = match session.tier {
            Tier::Fast => Tier::Deep,
            Tier::Deep => Tier::Fast,
        };
        let model = request_target(config, session.tier, game)
            .map(|(account, model)| format!("{model} · {}", account_label(account)));
        let other_tier = request_target(config, alternate, game).map(|_| alternate);
        (
            title,
            notes_label,
            suggestions_to_show,
            model,
            other_tier,
            session.hint_level(config),
            tactics,
        )
    };

    let mut thumbnail = el()
        .key("thumbnail")
        .size(
            if session.details { THUMBNAIL.0 } else { 54.0 },
            if session.details { THUMBNAIL.1 } else { 30.0 },
        )
        .clip_rounded(6.0)
        .fill(theme.border());
    if let Some(pixels) = &session.thumbnail {
        thumbnail = thumbnail.pixels_fit(pixels, SurfaceFit::Fit);
    }
    let (app, window_title) = (capture.app_name.clone(), capture.title.clone());
    let about = col()
        .key("about")
        .role("button")
        .label(if session.details {
            tr("Hide capture details", "Görüntü ayrıntılarını gizle")
        } else {
            tr("Show capture details", "Görüntü ayrıntılarını göster")
        })
        .focusable(true)
        .focus_ring(2.0, 2.0, theme.accent())
        .cursor(Cursor::Pointer)
        .on_press(|overlay: &mut Overlay| {
            if let Status::Session(session) = &mut overlay.status {
                session.details = !session.details;
            }
        })
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(5.0)
                .child(
                    text(title)
                        .font(BODY)
                        .color(theme.text())
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    icon(if session.details { &COLLAPSE } else { &EXPAND }, 12.0)
                        .color(theme.accent()),
                ),
        )
        .child(
            text(capture_age(session.capture_age_minutes))
                .font(SMALL)
                .color(theme.muted())
                .truncate(),
        );
    let details = session.details.then(|| {
        row()
            .w_full()
            .key("details")
            .items_center()
            .gap(10.0)
            .child(
                text(format!("{}×{}", frame.width, frame.height))
                    .font(SMALL)
                    .color(theme.muted()),
            )
            .child(
                text(notes_label)
                    .key("game-notes")
                    .role("link")
                    .font(SMALL)
                    .color(theme.accent())
                    .cursor(Cursor::Pointer)
                    .focusable(true)
                    .focus_ring(2.0, 2.0, theme.accent())
                    .on_press(move |overlay: &mut Overlay| {
                        game_editor::edit_window(&overlay.hub, &app, &window_title)
                    }),
            )
    });

    let turns = session
        .conversation
        .turns
        .iter()
        .enumerate()
        .map(|(index, turn)| match turn.role {
            Role::User if index > 0 && index == session.conversation.image_turn => col()
                .key(format!("turn-{index}"))
                .w_full()
                .gap(6.0)
                .child(
                    text(tr("Updated view", "Güncel görüntü"))
                        .font(SMALL)
                        .color(theme.accent()),
                )
                .child(question_bubble(
                    theme,
                    "current-question".into(),
                    &turn.text,
                )),
            Role::User => question_bubble(theme, format!("turn-{index}"), &turn.text),
            Role::Assistant => col()
                .key(format!("turn-{index}"))
                .w_full()
                .child(plan::answer(&turn.text, theme, k)),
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
        .and_then(pending_status)
        .map(|status| waiting(k, theme, "status", status));
    let note = session.note.as_ref().and_then(|note| match note {
        Note::Usage(_) if !session.details => None,
        Note::Usage(text) | Note::Info(text) => Some(response_note(theme, text, false)),
        Note::Fallback { notice, details } if session.details => {
            Some(response_note(theme, &format!("{notice}\n{details}"), false))
        }
        Note::Fallback { notice, .. } => Some(response_note(theme, notice, false)),
        Note::Error(text) => Some(response_note(theme, text, true)),
    });

    // Back in the game, the panel is only there to be read: the question box gives way to
    // how to pick the conversation up again.
    let composer = if overlay.left_on_screen {
        resume_hint(k, theme, resume)
    } else {
        let action = if session.pending.is_some() {
            IconButton::new(&ui::STOP)
                .label(tr("Stop answering", "Yanıtı durdur"))
                .on_press(Overlay::stop)
                .build(k)
        } else {
            IconButton::new(&ui::SEND)
                .label(tr("Send", "Gönder"))
                .disabled(
                    model.is_none() || session.refreshing || overlay.input.text.trim().is_empty(),
                )
                .on_press_tx(|overlay: &mut Overlay, tx| overlay.submit(tx))
                .build(k)
        };
        let mut question = TextInput::new(&overlay.input)
            .width(None)
            .large()
            .label(tr("Question", "Soru"))
            .placeholder(tr("Ask about this screen…", "Bu ekran hakkında sorun…"))
            .trailing(action);
        if dictation::is_supported() && session.pending.is_none() && !session.refreshing {
            question = question.leading(voice::button(k));
        }
        let typing = overlay.has_keyboard && overlay.input.focused;
        let (focus_text, focus_color) = if typing {
            (tr("Ready to type", "Yazmaya hazır"), theme.accent())
        } else {
            (
                tr(
                    "Click the question box to type",
                    "Yazmak için soru kutusuna tıklayın",
                ),
                theme.text(),
            )
        };
        col()
            .key("composer")
            .w_full()
            .gap(4.0)
            .children(
                session.pending.is_none().then(|| {
                    request_model_row(session.tier, model, other_tier, hint_level, theme, k)
                }),
            )
            .child(
                el().key(QUESTION_KEY).w_full().child(
                    question
                        .on_edit(|overlay: &mut Overlay| &mut overlay.input)
                        .on_submit(|overlay: &mut Overlay, tx| overlay.submit(tx))
                        .build(k),
                ),
            )
            .children((!typing || session.details).then(|| {
                row()
                    .key("keys")
                    .items_center()
                    .flex_wrap()
                    .gap(10.0)
                    .child(text(focus_text).font(SMALL).color(focus_color))
                    .children((session.pending.is_none() && !session.refreshing).then(|| {
                        key_hint(
                            k,
                            theme,
                            "send-key",
                            &["↩".to_owned()],
                            tr("send", "gönder"),
                        )
                    }))
                    .child(key_hint(
                        k,
                        theme,
                        "hide-key",
                        &["Esc".to_owned()],
                        tr("hide", "gizle"),
                    ))
            }))
    };

    // When the thumbnail grows, put the actions below the title so translated
    // button labels cannot squeeze the game name and capture age out of view.
    let (capture_info, about) = if session.details {
        (col().gap(4.0).h(62.0), about.grow(0.0).w_full())
    } else {
        (row().gap(7.0).items_center(), about)
    };
    col()
        .key(format!("session-{}", session.id))
        .w_full()
        .gap(7.0)
        .transition(ui::rise())
        .child(
            row()
                .key("capture")
                .w_full()
                .gap(7.0)
                .items_center()
                .child(thumbnail)
                .child(
                    capture_info
                        .key("capture-info")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .child(about)
                        .children((session.pending.is_none() && !overlay.left_on_screen).then(
                            || {
                                if session.refreshing {
                                    el().w(108.0).child(waiting(
                                        k,
                                        theme,
                                        "refreshing",
                                        tr("Updating…", "Yenileniyor…"),
                                    ))
                                } else {
                                    row()
                                        .key("capture-controls")
                                        .gap(4.0)
                                        .children(dota.then(|| {
                                            Button::new(tr("Tactics", "Taktik"))
                                                .variant(if show_tactics {
                                                    ButtonVariant::Contrast
                                                } else {
                                                    ButtonVariant::Outline
                                                })
                                                .on_press(|overlay: &mut Overlay| {
                                                    if let Status::Session(session) =
                                                        &mut overlay.status
                                                    {
                                                        session.tactics = !session.tactics;
                                                    }
                                                })
                                                .build(k)
                                                .key("tactics-toggle")
                                        }))
                                        .children(
                                            (capture.source.is_some() || !hub.is_connected()).then(
                                                || {
                                                    Button::new(tr("Refresh", "Yenile"))
                                                        .variant(ButtonVariant::Outline)
                                                        .on_press(refresh::start)
                                                        .build(k)
                                                        .key("refresh-image")
                                                },
                                            ),
                                        )
                                        .children(
                                            session
                                                .thumbnail
                                                .is_some()
                                                .then(|| session.area.button(k)),
                                        )
                                }
                            },
                        )),
                ),
        )
        .children(details)
        .children((!fresh || !show_tactics).then(|| {
            col()
                .key(CONVERSATION_KEY)
                .w_full()
                .gap(7.0)
                .max_h(if session.pending.is_some() {
                    258.0
                } else if show_tactics {
                    140.0
                } else {
                    218.0
                })
                .padding(8.0)
                .radius(8.0)
                .fill(theme.background(MIN_READING_OPACITY))
                .scroll(if fresh {
                    ScrollSpec::default()
                } else {
                    ScrollSpec::stick_bottom()
                })
                .children(
                    suggestions_to_show
                        .map(|(questions, favorites)| suggestions(theme, k, questions, favorites)),
                )
                .children(turns)
                .children(pending_answer)
                .children(status)
        }))
        .children(note)
        .children(tactics.map(|topics| tactic_buttons(theme, topics)))
        .child(composer)
}

fn view(overlay: &Overlay, cx: &mut Cx<Overlay>) -> El {
    let hub = &overlay.hub;
    let (theme, opacity, text_size, ask, ask_deep, resume, ready, compact, square, performance) = {
        let state = hub.state();
        let config = &state.config;
        let appearance = overlay.appearance(config);
        let resume = if config.hotkeys.show.trim().is_empty() {
            &config.hotkeys.ask
        } else {
            &config.hotkeys.show
        };
        (
            themes::find(&appearance.theme).with_accent(&config.panel.accent),
            appearance.opacity(),
            appearance.text_size,
            hotkeys::keycaps(&config.hotkeys.ask),
            hotkeys::keycaps(&config.hotkeys.ask_deep),
            hotkeys::keycaps(resume),
            config.fast_model.is_some() || config.deep_model.is_some(),
            overlay.left_on_screen && config.overlay.compact,
            config.panel.square_corners,
            config.panel.performance,
        )
    };
    // Everything below is laid out at the normal size and drawn this much larger, as a
    // browser zooms a page; `Overlay::fit_window` sizes the window to match.
    let system_text_scale = cx.system_text_scale();
    let zoom = zoom_for(text_size, system_text_scale);
    cx.zoom(zoom);
    let theme = &theme;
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
            .child(label(
                tr(
                    "Ask about what’s on your screen",
                    "Ekranınızdaki içerik hakkında sorun",
                ),
                BODY,
                theme.text(),
            ))
            .child(key_hint(
                k,
                theme,
                "ask",
                &ask,
                tr("Quick answer", "Hızlı yanıt"),
            ))
            .child(key_hint(
                k,
                theme,
                "ask-deep",
                &ask_deep,
                tr("Deeper answer", "Derinlemesine yanıt"),
            ))
            .children((!ready).then(|| {
                label(
                    tr(
                        "Choose a provider and model in Cue’s settings.",
                        "Cue ayarlarından bir sağlayıcı ve model seçin.",
                    ),
                    SMALL,
                    k.c.warning.fg,
                )
                .key("not-ready")
            })),
        Status::Capturing(_) => waiting(
            k,
            theme,
            "capturing",
            tr("Capturing the game window…", "Oyun penceresi yakalanıyor…"),
        ),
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
                        Button::new(tr("Open System Settings", "Sistem Ayarlarını Aç"))
                            .variant(ButtonVariant::Outline)
                            .on_press(|_: &mut Overlay| platform::open_screen_recording_settings())
                            .build(k),
                    )
                }),
            )
            .child(key_hint(
                k,
                theme,
                "retry",
                &ask,
                tr("to try again", "yeniden dene"),
            )),
        Status::Session(session) if compact => compact_view(session, theme, k),
        Status::Session(session) => session_view(session, overlay, theme, k, &resume),
    };

    // The header is the drag handle; its buttons sit beside the handle, so a press on one
    // isn't the start of a drag.
    let mut handle = row()
        .key("drag-handle")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h(if compact { 20.0 } else { 26.0 })
        .gap(8.0)
        .items_center()
        .child(text("Cue").font(TITLE).color(theme.text()))
        .children(tier.filter(|_| !compact).map(|tier| {
            el().key("tier").transition(ui::rise()).child(
                Badge::new(tier_label(tier))
                    .variant(BadgeVariant::Accent)
                    .build(k),
            )
        }));
    if !overlay.click_through {
        handle = handle.cursor(Cursor::Grab).window_drag();
    }
    // Only while the panel takes clicks; otherwise they'd be buttons that can't be pressed.
    let buttons = (!overlay.click_through && !compact).then(|| {
        row()
            .key("header-buttons")
            .gap(2.0)
            .children(actions::buttons(overlay, k))
            .child(
                IconButton::new(&ui::SLIDERS)
                    .variant(IconButtonVariant::Ghost)
                    .label(tr("Open Cue’s settings", "Cue ayarlarını aç"))
                    .on_press(|overlay: &mut Overlay| overlay.hub.settings().open())
                    .build(k),
            )
            .child(
                IconButton::new(k.glyph.close)
                    .variant(IconButtonVariant::Ghost)
                    .label(tr("Hide (Esc)", "Gizle (Esc)"))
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
        .children(compact.then(|| resume_hint(k, theme, &resume)))
        .children(buttons);

    // The window is transparent; only this rounded panel is drawn.
    let panel = col()
        .key(PANEL_KEY)
        .hit()
        .w_full()
        .gap(if compact { 4.0 } else { 7.0 })
        .padding(if compact { 8.0 } else { 11.0 })
        .radius(if square { 3.0 } else { 14.0 })
        .fill(theme.background(if compact {
            opacity.max(MIN_READING_OPACITY)
        } else {
            opacity
        }))
        .border(1.0, theme.border());
    let panel = if performance {
        panel
    } else {
        panel.shadow(8.0, 24.0, rune::Color::BLACK.alpha(0.35))
    };
    let panel = panel
        .on_screen_layout(move |overlay: &mut Overlay, [x, y, _, _]| {
            overlay.system_text_scale = system_text_scale;
            overlay.fit_window_at(zoom);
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

fn poll_overlay(overlay: &mut Overlay, _: f64, tx: &mut Tx) -> bool {
    if overlay.hidden {
        return false;
    }
    let voice_changed = voice::poll(overlay, tx);
    let playback_changed = actions::poll(overlay, tx);
    let Status::Session(session) = &mut overlay.status else {
        return false;
    };
    let age = session.captured_at.elapsed();
    let minutes = age.as_secs() / 60;
    let next_minute = Duration::from_secs((minutes + 1) * 60);
    tx.wake_after_key(CAPTURE_AGE_WAKE, next_minute.saturating_sub(age));
    let waiting_changed = session.pending.as_mut().is_some_and(|p| p.poll_wait(tx));
    std::mem::replace(&mut session.capture_age_minutes, minutes) != minutes
        || waiting_changed
        || voice_changed
        || playback_changed
}

/// The overlay as Rune should make it: where the player last left it, or in the top-right
/// corner of the primary display, above the game and without taking its focus. While idle it
/// lets clicks through to the game.
pub fn configure(hub: &Hub) -> ConfiguredOverlay<Overlay> {
    let (saved, text_size, wide) = {
        let state = hub.state();
        (
            state.config.overlay.position,
            state.config.overlay.text_size,
            state.config.panel.wide,
        )
    };
    // The system's text size isn't known until the overlay is drawn; it's resized then.
    let size = window_size(zoom_for(text_size, 1.0), wide);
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
    .poll(poll_overlay)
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
    performance: bool,
}

/// Why a request failed. Only `kind` and `status` go in the log: the message is the
/// provider's own and can repeat the question.
struct RequestFailure {
    message: String,
    kind: &'static str,
    status: Option<u16>,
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
        performance,
    } = question;
    let name = account_label(account);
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
    let explain = |err: &ProviderError| {
        if account.kind == cue_core::ProviderKind::Evren {
            return format!("{name}: {}", crate::i18n::evren_error(err));
        }
        let rejected_key = matches!(
            err,
            ProviderError::MissingKey
                | ProviderError::Http {
                    status: 401 | 403,
                    ..
                }
        );
        let hint = if !account.kind.needs_api_key() {
            tr(
                " Check that Ollama is running and the local vision model is installed.",
                " Ollama'nın çalıştığını ve yerel görsel modelin yüklü olduğunu kontrol edin.",
            )
        } else if rejected_key {
            tr(
                " Check this key or pick a model linked to another key in Cue’s settings.",
                " Bu anahtarı kontrol edin veya Cue ayarlarından başka bir anahtara bağlı model seçin.",
            )
        } else {
            ""
        };
        format!("{name}: {err}{hint}")
    };
    let describe = |err: ProviderError| RequestFailure {
        message: explain(&err),
        kind: err.kind(),
        status: err.status(),
    };
    let key = if account.kind.needs_api_key() {
        secrets::api_key(&account.id)
    } else {
        Ok(None)
    };
    let result = key
        .map_err(|err| RequestFailure {
            message: format!("{name}: {err}"),
            kind: "keychain",
            status: None,
        })
        .and_then(|key| providers::connect(account, key).map_err(describe))
        .and_then(|client| {
            stream_answer(
                &*client,
                model,
                options,
                conversation,
                cancel,
                updates,
                performance,
            )
            .map_err(describe)
        });
    let elapsed_ms = started.elapsed().as_millis() as u64;
    match &result {
        Ok(completion) => tracing::info!(
            provider,
            model,
            input_tokens = completion.usage.input_tokens,
            cached_input_tokens = completion.usage.cached_input_tokens,
            output_tokens = completion.usage.output_tokens,
            web_searches = completion.usage.web_searches,
            elapsed_ms,
            "answered"
        ),
        Err(failure) => tracing::warn!(
            provider,
            model,
            kind = failure.kind,
            status = failure.status,
            elapsed_ms,
            "request failed"
        ),
    }
    result.map_err(|failure| failure.message)
}

fn stream_answer(
    client: &dyn providers::Provider,
    model: &str,
    options: Options<'_>,
    conversation: &Conversation,
    cancel: &AtomicBool,
    updates: &dyn Fn(Update),
    performance: bool,
) -> Result<Completion, ProviderError> {
    let mut batch = StreamBatch::default();
    let result = client.stream(model, options, conversation, &mut |event| {
        if cancel.load(Ordering::Relaxed) {
            return ControlFlow::Break(());
        }
        batch.push(event, performance, updates);
        ControlFlow::Continue(())
    });
    if !cancel.load(Ordering::Relaxed) {
        batch.flush(updates);
    }
    result
}

/// Keep the first token immediate. In performance mode, merge rapid updates
/// before scheduling a redraw and Markdown layout on the UI thread.
#[derive(Default)]
struct StreamBatch {
    text: String,
    last: Option<Instant>,
}

impl StreamBatch {
    fn push(&mut self, event: Event<'_>, performance: bool, emit: &dyn Fn(Update)) {
        match event {
            Event::Text(piece) => {
                self.text.push_str(piece);
                if !performance
                    || self
                        .last
                        .is_none_or(|time| time.elapsed() >= Duration::from_millis(65))
                {
                    self.flush(emit);
                }
            }
            Event::Searching(query) => {
                self.flush(emit);
                emit(Update::Searching(query.map(str::to_owned)));
                self.last = None;
            }
        }
    }

    fn flush(&mut self, emit: &dyn Fn(Update)) {
        if !self.text.is_empty() {
            self.last = Some(Instant::now());
            emit(Update::Text(std::mem::take(&mut self.text)));
        }
    }
}

/// A stand-in for the overlay as an ordinary hidden window, filled with a sample
/// conversation. Rune's headless tools can't draw overlays, so this is how the panel gets
/// snapshotted: `cue --window overlay-preview --snap overlay.png [--scene idle]`.
#[cfg(debug_assertions)]
pub mod preview {
    use std::time::Instant;

    use cue_core::{
        Capture, Conversation, ModelRef, ProviderAccount, ProviderKind, Role, TextSize, Tier,
    };
    use rune::{AppSpec, Cx, El, Pixels, WindowOptions, WindowSpec, el};

    use super::{Note, Overlay, Pending, SIZE, Session, Status, THUMBNAIL, ZOOM, window_size};
    use crate::app_state::{AppState, Hub};

    pub const WINDOW_KEY: &str = "overlay-preview";

    const ANSWER: &str = "The **Tree Sentinel** hits hard this early. Two ways through:\n\n\
        1. Come back later: grab the grace at the *Church of Elleh* first.\n\
        2. Fight on horseback and stay behind its shield arm.\n\n\
        Its halberd sweep reaches further than it looks, so dodge `into` it rather than away.";

    fn sample(hub: Hub) -> Overlay {
        let (width, height) = (THUMBNAIL.0 as u32 * 2, THUMBNAIL.1 as u32 * 2);
        let gradient = image::RgbaImage::from_fn(width, height, |x, y| {
            let shade = |value: u32, of: u32| (60 + value * 120 / of) as u8;
            image::Rgba([shade(x, width), shade(y, height), 110, 255])
        });
        let capture = Capture {
            source: None,
            app_name: "eldenring".into(),
            title: "ELDEN RING".into(),
            source_width: 2560,
            source_height: 1440,
            frame: cue_core::capture::encode_jpeg(gradient.clone(), width).unwrap(),
        };
        let mut conversation = Conversation::about(&capture, None);
        conversation.push(
            Role::User,
            "How do I beat this guy on the horse? He keeps knocking me down before I can get close",
        );
        conversation.push(Role::Assistant, ANSWER);
        conversation.push(Role::User, "Where is that church?");

        let mut overlay = Overlay::new(hub);
        overlay.click_through = false;
        overlay.status = Status::Session(Box::new(Session {
            id: 1,
            tier: Tier::Fast,
            capture,
            captured_at: Instant::now(),
            capture_age_minutes: 0,
            area: Default::default(),
            refreshing: false,
            favorite_page: None,
            details: false,
            tactics: false,
            hint_level: None,
            thumbnail: Some(Pixels::from_rgba(width, height, gradient.into_raw())),
            conversation,
            pending: Some(Pending {
                text: "Just north of where you start: follow the road past the".into(),
                first_text: Some(std::time::Duration::ZERO),
                ..Pending::new(1)
            }),
            note: Some(Note::Usage(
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

    fn configure_models(overlay: &mut Overlay) {
        overlay.has_keyboard = true;
        overlay.input.focused = true;
        let mut state = overlay.hub.state();
        let config = &mut state.config;
        config.accounts.push(ProviderAccount {
            id: "preview".into(),
            kind: ProviderKind::Anthropic,
            label: None,
            base_url: None,
        });
        let model = |name: &str| {
            Some(ModelRef {
                account_id: "preview".into(),
                model: name.into(),
            })
        };
        config.fast_model = model("claude-haiku");
        config.deep_model = model("claude-sonnet");
    }

    fn fresh(overlay: &mut Overlay) {
        if let Status::Session(session) = &mut overlay.status {
            session.conversation.turns.clear();
            session.pending = None;
            session.note = None;
        }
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

    fn dota(overlay: &mut Overlay) {
        fresh(overlay);
        configure_models(overlay);
        if let Status::Session(session) = &mut overlay.status {
            session.capture.app_name = "dota2".into();
            session.capture.title = "Dota 2".into();
        }
        let mut profile = cue_core::GameProfile::for_window("dota2", "Dota 2");
        profile.name = "Dota 2".into();
        profile.dota = Some(cue_core::games::DotaProfile {
            role: Some(cue_core::games::DotaRole::HardSupport),
            ..Default::default()
        });
        overlay.hub.state().config.games.push(profile);
    }

    fn dota_plan(overlay: &mut Overlay) {
        dota(overlay);
        if let Status::Session(session) = &mut overlay.status {
            session.conversation.push(
                Role::User,
                super::tr("Where should I ward?", "Nereye totem koymalıyım?"),
            );
            session.conversation.push(Role::Assistant, super::tr(
                "**Now** Stay behind your carry.\n**Next** Ward the river entrance with an ally.\n**Risk** Avoid the high ground without vision.",
                "**Şimdi** Taşıyıcının arkasında kal.\n**Sonra** Bir müttefikle nehir girişine totem koy.\n**Risk** Görüş yokken tek başına tepeye çıkma.",
            ));
            session.note = Some(Note::Usage(
                super::tr(
                    "claude-haiku · Anthropic (Claude) · 860 input tokens / 40 output tokens · First text 1.2 s · Total 2.8 s",
                    "claude-haiku · Anthropic (Claude) · 860 girdi tokenı / 40 çıktı tokenı · İlk metin 1,2 sn · Toplam 2,8 sn",
                )
                .into(),
            ));
        }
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
                            searching: Some("church of elleh location".into()),
                            ..Pending::new(1)
                        });
                    }
                }),
                ("fresh", fresh),
                ("dota", dota),
                ("dota-plan", dota_plan),
                ("dota-compact", |overlay: &mut Overlay| {
                    dota_plan(overlay);
                    overlay.hub.state().config.overlay.compact = true;
                    overlay.left_on_screen = true;
                    overlay.click_through = true;
                }),
                ("favorites", |overlay: &mut Overlay| {
                    fresh(overlay);
                    configure_models(overlay);
                    let store = overlay.hub.state().history.clone();
                    let mut history = store.lock().unwrap();
                    if let Status::Session(session) = &mut overlay.status {
                        session.capture.app_name = "Dota 2".into();
                        session.capture.title = "Dota 2".into();
                        session.favorite_page = Some(0);
                        for question in [
                            super::tr("Where should we smoke?", "Nerede sis kullanmalıyız?"),
                            super::tr("Who should I protect?", "Kimi korumalıyım?"),
                            super::tr("What should I buy next?", "Sırada hangi eşyayı almalıyım?"),
                            super::tr("Where should I ward?", "Nereye totem koymalıyım?"),
                        ] {
                            let mut chat = Conversation::about(&session.capture, None);
                            chat.push(Role::User, question);
                            chat.push(Role::Assistant, "Example");
                            history.save(&chat, "Dota 2").unwrap();
                            history.set_favorite(&chat.id, true).unwrap();
                        }
                    }
                }),
                ("refreshing", |overlay: &mut Overlay| {
                    fresh(overlay);
                    configure_models(overlay);
                    if let Status::Session(session) = &mut overlay.status {
                        session.refreshing = true;
                    }
                }),
                ("voice", |overlay: &mut Overlay| {
                    fresh(overlay);
                    overlay.voice = super::voice::Voice::Ready;
                    overlay.spoken_language = Some(super::dictation::SpokenLanguage::ENGLISH);
                }),
                ("refreshed", |overlay: &mut Overlay| {
                    configure_models(overlay);
                    if let Status::Session(session) = &mut overlay.status {
                        session.pending = None;
                        session.conversation.turns.clear();
                        session.conversation.push(
                            Role::User,
                            super::tr("Where is the church?", "Kilise nerede?"),
                        );
                        session.conversation.push(Role::Assistant, super::tr(
                            "Follow the road north. Look for the ruins on your left.",
                            "Yolu kuzeye doğru takip et. Sol tarafta kilise kalıntılarını göreceksin.",
                        ));
                        session.refreshing = true;
                        let result = super::refresh::Replacement::prepare(
                            session.capture.clone(),
                            session.area.selected,
                        );
                        super::refresh::finish(overlay, 1, result, &mut rune::Tx::default());
                        overlay.input.replace_text(super::tr(
                            "Am I in the right place?",
                            "Şimdi doğru yerde miyim?",
                        ));
                    }
                }),
                ("fallback", |overlay: &mut Overlay| {
                    configure_models(overlay);
                    if let Status::Session(session) = &mut overlay.status {
                        session.pending = None;
                        session.conversation.turns.truncate(2);
                        session.note = Some(Note::Fallback {
                            notice: super::tr(
                                "claude-haiku couldn't answer, so claude-sonnet did.",
                                "claude-haiku yanıt veremedi, claude-sonnet yanıtladı.",
                            )
                            .into(),
                            details: "Anthropic (Claude): the provider returned HTTP 529: Overloaded\nclaude-sonnet · 1840 / 96".into(),
                        });
                    }
                }),
                ("area", |overlay: &mut Overlay| {
                    fresh(overlay);
                    if let Status::Session(session) = &mut overlay.status {
                        session.area.open();
                    }
                }),
                ("configured", |overlay: &mut Overlay| {
                    fresh(overlay);
                    configure_models(overlay);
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
            ..AppSpec::new(
                "Overlay preview",
                window_size(*ZOOM.end(), false),
                detached,
                view,
            )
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
    use cue_core::{EncodedFrame, ModelRef, ProviderKind};

    #[test]
    fn the_game_overrides_the_help_level_and_the_conversation_overrides_the_game() {
        let mut overlay = overlay_with_capture();
        let level = |overlay: &Overlay| {
            let Status::Session(session) = &overlay.status else {
                panic!("no session");
            };
            session.hint_level(&overlay.hub.state().config)
        };
        assert_eq!(level(&overlay), HintLevel::Full);

        overlay.hub.state().config.answers.hint_level = HintLevel::Guide;
        assert_eq!(level(&overlay), HintLevel::Guide);

        let mut game = GameProfile::for_window("Game", "Game");
        game.hint_level = Some(HintLevel::Hint);
        overlay.hub.state().config.games.push(game);
        assert_eq!(level(&overlay), HintLevel::Hint);

        overlay.change_hint_level(&mut Tx::default());
        assert_eq!(level(&overlay), HintLevel::Guide);
        assert!(overlay.input.focused, "the player can type right away");
        let saved = overlay.hub.state().config.games[0].hint_level;
        assert_eq!(
            saved,
            Some(HintLevel::Hint),
            "only this conversation changes"
        );
    }

    #[test]
    fn the_help_level_stays_put_while_an_answer_is_on_its_way() {
        let mut overlay = overlay_with_capture();
        overlay.session_mut(1).unwrap().pending = Some(Pending::new(1));
        overlay.change_hint_level(&mut Tx::default());
        assert_eq!(overlay.session_mut(1).unwrap().hint_level, None);
    }

    pub(super) fn overlay_with_capture() -> Overlay {
        let mut overlay = Overlay::new(Hub::new(AppState::in_memory()));
        let capture = Capture {
            source: None,
            app_name: "Game".into(),
            title: "Game".into(),
            source_width: 640,
            source_height: 480,
            frame: EncodedFrame {
                width: 640,
                height: 480,
                jpeg: Vec::new(),
            },
        };
        overlay.status = Status::Session(Box::new(Session {
            id: 1,
            tier: Tier::Fast,
            conversation: Conversation::about(&capture, None),
            capture,
            captured_at: Instant::now(),
            capture_age_minutes: 0,
            area: Default::default(),
            refreshing: false,
            favorite_page: None,
            details: false,
            tactics: false,
            hint_level: None,
            thumbnail: None,
            pending: None,
            note: None,
        }));
        overlay
    }

    #[test]
    fn tactics_append_to_the_draft_without_sending_or_changing_an_earlier_answer() {
        let mut overlay = overlay_with_capture();
        let session = overlay.session_mut(1).unwrap();
        session.capture.app_name = "DOTA2.EXE".into();
        session.conversation.push(Role::User, "First question");
        session.conversation.push(Role::Assistant, "First answer");
        session.tactics = true;
        overlay.input.replace_text("Playing mid.");
        overlay.choose_tactic("Where should I rotate?", &mut Tx::default());
        assert_eq!(overlay.input.text, "Playing mid. Where should I rotate?");
        assert!(overlay.input.focused);
        let session = overlay.session_mut(1).unwrap();
        assert!(!session.tactics);
        assert!(session.pending.is_none());
        assert_eq!(session.conversation.turns.len(), 2);
        assert_eq!(session.latest_answer(), Some("First answer"));
    }

    #[test]
    fn a_stale_tactic_cannot_edit_a_new_game() {
        let mut overlay = overlay_with_capture();
        overlay.input.replace_text("Unrelated game");
        overlay.session_mut(1).unwrap().tactics = true;
        overlay.choose_tactic("Where should I ward?", &mut Tx::default());
        assert_eq!(overlay.input.text, "Unrelated game");
    }

    #[test]
    fn favorites_are_hidden_until_opened_and_only_fill_the_draft() {
        let mut overlay = overlay_with_capture();
        let store = overlay.hub.state().history.clone();
        let hub = overlay.hub.clone();
        let session = overlay.session_mut(1).unwrap();
        for question in ["One", "Two", "Three", "Four"] {
            let mut chat = Conversation::about(&session.capture, None);
            chat.push(Role::User, question);
            chat.push(Role::Assistant, "Private answer");
            let mut history = store.lock().unwrap();
            history.save(&chat, "Game").unwrap();
            history.set_favorite(&chat.id, true).unwrap();
        }
        let fav = Favorites::for_session(session, &hub.state());
        assert_eq!(fav.count, 4);
        assert!(fav.questions.is_empty());
        session.favorite_page = Some(0);
        assert_eq!(
            Favorites::for_session(session, &hub.state()).questions,
            ["Four", "Three", "Two"]
        );
        session.favorite_page = Some(1);
        let fav = Favorites::for_session(session, &hub.state());
        assert_eq!(fav.questions, ["One"]);
        overlay.suggest(&fav.questions[0], &mut Tx::default());
        assert_eq!(overlay.input.text, "One");
        let session = overlay.session_mut(1).unwrap();
        assert!(session.pending.is_none());
        assert!(session.conversation.turns.is_empty());
    }

    #[test]
    fn choosing_a_suggestion_prefills_an_editable_draft() {
        let mut overlay = overlay_with_capture();
        overlay.suggest("Where is the checkpoint?", &mut Tx::default());

        assert_eq!(overlay.input.text, "Where is the checkpoint?");
        assert!(overlay.input.focused);
        let session = overlay.session_mut(1).unwrap();
        assert!(session.pending.is_none());
        assert!(session.conversation.turns.is_empty());
    }

    #[test]
    fn batching_keeps_the_first_piece_immediate_and_preserves_search_order() {
        let pieces = std::cell::RefCell::new(Vec::new());
        let emit = |update| {
            pieces.borrow_mut().push(match update {
                Update::Text(s) => s,
                Update::Searching(_) => "[search]".to_owned(),
                Update::Fallback(_) => "[fallback]".to_owned(),
            })
        };
        let mut batch = StreamBatch::default();
        batch.push(Event::Text("A"), true, &emit);
        assert_eq!(*pieces.borrow(), ["A"]);
        batch.push(Event::Text("B"), true, &emit);
        batch.push(Event::Text("C"), true, &emit);
        batch.push(Event::Searching(None), true, &emit);
        batch.push(Event::Text("D"), true, &emit);
        batch.push(Event::Text("E"), true, &emit);
        batch.flush(&emit);
        assert_eq!(pieces.borrow().join(""), "ABC[search]DE");
    }

    #[test]
    fn dota_defaults_follow_the_role_and_custom_questions_take_priority() {
        let mut game = GameProfile::for_window("dota2", "Dota 2");
        game.dota = Some(cue_core::games::DotaProfile {
            role: Some(cue_core::games::DotaRole::HardSupport),
            ..Default::default()
        });
        let lang = cue_core::Language::Turkish;
        assert!(suggested_questions(Some(&game), "Dota 2", lang)[2].contains("totem"));
        game.questions.push("My own".into());
        assert_eq!(suggested_questions(Some(&game), "Dota 2", lang), ["My own"]);
    }

    #[test]
    fn profile_questions_replace_the_defaults_and_ignore_blank_entries() {
        let mut game = GameProfile::for_window("Game", "Game");
        let questions = |profile| suggested_questions(profile, "Game", cue_core::Language::English);
        assert_eq!(questions(Some(&game)), questions(None));
        game.questions = ["  First  ", "", "Second", "Third", "Fourth"]
            .map(str::to_owned)
            .into();

        assert_eq!(
            suggested_questions(Some(&game), "Game", cue_core::Language::English),
            ["First", "Second", "Third"]
        );
    }

    #[test]
    fn an_answer_from_the_fallback_says_so_and_keeps_the_reason_for_the_details() {
        let mut overlay = overlay_with_capture();
        let session = overlay.session_mut(1).unwrap();
        session.conversation.push(Role::User, "Where?");
        session.pending = Some(Pending::new(1));

        overlay.apply(1, 1, Update::Fallback("backup".into()));
        let pending = overlay.session_mut(1).unwrap().pending.as_ref().unwrap();
        assert!(pending_status(pending).unwrap().contains("backup"));

        overlay.apply(1, 1, Update::Text("Left.".into()));
        overlay.finish(
            1,
            1,
            Ok(Answer {
                label: "backup".into(),
                completion: Completion {
                    stop: StopReason::EndTurn,
                    usage: Default::default(),
                },
                switched: Some(fallback::Switched {
                    notice: "backup answered".into(),
                    error: "no credit".into(),
                }),
            }),
            &mut Tx::default(),
        );
        let session = overlay.session_mut(1).unwrap();
        assert_eq!(session.latest_answer(), Some("Left."));
        let Some(Note::Fallback { notice, details }) = &session.note else {
            panic!("the player should see who answered");
        };
        assert_eq!(notice, "backup answered");
        assert!(details.starts_with("no credit\n"));
    }

    #[test]
    fn the_request_target_prefers_the_profile_model_for_that_tier() {
        let account = ProviderAccount {
            id: "account".into(),
            kind: ProviderKind::Ollama,
            label: None,
            base_url: None,
        };
        let model = |id: &str| ModelRef {
            account_id: account.id.clone(),
            model: id.into(),
        };
        let config = Config {
            fast_model: Some(model("global-fast")),
            deep_model: Some(model("global-deep")),
            accounts: vec![account.clone()],
            ..Config::default()
        };
        let mut game = GameProfile::for_window("Game", "Game");
        game.deep_model = Some(model("game-deep"));

        assert_eq!(
            request_target(&config, Tier::Fast, Some(&game)),
            Some((&account, "global-fast"))
        );
        assert_eq!(
            request_target(&config, Tier::Deep, Some(&game)),
            Some((&account, "game-deep"))
        );
    }

    #[test]
    fn wait_timer_stops_only_for_the_current_requests_first_visible_text() {
        let mut overlay = overlay_with_capture();
        let mut pending = Pending::new(2);
        pending.started -= Duration::from_secs(3);
        let mut tx = Tx::default();
        assert!(pending.poll_wait(&mut tx));
        assert!(
            pending_status(&pending)
                .unwrap()
                .contains(&pending.waiting_seconds.to_string())
        );
        overlay.session_mut(1).unwrap().pending = Some(pending);
        overlay.apply(1, 1, Update::Text("Late".into()));
        overlay.apply(1, 2, Update::Text(" \n".into()));
        assert!(
            overlay
                .session_mut(1)
                .unwrap()
                .pending
                .as_ref()
                .unwrap()
                .first_text
                .is_none()
        );
        overlay.apply(1, 2, Update::Text("First".into()));
        let pending = overlay.session_mut(1).unwrap().pending.as_mut().unwrap();
        let first = pending.first_text.unwrap();
        assert!(first >= Duration::from_secs(3));
        pending.started -= Duration::from_secs(2);
        assert!(!pending.poll_wait(&mut tx));
        assert!(pending_status(pending).is_none());
        overlay.apply(1, 2, Update::Text(" second".into()));
        assert_eq!(
            overlay
                .session_mut(1)
                .unwrap()
                .pending
                .as_ref()
                .unwrap()
                .first_text,
            Some(first)
        );
    }

    #[test]
    fn a_compact_response_keeps_the_previous_answer_until_new_text_arrives() {
        let mut overlay = overlay_with_capture();
        let session = overlay.session_mut(1).unwrap();
        session
            .conversation
            .push(Role::Assistant, "Previous answer");
        session.conversation.push(Role::User, "Follow-up");
        session.pending = Some(Pending {
            text: " ".into(),
            ..Pending::new(1)
        });

        assert_eq!(session.latest_answer(), Some("Previous answer"));
        overlay.apply(1, 1, Update::Text("New answer".into()));
        assert_eq!(
            overlay.session_mut(1).unwrap().latest_answer(),
            Some(" New answer")
        );
    }

    #[test]
    fn compact_text_preserves_the_visible_words_and_omits_link_targets() {
        assert_eq!(
            compact_text(
                "**İpucu** için [günlüğe](https://example.com) bak.\n\nSonra `Tab` tuşuna bas."
            ),
            "İpucu için günlüğe bak.\nSonra Tab tuşuna bas."
        );
    }

    #[test]
    fn an_empty_answer_restores_the_draft_and_keeps_the_first_answer_milestone_open() {
        let mut overlay = overlay_with_capture();
        let session = overlay.session_mut(1).unwrap();
        session.conversation.push(Role::User, "Question to retry");
        session.pending = Some(Pending {
            text: " \n".into(),
            ..Pending::new(1)
        });

        overlay.finish(
            1,
            1,
            Ok(Answer {
                label: "local model".into(),
                completion: Completion {
                    stop: StopReason::EndTurn,
                    usage: Default::default(),
                },
                switched: None,
            }),
            &mut Tx::default(),
        );

        assert_eq!(overlay.input.text, "Question to retry");
        assert!(!overlay.hub.state().config.has_answered);
        assert!(matches!(
            overlay.session_mut(1).unwrap().note,
            Some(Note::Error(_))
        ));
    }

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
        assert_eq!(window_size(1.0, false), SIZE);
        assert_eq!(window_size(1.5, false), (630.0, 900.0));
        assert_eq!(window_size(1.5, true), (780.0, 900.0));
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
