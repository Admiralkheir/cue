//! The overlay's built-in color themes. All of them are dark, because games mostly are.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rune::Color;
use rune_kit::{Kit, PaletteSeed};

#[derive(Clone, Copy)]
pub struct OverlayTheme {
    pub id: &'static str,
    pub name: &'static str,
    /// Panel background; the opacity setting is applied on top.
    background: u32,
    text: u32,
    muted: u32,
    accent: u32,
    error: u32,
}

pub const THEMES: [OverlayTheme; 6] = [
    OverlayTheme {
        id: "midnight",
        name: "Midnight",
        background: 0x101218,
        text: 0xe8eaed,
        muted: 0x9aa0a6,
        accent: 0x8ab4f8,
        error: 0xf28b82,
    },
    OverlayTheme {
        id: "graphite",
        name: "Graphite",
        background: 0x1c1c1e,
        text: 0xf2f2f7,
        muted: 0x98989f,
        accent: 0x64a8ff,
        error: 0xff6961,
    },
    OverlayTheme {
        id: "ocean",
        name: "Ocean",
        background: 0x0b1626,
        text: 0xe1ecf7,
        muted: 0x8aa4c0,
        accent: 0x4fc3f7,
        error: 0xff8a80,
    },
    OverlayTheme {
        id: "forest",
        name: "Forest",
        background: 0x0f1a14,
        text: 0xe3f1e8,
        muted: 0x8fb39d,
        accent: 0x6fcf97,
        error: 0xff8a80,
    },
    OverlayTheme {
        id: "ember",
        name: "Ember",
        background: 0x1d120e,
        text: 0xf6e9e2,
        muted: 0xbf9c8c,
        accent: 0xff9966,
        error: 0xff6b6b,
    },
    OverlayTheme {
        id: "high-contrast",
        name: "High contrast",
        background: 0x000000,
        text: 0xffffff,
        muted: 0xd0d0d0,
        accent: 0xffd60a,
        error: 0xff5c5c,
    },
];

/// The theme with this id, or the default for unknown ids.
pub fn find(id: &str) -> &'static OverlayTheme {
    THEMES
        .iter()
        .find(|theme| theme.id == id)
        .unwrap_or(&THEMES[0])
}

/// An opaque color from `0xRRGGBB`, as written in CSS.
pub fn rgb(hex: u32) -> Color {
    let channel = |shift: u32| rune::color::srgb_decode(((hex >> shift) & 0xff) as f32 / 255.0);
    Color {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: 1.0,
    }
}

impl OverlayTheme {
    pub fn with_accent(mut self, id: &str) -> Self {
        self.accent = match id {
            "sky" => 0x74caff,
            "mint" => 0x72e1ae,
            "gold" => 0xffce70,
            "rose" => 0xff9ab1,
            "lilac" => 0xc6a6ff,
            _ => self.accent,
        };
        self
    }

    pub fn label(&self) -> &'static str {
        crate::i18n::tr(
            self.name,
            match self.id {
                "midnight" => "Gece yarısı",
                "graphite" => "Grafit",
                "ocean" => "Okyanus",
                "forest" => "Orman",
                "ember" => "Kor",
                "high-contrast" => "Yüksek kontrast",
                _ => self.name,
            },
        )
    }

    pub fn background(&self, opacity: f32) -> Color {
        rgb(self.background).alpha(opacity.clamp(0.0, 1.0))
    }

    /// A solid swatch of the background, for the theme picker.
    pub fn swatch(&self) -> Color {
        rgb(self.background)
    }

    pub fn border(&self) -> Color {
        rgb(self.text).alpha(0.15)
    }

    pub fn text(&self) -> Color {
        rgb(self.text)
    }

    pub fn muted(&self) -> Color {
        rgb(self.muted)
    }

    pub fn accent(&self) -> Color {
        rgb(self.accent)
    }

    pub fn error(&self) -> Color {
        rgb(self.error)
    }

    /// The component tokens for this theme: the question box, links and Markdown follow it.
    ///
    /// Deriving them takes a while, and a view runs on every change, so each theme's are
    /// made once per thread.
    pub fn kit(&self) -> Rc<Kit> {
        type PaletteCache = HashMap<(&'static str, u32), Rc<Kit>>;
        thread_local! {
            static KITS: RefCell<PaletteCache> = RefCell::default();
        }
        KITS.with_borrow_mut(|kits| {
            kits.entry((self.id, self.accent))
                .or_insert_with(|| {
                    let mut kit = Kit::from_palette(PaletteSeed {
                        bg: rgb(self.background),
                        fg: rgb(self.text),
                        accent: rgb(self.accent),
                    });
                    kit.c.text_muted = rgb(self.muted);
                    Rc::new(kit)
                })
                .clone()
        })
    }
}

/// The settings and profile windows' tokens: one neutral dark look, whatever the overlay's.
pub fn window_kit() -> Rc<Kit> {
    thread_local! {
        static KIT: Rc<Kit> = Rc::new(Kit::neutral(true));
    }
    KIT.with(Rc::clone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_accents_do_not_change_the_base_or_share_the_wrong_palette() {
        let base = find("forest");
        let altered = base.with_accent("rose");
        assert_ne!(base.accent, altered.accent);
        assert_eq!(base.accent, base.with_accent("unknown").accent);
        assert!(!Rc::ptr_eq(&base.kit(), &altered.kit()));
        assert!(Rc::ptr_eq(&altered.kit(), &base.with_accent("rose").kit()));
    }

    #[test]
    fn unknown_ids_get_the_default_theme() {
        assert_eq!(find("ocean").name, "Ocean");
        assert_eq!(find("no-such-theme").id, "midnight");
    }

    #[test]
    fn opacity_becomes_the_background_alpha() {
        let theme = find("midnight");
        assert_eq!(theme.background(1.0), rgb(0x101218));
        assert_eq!(theme.background(0.5).a, 0.5);
        assert_eq!(theme.background(0.5).alpha(1.0), rgb(0x101218));
    }

    #[test]
    fn hex_colors_are_decoded_from_srgb() {
        assert_eq!(rgb(0xffffff), Color::WHITE);
        assert_eq!(rgb(0x000000), Color::BLACK);
        assert_eq!(Some(rgb(0x8ab4f8)), rune::color::hex("#8ab4f8"));
    }
}
