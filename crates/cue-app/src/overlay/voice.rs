//! A deliberate, cancellable dictation step. Only the composer can submit text.
use std::time::Duration;

use rune::{El, Icon, Tx, WakeKey, col, icon, row, text};
use rune_kit::{Button, ButtonVariant, IconButton, IconButtonVariant, Kit};

use super::{BODY, Overlay, SMALL, Status, TITLE, dictation, label, tr, waiting};
use crate::themes::OverlayTheme;

const VOICE_WAKE: WakeKey = WakeKey::new(1);
const MIC: Icon = Icon {
    name: "cue-microphone",
    view: 16.0,
    body: r#"<rect x="5.5" y="1.5" width="5" height="8" rx="2.5" stroke="currentColor" stroke-width="1.4"/><path d="M3 7a5 5 0 0 0 10 0M8 12v2.5M5.5 14.5h5" stroke="currentColor" stroke-linecap="round" stroke-width="1.4"/>"#,
};

#[derive(Default)]
pub(super) enum Voice {
    #[default]
    Closed,
    Ready,
    Listening(dictation::Session),
    Failed(dictation::Error),
}

impl Voice {
    pub(super) fn is_open(&self) -> bool {
        !matches!(self, Self::Closed)
    }
}

pub(super) fn button(k: &Kit) -> El {
    IconButton::new(&MIC)
        .variant(IconButtonVariant::Ghost)
        .label(tr("Dictate a question", "Sesli soru"))
        .on_press(open)
        .build(k)
        .key("voice-question")
}

fn open(overlay: &mut Overlay) {
    if let Status::Session(session) = &overlay.status
        && session.pending.is_none()
        && !session.area.is_open()
        && !session.refreshing
        && !overlay.voice.is_open()
    {
        overlay.playback = None;
        overlay.voice = Voice::Ready;
        if !overlay.hub.is_connected() {
            return;
        }
        if !overlay.has_keyboard {
            overlay.hub.overlay().request_keys();
        }
        // Checked every time: the player may have come back from adding a language.
        let handle = overlay.hub.overlay().clone();
        super::in_background("cue-speech-language", move || {
            let language = dictation::spoken_language();
            handle.update(move |overlay, _| overlay.spoken_language = language);
        });
    }
}

fn start(overlay: &mut Overlay, tx: &mut Tx) {
    if !overlay.hub.is_connected()
        || overlay.hidden
        || overlay.left_on_screen
        || !matches!(overlay.voice, Voice::Ready | Voice::Failed(_))
    {
        return;
    }
    overlay.voice = match dictation::Session::start() {
        Ok(session) => {
            tx.wake_after_key(VOICE_WAKE, Duration::from_millis(100));
            Voice::Listening(session)
        }
        Err(error) => Voice::Failed(error),
    };
}

fn close(overlay: &mut Overlay, tx: &mut Tx) {
    overlay.voice = Voice::Closed;
    overlay.focus_question(tx);
}

fn append(overlay: &mut Overlay, phrase: &str, tx: &mut Tx) {
    close(overlay, tx);
    let draft = overlay.input.text.trim_end();
    let phrase = phrase.trim();
    if !phrase.is_empty() {
        let separator = if draft.is_empty() { "" } else { " " };
        overlay.suggest(&format!("{draft}{separator}{phrase}"), tx);
    }
}

pub(super) fn poll(overlay: &mut Overlay, tx: &mut Tx) -> bool {
    let Voice::Listening(session) = &overlay.voice else {
        return false;
    };
    match session.poll() {
        None => {
            tx.wake_after_key(VOICE_WAKE, Duration::from_millis(100));
            false
        }
        Some(result) => {
            match result {
                Ok(phrase) => append(overlay, &phrase, tx),
                Err(error) => overlay.voice = Voice::Failed(error),
            }
            true
        }
    }
}

pub(super) fn view(overlay: &Overlay, theme: &OverlayTheme, k: &Kit) -> El {
    let listening = matches!(overlay.voice, Voice::Listening(_));
    let turkish = overlay.hub.state().config.language == cue_core::Language::Turkish;
    let instructions = match overlay
        .spoken_language
        .and_then(|language| language.name(turkish))
    {
        Some(language) if turkish => format!(
            "Bu PC'deki Windows tanıyıcısının dili: {language}. Başka bir dilde konuşursanız metin yanlış çıkar. Cue en fazla 20 saniye dinler ve metni taslağınıza ekler. Göndermeden önce düzenleyebilirsiniz."
        ),
        Some(language) => format!(
            "The Windows recognizer on this PC understands {language}. Speech in another language comes out wrong. Cue listens for up to 20 seconds and adds the text to your draft. Review it before sending."
        ),
        None => tr(
            "Speak in the language of your installed Windows desktop recognizer. Cue listens for up to 20 seconds and adds the text to your draft. Review it before sending.",
            "Windows masaüstü konuşma tanıyıcınızın dilinde konuşun. Cue en fazla 20 saniye dinler ve metni taslağınıza ekler. Göndermeden önce düzenleyebilirsiniz.",
        )
        .into(),
    };
    let error = if let Voice::Failed(error) = overlay.voice {
        Some(label(error.message(turkish), BODY, theme.error()))
    } else {
        None
    };
    col().key("voice-panel").w_full().gap(12.0)
        .child(row().items_center().gap(8.0)
            .child(icon(&MIC, 18.0).color(theme.accent()))
            .child(text(tr("Voice question", "Sesli soru")).font(TITLE).color(theme.text())))
        .children(error)
        .children(listening.then(|| waiting(k, theme, "listening", tr(
            "Listening for one phrase…", "Dinleniyor. Tek bir soru söyleyin…"
        ))))
        .child(label(instructions, BODY, theme.text()))
        .children((!listening).then(|| label(tr(
            "For other languages, return to the question box and try Win + H. Windows voice typing uses Microsoft’s online service.",
            "Türkçe için soru kutusuna dönüp Win + H ile sesle yazmayı deneyebilirsiniz. Bu seçenek Microsoft’un çevrimiçi hizmetini kullanır.",
        ), SMALL, theme.muted())))
        .child(row().gap(8.0)
            .children((!listening).then(|| Button::new(tr("Start listening", "Dinlemeye başla"))
                .variant(ButtonVariant::Contrast).on_press_tx(start).build(k).key("start-listening")))
            .child(Button::new(if listening { tr("Cancel", "İptal") } else { tr("Back to draft", "Taslağa dön") })
                .variant(ButtonVariant::Outline).on_press_tx(close).build(k).key("close-voice")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::tests::overlay_with_capture;

    #[test]
    fn a_preview_cannot_listen_or_submit_and_a_phrase_only_extends_the_draft() {
        let mut overlay = overlay_with_capture();
        overlay.input.replace_text("First ");
        let mut tx = Tx::default();
        open(&mut overlay);
        start(&mut overlay, &mut tx);
        assert!(matches!(overlay.voice, Voice::Ready));
        overlay.submit(&mut tx);
        assert!(overlay.session_mut(1).unwrap().note.is_none());
        append(&mut overlay, " next? ", &mut tx);
        assert_eq!(overlay.input.text, "First next?");
        assert!(!overlay.voice.is_open());
        assert!(
            overlay
                .session_mut(1)
                .unwrap()
                .conversation
                .turns
                .is_empty()
        );
    }
}
