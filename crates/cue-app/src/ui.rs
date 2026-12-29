//! Small pieces the settings window, the game profile editor and the overlay are built from.

use rune::{
    Color, El, Icon, IntoMemoKey, Spring, TextStyle, Transition, col, el, icon, row, text, tok,
};
use rune_kit::{Callout, Divider, Keybind, Kit};

pub const TITLE: TextStyle = TextStyle::new(20.0, 600.0);
pub const HEADING: TextStyle = TextStyle::new(13.0, 600.0);
pub const BODY: TextStyle = TextStyle::new(13.0, 400.0);
pub const SMALL: TextStyle = TextStyle::new(12.0, 400.0);

/// How something new on a page arrives: it rises a little as it fades in.
pub fn rise() -> Transition {
    Transition::offset(0.0, 8.0)
        .combined(Transition::opacity())
        .springs(tok::motion::pair::SNAP)
}

/// The spring a theme change crosses its colors on.
pub const COLOR_CHANGE: Spring = tok::motion::CALM;

pub static HOME: Icon = Icon {
    name: "cue-home",
    view: 16.0,
    body: r#"<path d="M2.5 7.5L8 2.5L13.5 7.5V13.5H10V9.5H6V13.5H2.5V7.5Z" stroke="currentColor" stroke-linejoin="round"/>"#,
};
pub static KEY: Icon = Icon {
    name: "cue-key",
    view: 16.0,
    body: r#"<circle cx="5.5" cy="10.5" r="3" stroke="currentColor"/><path d="M7.7 8.3L13.5 2.5M11 5L13 7M9.25 6.75L10.75 8.25" stroke="currentColor" stroke-linecap="round"/>"#,
};
pub static GAMEPAD: Icon = Icon {
    name: "cue-gamepad",
    view: 16.0,
    body: r#"<rect x="1.5" y="4.5" width="13" height="7.5" rx="3.75" stroke="currentColor"/><path d="M4.5 8.25H7.5M6 6.75V9.75" stroke="currentColor" stroke-linecap="round"/><circle cx="10.75" cy="8.25" r="0.9" fill="currentColor"/>"#,
};
/// A screen with a panel in its corner: the overlay.
pub static PANEL: Icon = Icon {
    name: "cue-panel",
    view: 16.0,
    body: r#"<rect x="1.5" y="2.5" width="13" height="11" rx="2" stroke="currentColor"/><rect x="8.5" y="4.5" width="4" height="5" rx="1" fill="currentColor"/>"#,
};
pub static SLIDERS: Icon = Icon {
    name: "cue-sliders",
    view: 16.0,
    body: r#"<path d="M2.5 5H8M12 5H13.5M2.5 11H4M8 11H13.5" stroke="currentColor" stroke-linecap="round"/><circle cx="10" cy="5" r="1.75" stroke="currentColor"/><circle cx="6" cy="11" r="1.75" stroke="currentColor"/>"#,
};
pub static SEND: Icon = Icon {
    name: "cue-send",
    view: 16.0,
    body: r#"<path d="M8 13V3.5M4 7L8 3L12 7" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub static STOP: Icon = Icon {
    name: "cue-stop",
    view: 16.0,
    body: r#"<rect x="4.5" y="4.5" width="7" height="7" rx="1.5" fill="currentColor"/>"#,
};

/// A paragraph that wraps to its column.
pub fn paragraph(content: impl Into<String>, style: TextStyle, color: Color) -> El {
    text(content.into())
        .font(style)
        .color(color)
        .wrap()
        .w_full()
}

/// The small grey text under a control.
pub fn hint(k: &Kit, content: impl Into<String>) -> El {
    paragraph(content, SMALL, k.c.text_muted)
}

/// A shortcut drawn as keycaps.
pub fn keycaps(k: &Kit, keys: &[String]) -> El {
    Keybind::new(keys).build(k)
}

/// The title and one-line summary at the top of a page.
pub fn page_header(k: &Kit, title: &str, summary: impl Into<String>) -> El {
    col()
        .key("header")
        .w_full()
        .gap(4.0)
        .child(text(title).font(TITLE).color(k.c.text_base))
        .child(paragraph(summary, BODY, k.c.text_muted))
}

/// A titled group on a page: a small heading over its card.
pub fn group(k: &Kit, key: &str, title: &str, content: El) -> El {
    col()
        .key(key)
        .w_full()
        .gap(8.0)
        .child(text(title).font(HEADING).color(k.c.text_muted))
        .child(content)
}

/// A rounded surface holding rows, with a hairline between each two.
pub fn card(k: &Kit, key: &str, rows: impl IntoIterator<Item = El>) -> El {
    let mut card = col()
        .key(key)
        .w_full()
        .radius(10.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted);
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 {
            card = card.child(
                el().key(format!("rule-{index}"))
                    .w_full()
                    .px(14.0)
                    .child(Divider::horizontal().build(k)),
            );
        }
        card = card.child(row);
    }
    card
}

/// A title over its smaller description, filling the row beside a control.
pub fn labels(k: &Kit, title: impl Into<String>, description: Option<String>) -> El {
    col()
        .key("about")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(paragraph(title, BODY, k.c.text_base))
        .children(description.map(|description| hint(k, description).key("description")))
}

/// How much further down a window's content starts when its close, minimize and zoom buttons
/// are drawn over it, as on macOS. `titlebar_inset` is what [`rune::Cx::titlebar_inset`]
/// reports: 0 in full screen and on platforms where the content starts below the title bar.
pub fn titlebar_space(titlebar_inset: f32) -> f32 {
    if titlebar_inset > 0.0 { 20.0 } else { 0.0 }
}

/// A card row: what the setting is on the left, its control on the right.
pub fn setting(
    k: &Kit,
    key: impl IntoMemoKey,
    title: impl Into<String>,
    description: Option<String>,
    control: El,
) -> El {
    row()
        .key(key)
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(16.0)
        .items_center()
        .child(labels(k, title, description))
        .child(el().key("control").child(control))
}

/// A card row whose control needs the row's whole width: a dropdown, a text field.
pub fn stacked(
    k: &Kit,
    key: impl IntoMemoKey,
    title: impl Into<String>,
    description: Option<String>,
    control: El,
) -> El {
    col()
        .key(key)
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(8.0)
        .child(labels(k, title, description))
        .child(el().key("control").w_full().child(control))
}

/// A card row for anything else, with the card's padding.
pub fn padded(key: impl IntoMemoKey, content: El) -> El {
    col().key(key).w_full().px(14.0).py(12.0).child(content)
}

/// What a list shows while it has nothing in it.
pub fn empty(
    k: &Kit,
    key: &str,
    glyph: &'static Icon,
    title: &str,
    detail: impl Into<String>,
) -> El {
    col()
        .key(key)
        .w_full()
        .px(14.0)
        .py(24.0)
        .gap(6.0)
        .items_center()
        .child(icon(glyph, 20.0).color(k.c.icon_muted))
        .child(text(title).font(BODY).color(k.c.text_base))
        .child(
            text(detail.into())
                .font(SMALL)
                .color(k.c.text_muted)
                .max_w(420.0),
        )
}

/// A notice the page raises: something to know, or something that went wrong.
pub enum Notice {
    Info(String),
    Error(String),
}

impl Notice {
    /// The notice as a banner that rises in. `closable` adds a close button; give the close
    /// handler with `on_close` on what this returns.
    pub fn callout(&self) -> Callout {
        match self {
            Notice::Info(text) => Callout::info().description(text.clone()),
            Notice::Error(text) => Callout::danger().description(text.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_moves_down_only_under_window_buttons_drawn_over_it() {
        assert!(titlebar_space(67.0) > 0.0);
        assert_eq!(titlebar_space(0.0), 0.0);
    }
}
