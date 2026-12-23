//! Local area selection. The original stays in Session::capture
//! so every edit starts from the same pixels. Only Conversation::image goes on the wire.

use cue_core::{EncodedFrame, capture::FrameArea};
use rune::{El, Pixels, SurfaceFit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Kit};

use super::{Overlay, QUESTION_KEY, SMALL, Session, Status, TITLE, Thumbnail, label, thumbnail_of};
use crate::i18n::tr;
use crate::themes::OverlayTheme;

const AREAS: [FrameArea; 6] = [
    FrameArea::Full,
    FrameArea::Left,
    FrameArea::Center,
    FrameArea::Right,
    FrameArea::Top,
    FrameArea::Bottom,
];

fn name(area: FrameArea) -> &'static str {
    match area {
        FrameArea::Full => tr("Full", "Tümü"),
        FrameArea::Left => tr("Left", "Sol"),
        FrameArea::Center => tr("Center", "Orta"),
        FrameArea::Right => tr("Right", "Sağ"),
        FrameArea::Top => tr("Top", "Üst"),
        FrameArea::Bottom => tr("Bottom", "Alt"),
    }
}

#[derive(Default, PartialEq)]
enum Mode {
    #[default]
    Closed,
    Preview,
    Preparing,
    Failed,
}

#[derive(Default)]
pub(super) struct Picker {
    mode: Mode,
    pub(super) selected: FrameArea,
}

impl Picker {
    pub(super) fn is_open(&self) -> bool {
        self.mode != Mode::Closed
    }

    pub(super) fn open(&mut self) {
        if self.mode == Mode::Closed {
            self.mode = Mode::Preview;
        }
    }

    pub(super) fn button(&self, k: &Kit) -> El {
        Button::new(if self.selected == FrameArea::Full {
            tr("Select area", "Alan seç")
        } else {
            name(self.selected)
        })
        .variant(ButtonVariant::Outline)
        .on_press(|overlay: &mut Overlay| {
            if let Status::Session(session) = &mut overlay.status
                && session.pending.is_none()
                && !session.refreshing
            {
                session.area.open();
            }
        })
        .build(k)
    }
}

pub(super) fn prepare(frame: EncodedFrame, area: FrameArea) -> Option<(EncodedFrame, Thumbnail)> {
    let image = frame.into_area(area).ok()?;
    let preview = thumbnail_of(&image)?;
    Some((image, preview))
}

fn apply(session: &mut Session, area: FrameArea, result: Option<(EncodedFrame, Thumbnail)>) {
    let Some((image, preview)) = result else {
        session.area.mode = Mode::Failed;
        return;
    };
    session.thumbnail = Some(Pixels::from_rgba(
        preview.width,
        preview.height,
        preview.rgba,
    ));
    session.conversation.replace_image(image);
    session.area.selected = area;
    session.area.mode = Mode::Preview;
}

fn pick(overlay: &mut Overlay, area: FrameArea) {
    let Status::Session(session) = &mut overlay.status else {
        return;
    };
    if !matches!(session.area.mode, Mode::Preview | Mode::Failed) {
        return;
    }
    if session.area.selected == area {
        session.area.mode = Mode::Preview;
        return;
    }
    let id = session.id;
    let frame = session.capture.frame.clone();
    session.area.mode = Mode::Preparing;
    // Detached previews and tests have no UI thread to send an update to.
    if !overlay.hub.is_connected() {
        apply(session, area, prepare(frame, area));
        return;
    }
    let handle = overlay.hub.overlay().clone();
    let task = std::thread::Builder::new()
        .name("cue-crop".into())
        .spawn(move || {
            let result = prepare(frame, area);
            handle.update(move |overlay, _| {
                if let Some(session) = overlay.session_mut(id) {
                    apply(session, area, result);
                }
            });
        });
    if task.is_err() {
        session.area.mode = Mode::Failed;
    }
}

fn done(overlay: &mut Overlay, tx: &mut Tx) {
    if let Status::Session(session) = &mut overlay.status
        && session.area.mode == Mode::Preview
    {
        session.area.mode = Mode::Closed;
        overlay.input.focused = true;
        tx.focus(QUESTION_KEY, true);
    }
}

pub(super) fn view(session: &Session, theme: &OverlayTheme, k: &Kit) -> El {
    let picker = &session.area;
    let mut preview = el()
        .key("area-preview")
        .w_full()
        .h(192.0)
        .clip_rounded(8.0)
        .fill(theme.border());
    if let Some(pixels) = &session.thumbnail {
        preview = preview.pixels_fit(pixels, SurfaceFit::Fit);
    }
    let info = match picker.mode {
        Mode::Preparing => tr("Preparing preview…", "Önizleme hazırlanıyor…"),
        Mode::Failed => tr(
            "Couldn’t prepare this area. Select an area to retry.",
            "Alan hazırlanamadı. Yeniden denemek için bir alan seçin.",
        ),
        _ => tr(
            "Refresh keeps this area. A new chat starts with the full window. Earlier messages stay in this chat.",
            "Yenileme bu alanı korur. Yeni sohbet tam pencereyle başlar. Önceki mesajlar bu sohbette kalır.",
        ),
    };
    let options = AREAS.into_iter().map(|area| {
        Button::new(name(area))
            .variant(if area == picker.selected {
                ButtonVariant::Contrast
            } else {
                ButtonVariant::Outline
            })
            .disabled(picker.mode == Mode::Preparing)
            .on_press(move |overlay: &mut Overlay| pick(overlay, area))
            .build(k)
            .key(format!("area-{area:?}"))
    });
    col()
        .key("area-picker")
        .w_full()
        .gap(12.0)
        .child(
            text(tr("Image to share", "Paylaşılacak görüntü"))
                .font(TITLE)
                .color(theme.text()),
        )
        .child(preview)
        .child(
            row()
                .key("areas")
                .w_full()
                .flex_wrap()
                .gap(6.0)
                .children(options),
        )
        .child(label(
            info,
            SMALL,
            if picker.mode == Mode::Failed {
                theme.error()
            } else {
                theme.muted()
            },
        ))
        .child(
            Button::new(tr("Use this area", "Bu alanı kullan"))
                .variant(ButtonVariant::Contrast)
                .disabled(picker.mode != Mode::Preview)
                .on_press_tx(done)
                .build(k),
        )
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::tests::overlay_with_capture;

    #[test]
    fn profile_refresh_keeps_the_crop_until_the_player_selects_full() {
        let mut overlay = overlay_with_capture();
        let session = overlay.session_mut(1).unwrap();
        session.capture.frame =
            cue_core::capture::encode_jpeg(image::RgbaImage::new(160, 90), 160).unwrap();
        session.area.open();
        pick(&mut overlay, FrameArea::Center);
        done(&mut overlay, &mut Tx::default());
        let session = overlay.session_mut(1).unwrap();
        assert!(!session.area.is_open());
        session.conversation.refresh_game(&session.capture, None);
        assert_eq!(session.conversation.image.as_ref().unwrap().width, 80);
        assert_eq!(session.capture.frame.width, 160);
        session.area.open();
        pick(&mut overlay, FrameArea::Full);
        let session = overlay.session_mut(1).unwrap();
        assert_eq!(
            session.conversation.image.as_ref().unwrap().jpeg,
            session.capture.frame.jpeg
        );
    }

    #[test]
    fn a_failed_crop_blocks_submit_even_if_enter_is_pressed() {
        let mut overlay = overlay_with_capture();
        overlay.input.replace_text("Draft");
        overlay.session_mut(1).unwrap().area.open();
        pick(&mut overlay, FrameArea::Left);
        done(&mut overlay, &mut Tx::default());
        overlay.submit(&mut Tx::default());
        let session = overlay.session_mut(1).unwrap();
        assert!(session.area.mode == Mode::Failed);
        assert!(session.note.is_none());
        assert!(session.conversation.turns.is_empty());
    }
}
