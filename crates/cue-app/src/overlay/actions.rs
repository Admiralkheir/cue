//! Explicit actions on a completed answer. Neither action contacts the model.
use super::{Note, Overlay, Status, plain_text, read_aloud, tr};
use cue_core::{Conversation, config::AnswerLanguage, history::HistoryError};
use rune::{El, Tx, WakeKey, row};
use rune_kit::{Button, ButtonVariant, Kit};
use std::time::Duration;

const PLAYBACK_WAKE: WakeKey = WakeKey::new(2);

pub(super) fn buttons(overlay: &Overlay, k: &Kit) -> Option<El> {
    let Status::Session(session) = &overlay.status else {
        return None;
    };
    if session.pending.is_some() || overlay.voice.is_open() || session.latest_answer().is_none() {
        return None;
    }
    let playing = overlay.playback.is_some();
    let library = overlay.hub.state().history.clone();
    let exchanges = library.try_lock().ok().and_then(|library| {
        library
            .get(&session.conversation.id)
            .map(|chat| chat.exchanges.len())
    });
    let saving = overlay.saving_chat == Some(session.id);
    let saved = exchanges.is_some_and(|n| n * 2 == session.conversation.turns.len());
    let label = if saving {
        tr("Saving…", "Kaydediliyor…")
    } else if saved {
        tr("Saved", "Kaydedildi")
    } else if exchanges.is_some() {
        tr("Update save", "Kaydı güncelle")
    } else {
        tr("Save", "Kaydet")
    };
    Some(
        row()
            .items_center()
            .gap(4.0)
            .children(read_aloud::SUPPORTED.then(|| {
                Button::new(if playing {
                    tr("Stop", "Durdur")
                } else {
                    tr("Listen", "Dinle")
                })
                .variant(if playing {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Outline
                })
                .on_press_tx(toggle_playback)
                .build(k)
                .key("read-answer")
            }))
            .child(
                Button::new(label)
                    .variant(ButtonVariant::Outline)
                    .disabled(saved || saving || session.area.is_open())
                    .on_press_tx(save)
                    .build(k)
                    .key("save-chat"),
            ),
    )
}

fn toggle_playback(overlay: &mut Overlay, tx: &mut Tx) {
    if overlay.playback.take().is_some() || !overlay.hub.is_connected() || overlay.voice.is_open() {
        return;
    }
    let Status::Session(session) = &mut overlay.status else {
        return;
    };
    let Some(answer) = session
        .latest_answer()
        .filter(|_| session.pending.is_none())
    else {
        return;
    };
    let speech = plain_text(answer, usize::MAX);
    if speech.trim().is_empty() {
        session.note = Some(Note::Error(
            tr("No text to read.", "Okunacak metin yok.").into(),
        ));
        return;
    }
    let turkish = match overlay.hub.state().config.answers.language {
        AnswerLanguage::Auto => cue_core::conversation::looks_turkish(&speech),
        language => language == AnswerLanguage::Turkish,
    };
    match read_aloud::Playback::start(speech, turkish) {
        Ok(player) => {
            overlay.playback = Some(player);
            tx.wake_after_key(PLAYBACK_WAKE, Duration::from_millis(150));
        }
        Err(err) => {
            session.note = Some(Note::Error(
                err.user_message(overlay.hub.state().config.language).into(),
            ))
        }
    }
}

pub(super) fn poll(overlay: &mut Overlay, tx: &mut Tx) -> bool {
    let Some(player) = &overlay.playback else {
        return false;
    };
    let Some(result) = player.poll() else {
        tx.wake_after_key(PLAYBACK_WAKE, Duration::from_millis(150));
        return false;
    };
    overlay.playback = None;
    if let Err(err) = result
        && let Status::Session(session) = &mut overlay.status
    {
        session.note = Some(Note::Error(
            err.user_message(overlay.hub.state().config.language).into(),
        ));
    }
    true
}

fn save(overlay: &mut Overlay, tx: &mut Tx) {
    let Status::Session(session) = &overlay.status else {
        return;
    };
    if session.pending.is_some()
        || session.latest_answer().is_none()
        || overlay.saving_chat == Some(session.id)
    {
        return;
    }
    let id = session.id;
    let (history, game) = {
        let state = overlay.hub.state();
        (
            state.history.clone(),
            session.history_label(&state.config).to_owned(),
        )
    };
    // Only the text that the user chose goes to the writer.
    let chat = Conversation {
        id: session.conversation.id.clone(),
        system: String::new(),
        image: None,
        image_turn: 0,
        turns: session.conversation.turns.clone(),
    };
    overlay.saving_chat = Some(id);
    // The button is disabled from here on, so it can't keep the keyboard.
    overlay.focus_question(tx);
    let write = move || {
        history
            .lock()
            .map_err(|_| HistoryError::Storage)?
            .save(&chat, &game)
    };
    if !overlay.hub.is_connected() {
        finish(overlay, id, write());
        return;
    }
    let hub = overlay.hub.clone();
    let task = std::thread::Builder::new()
        .name("cue-save-chat".into())
        .spawn(move || {
            let result = write();
            hub.overlay()
                .update(move |overlay, _| finish(overlay, id, result));
            hub.settings().update(|_, _| {});
        });
    if task.is_err() {
        finish(overlay, id, Err(HistoryError::Storage));
    }
}

fn finish(overlay: &mut Overlay, id: u64, result: Result<(), HistoryError>) {
    if overlay.saving_chat == Some(id) {
        overlay.saving_chat = None;
    }
    let language = overlay.hub.state().config.language;
    if let Some(session) = overlay.session_mut(id)
        && let Err(err) = result
    {
        session.note = Some(Note::Error(err.message(language).into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::tests::overlay_with_capture;
    use cue_core::Role;

    #[test]
    fn explicit_save_excludes_the_title_and_does_not_follow_later_turns() {
        let mut overlay = overlay_with_capture();
        let store = overlay.hub.state().history.clone();
        let session = overlay.session_mut(1).unwrap();
        session.capture.title = "Private title".into();
        session.conversation.push(Role::User, "Question");
        session.conversation.push(Role::Assistant, "Answer");
        assert!(store.lock().unwrap().chats().is_empty());
        save(&mut overlay, &mut Tx::default());
        assert!(overlay.input.focused, "the player can type right away");
        let session = overlay.session_mut(1).unwrap();
        session.conversation.push(Role::User, "Next");
        session.conversation.push(Role::Assistant, "Second");
        {
            let library = store.lock().unwrap();
            assert_eq!(library.chats()[0].game, "Game");
            assert_eq!(library.chats()[0].exchanges.len(), 1);
        }
        save(&mut overlay, &mut Tx::default());
        let library = store.lock().unwrap();
        assert_eq!(library.chats().len(), 1);
        assert_eq!(library.chats()[0].exchanges.len(), 2);
    }

    #[test]
    fn speech_uses_all_blocks_and_omits_markdown_link_targets() {
        let text = plain_text(
            "**One**\n\nTwo\n\nThree\n\nFour\n\nFive\n\n[Six](https://example.com)",
            usize::MAX,
        );
        assert!(text.ends_with("Six"));
        assert!(!text.contains("example.com"));
    }
}
