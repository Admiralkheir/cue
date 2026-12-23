//! Only conversations explicitly saved from the overlay appear here.
use std::collections::BTreeMap;

use cue_core::{Conversation, Role, history::SavedChat};
use rune::{El, Icon, TextEdit, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, IconButton, IconButtonVariant, Kit, SegmentedControl, TextInput,
};

use super::{Page, Settings};
use crate::app_state::AppState;
use crate::i18n::tr;
use crate::ui::{self, BODY, Notice, SMALL};

pub(super) static HISTORY_ICON: Icon = Icon {
    name: "cue-bookmark",
    view: 16.0,
    body: r#"<path d="M3.5 2.5Q3.5 1.5 4.5 1.5H11.5Q12.5 1.5 12.5 2.5V14L8 11L3.5 14Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#,
};

static STAR: Icon = Icon {
    name: "cue-favorite",
    view: 16.0,
    body: r#"<path d="M8 1.4L10 5.6L14.7 6.2L11.3 9.5L12.1 14.2L8 12L3.9 14.2L4.7 9.5L1.3 6.2L6 5.6Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#,
};

static STARRED: Icon = Icon {
    name: "cue-favorited",
    view: 16.0,
    body: r##"<path d="M8 1.4L10 5.6L14.7 6.2L11.3 9.5L12.1 14.2L8 12L3.9 14.2L4.7 9.5L1.3 6.2L6 5.6Z" fill="#f5b942" stroke="#f5b942" stroke-width="1.3" stroke-linejoin="round"/>"##,
};

pub(super) struct HistoryView {
    selected: Option<String>,
    confirming: bool,
    show_earlier: bool,
    query: TextEdit,
    favorites_only: bool,
}

impl Default for HistoryView {
    fn default() -> Self {
        Self {
            selected: None,
            confirming: false,
            show_earlier: false,
            query: TextEdit::new(""),
            favorites_only: false,
        }
    }
}

impl HistoryView {
    pub(super) fn reading(&self) -> bool {
        self.selected.is_some()
    }

    fn back(&mut self) {
        self.selected = None;
        self.confirming = false;
        self.show_earlier = false;
    }

    fn result(&self, chat: &SavedChat) -> Option<usize> {
        if self.favorites_only && !chat.is_favorite() {
            return None;
        }
        chat.matching_exchange(&self.query.text)
    }
}

fn game_name(chat: &SavedChat) -> &str {
    if chat.game.is_empty() {
        tr("Other games", "Diğer oyunlar")
    } else {
        &chat.game
    }
}

fn remove(settings: &mut Settings) {
    let view = &settings.history_view;
    let Some(id) = view.selected.as_deref().filter(|_| view.confirming) else {
        return;
    };
    let (history, language) = {
        let state = settings.hub.state();
        (state.history.clone(), state.config.language)
    };
    let result = history
        .try_lock()
        .map_err(|_| cue_core::history::HistoryError::Storage)
        .and_then(|mut library| library.delete(id));
    match result {
        Ok(()) => {
            settings.history_view.back();
            settings.notice = None;
            settings.hub.refresh();
        }
        Err(err) => settings.tell(Notice::Error(err.message(language).into())),
    }
}

fn favorite_button(k: &Kit, chat: &SavedChat) -> El {
    let id = chat.id.clone();
    let marked = chat.is_favorite();
    let label = if marked {
        tr("Remove from favorites", "Favorilerden çıkar")
    } else {
        tr("Add to favorites", "Favorilere ekle")
    };
    IconButton::new(if marked { &STARRED } else { &STAR })
        .variant(IconButtonVariant::Ghost)
        .label(label)
        .on_press(move |settings: &mut Settings| {
            let (history, language) = {
                let state = settings.hub.state();
                (state.history.clone(), state.config.language)
            };
            let result = history
                .try_lock()
                .map_err(|_| cue_core::history::HistoryError::Storage)
                .and_then(|mut library| library.set_favorite(&id, !marked));
            match result {
                Ok(()) => settings.hub.refresh(),
                Err(err) => settings.tell(Notice::Error(err.message(language).into())),
            }
        })
        .build(k)
        .key("history-star")
}

fn reader(k: &Kit, chat: &SavedChat, view: &HistoryView) -> Vec<El> {
    let confirming = view.confirming;
    let actions = row()
        .key("history-actions")
        .w_full()
        .justify_between()
        .items_center()
        .child(
            Button::new(tr("Back to chats", "Sohbetlere dön"))
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut Settings| s.history_view.back())
                .build(k)
                .key("history-back"),
        )
        .children((!confirming).then(|| {
            row()
                .items_center()
                .gap(6.0)
                .child(favorite_button(k, chat))
                .child(
                    Button::new(tr("Delete chat", "Sohbeti sil"))
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut Settings| s.history_view.confirming = true)
                        .build(k)
                        .key("history-delete"),
                )
        }));
    let mut content = vec![
        actions,
        ui::page_header(
            k,
            game_name(chat),
            tr(
                "Saved text only. No screenshot was stored.",
                "Yalnızca sohbet metni kaydedildi. Ekran görüntüsü saklanmadı.",
            ),
        ),
    ];
    if confirming {
        content.push(ui::card(
            k,
            "confirm-delete",
            [ui::padded(
                "delete-prompt",
                col()
                    .gap(10.0)
                    .w_full()
                    .child(ui::paragraph(
                        tr(
                            "Permanently delete this saved copy?",
                            "Bu kayıtlı kopya kalıcı olarak silinsin mi?",
                        ),
                        BODY,
                        k.c.text_base,
                    ))
                    .child(
                        row()
                            .gap(8.0)
                            .child(
                                Button::new(tr("Cancel", "Vazgeç"))
                                    .variant(ButtonVariant::Outline)
                                    .on_press(|s: &mut Settings| s.history_view.confirming = false)
                                    .build(k)
                                    .key("history-cancel"),
                            )
                            .child(
                                Button::new(tr("Permanently delete", "Kalıcı olarak sil"))
                                    .variant(ButtonVariant::Contrast)
                                    .on_press(remove)
                                    .build(k)
                                    .key("history-confirm"),
                            ),
                    ),
            )],
        ));
    }
    let matched = if view.query.text.trim().is_empty() {
        None
    } else {
        chat.matching_exchange(&view.query.text)
    };
    let start = if view.show_earlier {
        0
    } else {
        matched.unwrap_or(0)
    };
    if start > 0 {
        content.push(
            Button::new(format!(
                "{} ({start})",
                tr("Show earlier questions", "Önceki soruları göster")
            ))
            .variant(ButtonVariant::Outline)
            .on_press(|s: &mut Settings| s.history_view.show_earlier = true)
            .build(k)
            .key("history-earlier"),
        );
    }
    for (i, pair) in chat.exchanges.iter().enumerate().skip(start) {
        let block = |label: &'static str, value: &str| {
            col()
                .w_full()
                .gap(6.0)
                .child(text(label).font(SMALL).color(k.c.text_muted))
                .child(
                    text(value.to_owned())
                        .font(BODY)
                        .color(k.c.text_base)
                        .w_full()
                        .wrap_anywhere(),
                )
        };
        content.push(ui::card(
            k,
            &format!("pair-{i}"),
            [
                ui::padded(
                    "asked",
                    block(
                        if matched == Some(i) {
                            tr("You · Search result", "Siz · Arama sonucu")
                        } else {
                            tr("You", "Siz")
                        },
                        &pair.question,
                    ),
                ),
                ui::padded("answered", block("Cue", &pair.answer)),
            ],
        ));
    }
    content
}

fn filters(k: &Kit, view: &HistoryView, results: usize, total: usize, favorites: usize) -> El {
    let clear = IconButton::new(k.glyph.close)
        .label(tr("Clear search", "Aramayı temizle"))
        .on_press(|s: &mut Settings| s.history_view.query.replace_text(""))
        .build(k)
        .key("history-clear");
    let mut search = TextInput::new(&view.query)
        .width(None)
        .label(tr("Search saved chats", "Kayıtlı sohbetlerde ara"))
        .placeholder(tr(
            "Search games, questions or answers",
            "Oyun, soru veya yanıt ara",
        ))
        .on_edit(|s: &mut Settings| &mut s.history_view.query);
    if !view.query.text.is_empty() {
        search = search.trailing(clear);
    }
    let all = format!("{} ({total})", tr("All", "Tümü"));
    let starred = format!("{} ({favorites})", tr("Favorites", "Favoriler"));
    let summary = if !view.query.text.trim().is_empty() {
        format!(
            "{results} {}",
            if results == 1 {
                tr("result", "sonuç")
            } else {
                tr("results", "sonuç")
            }
        )
    } else {
        format!(
            "{total} / {} {}",
            cue_core::history::MAX_CHATS,
            tr("saved", "kayıt")
        )
    };
    col()
        .w_full()
        .gap(10.0)
        .key("history-filters")
        .child(el().w_full().key("history-search").child(search.build(k)))
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    SegmentedControl::new(
                        &[&all, &starred],
                        Some(usize::from(view.favorites_only)),
                    )
                    .label(tr("Filter chats", "Sohbetleri filtrele"))
                    .fit()
                    .on_pick(|s: &mut Settings, index, _| {
                        s.history_view.favorites_only = index == 1
                    })
                    .build(k)
                    .key("history-scope"),
                )
                .child(text(summary).font(SMALL).color(k.c.text_muted)),
        )
}

pub(super) fn page(k: &Kit, settings: &Settings, state: &AppState) -> Vec<El> {
    let mut content = vec![ui::page_header(
        k,
        Page::History.title(),
        tr(
            "Only chats you save appear here. Text is stored unencrypted on this device. Screenshots are excluded.",
            "Yalnızca kaydettiğiniz sohbetler burada görünür. Metinler bu cihazda şifrelenmeden saklanır. Ekran görüntüleri kaydedilmez.",
        ),
    )];
    let Ok(library) = state.history.try_lock() else {
        content.push(ui::hint(
            k,
            tr("Updating saved chats…", "Kayıtlı sohbetler güncelleniyor…"),
        ));
        return content;
    };
    if let Some(chat) = settings
        .history_view
        .selected
        .as_deref()
        .and_then(|id| library.get(id))
    {
        return reader(k, chat, &settings.history_view);
    }
    if library.load_problem() {
        content.push(ui::hint(
            k,
            tr(
                "Some saved chats could not be loaded.",
                "Bazı kayıtlı sohbetler yüklenemedi.",
            ),
        ));
    }
    if library.chats().is_empty() {
        content.push(ui::card(
            k,
            "empty-library",
            [ui::empty(
                k,
                "no-chats",
                &HISTORY_ICON,
                tr("No saved chats", "Kayıtlı sohbet yok"),
                tr(
                    "After an answer, choose Save in the game panel.",
                    "Bir yanıt aldıktan sonra oyun panelinde Kaydet’i seçin.",
                ),
            )],
        ));
        return content;
    }
    let view = &settings.history_view;
    let mut groups = BTreeMap::<&str, Vec<El>>::new();
    let mut results = 0;
    let mut favorites = 0;
    for chat in library.chats() {
        favorites += usize::from(chat.is_favorite());
        let Some(index) = view.result(chat) else {
            continue;
        };
        results += 1;
        let id = chat.id.clone();
        let count = chat.exchanges.len();
        let preview: String = chat.exchanges[index]
            .question
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(88)
            .collect();
        let label = if index > 0 {
            format!("{} {} / {count}", tr("Match", "Eşleşme"), index + 1)
        } else if count == 1 {
            tr("1 answer", "1 yanıt").into()
        } else {
            format!("{count} {}", tr("answers", "yanıt"))
        };
        let action = Button::new(tr("Read", "Oku"))
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut Settings| {
                s.history_view.selected = Some(id.clone());
                s.history_view.confirming = false;
            })
            .build(k)
            .key(format!("read-{}", chat.id));
        groups.entry(game_name(chat)).or_default().push(ui::setting(
            k,
            &chat.id,
            preview,
            Some(label),
            row()
                .items_center()
                .gap(6.0)
                .child(favorite_button(k, chat))
                .child(action),
        ));
    }
    content.push(filters(k, view, results, library.chats().len(), favorites));
    if view.favorites_only && results > 0 {
        content.push(ui::hint(k, tr(
            "In a new chat for the same game, open Favorites to reuse the first question.",
            "Aynı oyunda yeni bir sohbet açıp Favoriler’den ilk soruyu tekrar kullanabilirsiniz.",
        )));
    }
    if results == 0 {
        let (title, detail) = if view.favorites_only && favorites == 0 {
            (
                tr("No favorites yet", "Henüz favori yok"),
                tr(
                    "Select the star next to a chat to save it here.",
                    "Sohbetin yanındaki yıldızı seçerek favorilerinize ekleyin.",
                ),
            )
        } else {
            (
                tr("No matching chats", "Eşleşen sohbet yok"),
                tr(
                    "Try a different word or clear the filters.",
                    "Farklı bir kelime deneyin veya filtreleri temizleyin.",
                ),
            )
        };
        content.push(ui::card(
            k,
            "no-results",
            [
                ui::empty(k, "no-match", &HISTORY_ICON, title, detail),
                ui::padded(
                    "reset",
                    Button::new(tr("Clear filters", "Filtreleri temizle"))
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut Settings| s.history_view = Default::default())
                        .build(k)
                        .key("history-reset"),
                ),
            ],
        ));
    }
    for (index, (game, rows)) in groups.into_iter().enumerate() {
        content.push(ui::group(
            k,
            &format!("game-{index}"),
            game,
            ui::card(k, "chats", rows),
        ));
    }
    content
}

pub(super) fn scene(settings: &mut Settings) {
    settings.page = Page::History;
    let store = settings.hub.state().history.clone();
    let mut history = store.lock().unwrap();
    *history = cue_core::history::History::in_memory();
    for (game, q, a, favorite) in [
        (
            "Elden Ring",
            tr("Where is the church?", "Kilise nerede?"),
            tr("Follow the road north.", "Yolu kuzeye doğru takip et."),
            false,
        ),
        (
            "Dota 2",
            tr("Where should I ward?", "Nereye totem koymalıyım?"),
            tr(
                "Cover the river entrance.",
                "Nehir girişini görüş altında tut.",
            ),
            true,
        ),
        (
            "Dota 2",
            tr(
                "Which lane should I help?",
                "Hangi koridora yardıma gitmeliyim?",
            ),
            tr(
                "Check the minimap before rotating.",
                "Koridor değiştirmeden önce mini haritayı kontrol et.",
            ),
            false,
        ),
    ] {
        let mut chat = Conversation {
            id: cue_core::unique_id("conversation"),
            system: String::new(),
            image: None,
            image_turn: 0,
            turns: Vec::new(),
        };
        chat.push(Role::User, q);
        chat.push(Role::Assistant, a);
        if favorite {
            chat.push(
                Role::User,
                tr(
                    "What if the enemy team is missing?",
                    "Rakip takım görünmüyorsa ne yapmalıyım?",
                ),
            );
            chat.push(
                Role::Assistant,
                tr(
                    "Check Roshan with your team. Avoid walking in alone.",
                    "Takımınla birlikte Roshan’ı kontrol et. Tek başına girme.",
                ),
            );
        }
        history.save(&chat, game).unwrap();
        if favorite {
            history.set_favorite(&chat.id, true).unwrap();
        }
    }
}

pub(super) fn reader_scene(settings: &mut Settings) {
    scene(settings);
    let store = settings.hub.state().history.clone();
    settings.history_view.selected = Some(store.lock().unwrap().chats()[0].id.clone());
}

pub(super) fn search_scene(settings: &mut Settings) {
    scene(settings);
    settings.history_view.query.replace_text("Roshan");
    settings.history_view.favorites_only = true;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn searching_favorites_and_returning_from_a_match_keeps_both_filters() {
        let mut settings = super::super::detached();
        search_scene(&mut settings);
        let store = settings.hub.state().history.clone();
        let library = store.lock().unwrap();
        let view = &mut settings.history_view;
        let matching = |view: &HistoryView| {
            library
                .chats()
                .iter()
                .filter_map(|c| view.result(c))
                .collect::<Vec<_>>()
        };
        assert_eq!(matching(view), [1]);
        view.selected = Some(library.chats()[1].id.clone());
        view.show_earlier = true;
        view.confirming = true;
        view.back();
        assert!(!view.reading() && !view.confirming && !view.show_earlier);
        assert!(view.favorites_only);
        assert_eq!(view.query.text, "Roshan");
        view.query.replace_text("Dota");
        assert_eq!(matching(view), [0]);
        view.favorites_only = false;
        assert_eq!(matching(view), [0, 0]);
        view.query.replace_text("no match");
        assert!(matching(view).is_empty());
    }

    #[test]
    fn deleting_requires_confirmation_and_leaves_other_chats_alone() {
        let mut settings = super::super::detached();
        reader_scene(&mut settings);
        let store = settings.hub.state().history.clone();
        remove(&mut settings);
        assert_eq!(store.lock().unwrap().chats().len(), 3);
        settings.history_view.confirming = true;
        remove(&mut settings);
        assert_eq!(store.lock().unwrap().chats().len(), 2);
        assert!(settings.history_view.selected.is_none());
    }
}
