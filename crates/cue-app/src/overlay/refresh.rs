//! Refresh the same window in place. Only commit a frame once its chosen area and
//! thumbnail are both ready, without dropping the conversation on a capture error.
use std::time::Instant;

use cue_core::capture::{FrameArea, recapture_window};
use cue_core::{Capture, EncodedFrame};
use rune::{Pixels, Tx};

use super::{Note, Overlay, Session, Status, Thumbnail, area, tr};

pub(super) struct Replacement {
    capture: Capture,
    image: EncodedFrame,
    preview: Thumbnail,
    captured_at: Instant,
}

impl Replacement {
    pub(super) fn prepare(capture: Capture, area: FrameArea) -> Option<Self> {
        let captured_at = Instant::now();
        let (image, preview) = area::prepare(capture.frame.clone(), area)?;
        Some(Self {
            capture,
            image,
            preview,
            captured_at,
        })
    }
}

pub(super) fn start(overlay: &mut Overlay) {
    let Status::Session(session) = &mut overlay.status else {
        return;
    };
    if session.refreshing
        || session.pending.is_some()
        || session.area.is_open()
        || !overlay.hub.is_connected()
    {
        return;
    }
    let Some(source) = session.capture.source else {
        return;
    };
    let (id, area) = (session.id, session.area.selected);
    let performance = overlay.hub.state().config.panel.performance;
    session.refreshing = true;
    let handle = overlay.hub.overlay().clone();
    let task = std::thread::Builder::new()
        .name("cue-refresh".into())
        .spawn(move || {
            let result = recapture_window(source, performance)
                .inspect_err(|err| tracing::warn!(kind = err.kind(), "refresh failed"))
                .ok()
                .and_then(|capture| Replacement::prepare(capture, area));
            handle.update(move |overlay, tx| finish(overlay, id, result, tx));
        });
    if task.is_err() {
        failed(session);
    }
}

fn failed(session: &mut Session) {
    session.refreshing = false;
    session.note = Some(Note::Error(tr(
        "Couldn’t refresh the same window. The previous image is still selected. Restore the game and try again.",
        "Aynı pencere yenilenemedi. Önceki görüntü hâlâ seçili. Oyunu tekrar açıp deneyin.",
    ).into()));
}

pub(super) fn finish(overlay: &mut Overlay, id: u64, result: Option<Replacement>, tx: &mut Tx) {
    let Some(session) = overlay.session_mut(id).filter(|session| session.refreshing) else {
        return;
    };
    // The source identifies the window. Its title can change at any time: emulators, for
    // one, keep their frame rate in it.
    let Some(next) = result.filter(|next| {
        next.capture.source == session.capture.source
            && next.capture.app_name == session.capture.app_name
    }) else {
        failed(session);
        return;
    };
    session.refreshing = false;
    session.capture = next.capture;
    session.captured_at = next.captured_at;
    session.capture_age_minutes = 0;
    session.thumbnail = Some(Pixels::from_rgba(
        next.preview.width,
        next.preview.height,
        next.preview.rgba,
    ));
    session.conversation.replace_image(next.image);
    session.note = Some(Note::Info(
        tr(
            "Image updated. Your next question will use this view.",
            "Görüntü yenilendi. Sonraki sorunuz bu görüntüyü kullanacak.",
        )
        .into(),
    ));
    if !overlay.hidden && !overlay.left_on_screen {
        overlay.focus_question(tx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::tests::overlay_with_capture;
    use cue_core::{Role, capture::encode_jpeg};

    fn replacement(session: &Session) -> Replacement {
        let mut capture = session.capture.clone();
        capture.frame = encode_jpeg(image::RgbaImage::new(161, 90), 161).unwrap();
        Replacement::prepare(capture, session.area.selected).unwrap()
    }

    #[test]
    fn refresh_reuses_crop_and_preserves_history_and_draft_without_sending() {
        let mut overlay = overlay_with_capture();
        overlay.input.replace_text("Next question");
        let session = overlay.session_mut(1).unwrap();
        session.conversation.push(Role::User, "Point?");
        session.conversation.push(Role::Assistant, "North");
        session.area.selected = FrameArea::Right;
        session.refreshing = true;
        let next = replacement(session);
        let history = session.conversation.turns.clone();
        let mut tx = Tx::default();
        overlay.submit(&mut tx);
        assert!(overlay.session_mut(1).unwrap().note.is_none());
        finish(&mut overlay, 1, Some(next), &mut tx);
        let session = overlay.session_mut(1).unwrap();
        assert!(!session.refreshing);
        assert_eq!(session.capture.frame.width, 161);
        assert_eq!(session.conversation.image.as_ref().unwrap().width, 81);
        assert_eq!(session.conversation.image_turn, 2);
        assert_eq!(session.conversation.turns, history);
        assert_eq!(overlay.input.text, "Next question");
        assert!(overlay.input.focused, "the player can type right away");
    }

    #[test]
    fn a_new_title_on_the_same_window_still_refreshes() {
        let mut overlay = overlay_with_capture();
        let session = overlay.session_mut(1).unwrap();
        session.refreshing = true;
        let mut next = replacement(session);
        next.capture.title = "Game | 59.9 FPS".into();
        finish(&mut overlay, 1, Some(next), &mut Tx::default());
        let session = overlay.session_mut(1).unwrap();
        assert!(!session.refreshing);
        assert!(matches!(session.note, Some(Note::Info(_))));
        assert_eq!(session.capture.title, "Game | 59.9 FPS");
        assert_eq!(session.conversation.image.as_ref().unwrap().width, 161);
    }

    #[test]
    fn late_or_changed_window_cannot_replace_the_image() {
        let mut overlay = overlay_with_capture();
        let session = overlay.session_mut(1).unwrap();
        session.refreshing = true;
        let mut next = replacement(session);
        next.capture.app_name = "Another app".into();
        finish(&mut overlay, 2, None, &mut Tx::default());
        assert!(overlay.session_mut(1).unwrap().refreshing);
        finish(&mut overlay, 1, Some(next), &mut Tx::default());
        let session = overlay.session_mut(1).unwrap();
        assert!(!session.refreshing);
        assert!(matches!(session.note, Some(Note::Error(_))));
        assert_eq!(session.conversation.image.as_ref().unwrap().width, 640);
    }
}
