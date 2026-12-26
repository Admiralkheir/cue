//! Local snapshots of conversations the player explicitly saves.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{Conversation, Language, Role};

pub const MAX_CHATS: usize = 100;
const MAX_CHAT_BYTES: usize = 256 * 1024;
const MAX_EXCHANGES: usize = 64;
const PENDING_FILE: &str = ".pending";
const LOCK_FILE: &str = ".lock";

#[derive(Error, Debug, PartialEq, Eq)]
pub enum HistoryError {
    #[error("saved chat storage is unavailable")]
    Unavailable,
    #[error("the chat has no completed answers")]
    Empty,
    #[error("the chat is too large to save")]
    TooLarge,
    #[error("the saved chat library is full")]
    Full,
    #[error("saved chat storage could not be updated")]
    Storage,
}

impl HistoryError {
    pub fn message(&self, language: Language) -> &'static str {
        match (self, language) {
            (Self::Unavailable, Language::English) => "Saved chat storage is unavailable.",
            (Self::Unavailable, Language::Turkish) => "Kayıtlı sohbet deposuna erişilemiyor.",
            (Self::Empty, Language::English) => "Wait for an answer before saving this chat.",
            (Self::Empty, Language::Turkish) => "Sohbeti kaydetmeden önce bir yanıt bekleyin.",
            (Self::TooLarge, Language::English) => "This chat is too large to save.",
            (Self::TooLarge, Language::Turkish) => "Bu sohbet kaydedilemeyecek kadar büyük.",
            (Self::Full, Language::English) => "Delete a saved chat to make room for a new one.",
            (Self::Full, Language::Turkish) => {
                "Yeni bir sohbete yer açmak için kayıtlı bir sohbeti silin."
            }
            (Self::Storage, Language::English) => "Couldn't update saved chats.",
            (Self::Storage, Language::Turkish) => "Kayıtlı sohbetler güncellenemedi.",
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct SavedExchange {
    pub question: String,
    pub answer: String,
}

#[derive(Serialize, Deserialize)]
pub struct SavedChat {
    pub id: String,
    pub game: String,
    pub exchanges: Vec<SavedExchange>,
    saved_at_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    favorite: bool,
    #[serde(skip)]
    search_text: OnceLock<Vec<String>>,
}

// Treat dotted and dotless I alike so either keyboard can find Turkish words.
fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter(|&c| c != '\u{307}')
        .map(|c| match c {
            'ı' => 'i',
            'ş' => 's',
            'ğ' => 'g',
            'ü' => 'u',
            'ö' => 'o',
            'ç' => 'c',
            _ => c,
        })
        .collect()
}

impl SavedChat {
    pub fn is_favorite(&self) -> bool {
        self.favorite
    }

    /// Returns the first matching exchange, or the opening question for a game match.
    pub fn matching_exchange(&self, query: &str) -> Option<usize> {
        let needle = fold(query.trim());
        if needle.is_empty() || fold(&self.game).contains(&needle) {
            return Some(0);
        }
        self.search_text
            .get_or_init(|| {
                self.exchanges
                    .iter()
                    .map(|pair| {
                        let mut text = fold(&pair.question);
                        text.push('\0');
                        text.push_str(&fold(&pair.answer));
                        text
                    })
                    .collect()
            })
            .iter()
            .position(|text| text.contains(&needle))
    }

    fn encoded(&self) -> Result<Vec<u8>, HistoryError> {
        let bytes = serde_json::to_vec(self).map_err(|_| HistoryError::Storage)?;
        if bytes.len() > MAX_CHAT_BYTES {
            return Err(HistoryError::TooLarge);
        }
        Ok(bytes)
    }
}

pub struct History {
    path: Option<PathBuf>,
    in_memory: bool,
    chats: Vec<SavedChat>,
    load_problem: bool,
}

impl History {
    pub fn load() -> Self {
        Self::open(
            ProjectDirs::from("io.github", "Admiralkheir", "Cue")
                .map(|dirs| dirs.data_local_dir().join("saved-chats")),
        )
    }

    fn open(path: Option<PathBuf>) -> Self {
        let mut history = Self {
            path,
            in_memory: false,
            chats: Vec::new(),
            load_problem: false,
        };
        if let Some(path) = &history.path {
            match read_chats(path) {
                Ok((chats, load_problem)) => {
                    history.chats = chats;
                    history.load_problem = load_problem;
                }
                Err(_) => history.load_problem = true,
            }
        } else {
            history.load_problem = true;
        }
        history
    }

    /// For headless settings scenes and tests.
    pub fn in_memory() -> Self {
        Self {
            path: None,
            in_memory: true,
            chats: Vec::new(),
            load_problem: false,
        }
    }

    /// Newest saved first.
    pub fn chats(&self) -> &[SavedChat] {
        &self.chats
    }

    pub fn load_problem(&self) -> bool {
        self.load_problem
    }

    pub fn get(&self, id: &str) -> Option<&SavedChat> {
        self.chats.iter().find(|chat| chat.id == id)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    /// Only opening questions explicitly marked for this game. Never include an
    /// answer, the rest of the thread, or a question from an unidentified game.
    pub fn favorite_questions(&self, game: &str) -> Vec<&str> {
        let game = game.trim();
        if game.is_empty() {
            return Vec::new();
        }
        let mut seen = std::collections::HashSet::new();
        self.chats
            .iter()
            .filter(|chat| chat.favorite && chat.game.eq_ignore_ascii_case(game))
            .map(|chat| chat.exchanges[0].question.trim())
            .filter(|q| seen.insert(*q))
            .collect()
    }

    /// Saves the completed exchanges currently present. Saving the same conversation again
    /// replaces its snapshot. Pass the game profile's name, the captured process name, or "".
    pub fn save(&mut self, conversation: &Conversation, game: &str) -> Result<(), HistoryError> {
        let mut chat = snapshot(conversation, game)?;
        if self.in_memory {
            chat.favorite = self.get(&chat.id).is_some_and(SavedChat::is_favorite);
            chat.encoded()?;
            if self.chats.len() >= MAX_CHATS && !self.contains(&chat.id) {
                return Err(HistoryError::Full);
            }
            self.chats.retain(|existing| existing.id != chat.id);
            self.chats.insert(0, chat);
            return Ok(());
        }
        let path = self.path.as_deref().ok_or(HistoryError::Unavailable)?;
        create_directory(path).map_err(|_| HistoryError::Storage)?;
        let _lock = lock(path).map_err(|_| HistoryError::Storage)?;
        let file = chat_path(path, &chat.id);
        if file.try_exists().map_err(|_| HistoryError::Storage)? {
            chat.favorite = read_chat(&file, &chat.id)
                .ok_or(HistoryError::Storage)?
                .favorite;
        } else if chat_paths(path).map_err(|_| HistoryError::Storage)?.len() >= MAX_CHATS {
            return Err(HistoryError::Full);
        }
        let bytes = chat.encoded()?;
        write_chat(path, &file, &bytes).map_err(|_| HistoryError::Storage)?;
        self.chats.retain(|existing| existing.id != chat.id);
        self.chats.insert(0, chat);
        self.chats.truncate(MAX_CHATS);
        Ok(())
    }

    /// Change only the marker. Keep the save timestamp and the most recent text.
    pub fn set_favorite(&mut self, id: &str, favorite: bool) -> Result<(), HistoryError> {
        let chat = self
            .chats
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or(HistoryError::Storage)?;
        if self.in_memory {
            let previous = std::mem::replace(&mut chat.favorite, favorite);
            if let Err(err) = chat.encoded() {
                chat.favorite = previous;
                return Err(err);
            }
        } else {
            let path = self.path.as_deref().ok_or(HistoryError::Unavailable)?;
            let _lock = lock(path).map_err(|_| HistoryError::Storage)?;
            let file = chat_path(path, id);
            let mut latest = read_chat(&file, id).ok_or(HistoryError::Storage)?;
            latest.favorite = favorite;
            write_chat(path, &file, &latest.encoded()?).map_err(|_| HistoryError::Storage)?;
            *chat = latest;
        }
        Ok(())
    }

    pub fn delete(&mut self, id: &str) -> Result<(), HistoryError> {
        if !valid_id(id) {
            return Err(HistoryError::Storage);
        }
        if !self.in_memory {
            let path = self.path.as_deref().ok_or(HistoryError::Unavailable)?;
            let _lock = lock(path).map_err(|_| HistoryError::Storage)?;
            remove_if_present(&path.join(PENDING_FILE)).map_err(|_| HistoryError::Storage)?;
            remove_if_present(&chat_path(path, id)).map_err(|_| HistoryError::Storage)?;
        }
        self.chats.retain(|chat| chat.id != id);
        Ok(())
    }
}

fn snapshot(conversation: &Conversation, game: &str) -> Result<SavedChat, HistoryError> {
    if !valid_id(&conversation.id) {
        return Err(HistoryError::Storage);
    }
    let mut exchanges = Vec::new();
    let mut text_bytes = game.len();
    for pair in conversation.turns.windows(2) {
        let (question, answer) = (&pair[0], &pair[1]);
        if (question.role, answer.role) != (Role::User, Role::Assistant)
            || question.text.trim().is_empty()
            || answer.text.trim().is_empty()
        {
            continue;
        }
        text_bytes = text_bytes
            .saturating_add(question.text.len())
            .saturating_add(answer.text.len());
        if exchanges.len() == MAX_EXCHANGES || text_bytes > MAX_CHAT_BYTES {
            return Err(HistoryError::TooLarge);
        }
        exchanges.push(SavedExchange {
            question: question.text.clone(),
            answer: answer.text.clone(),
        });
    }
    if exchanges.is_empty() {
        return Err(HistoryError::Empty);
    }
    let saved_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64);
    Ok(SavedChat {
        id: conversation.id.clone(),
        game: game.trim().to_owned(),
        exchanges,
        saved_at_ms,
        favorite: false,
        search_text: OnceLock::new(),
    })
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix("conversation-").is_some_and(|suffix| {
        suffix.split_once('-').is_some_and(|(timestamp, sequence)| {
            [timestamp, sequence].into_iter().all(|part| {
                !part.is_empty()
                    && part.len() <= 32
                    && part.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
        })
    })
}

fn chat_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

fn create_directory(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn private_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

fn lock(dir: &Path) -> io::Result<File> {
    let file = private_file()
        .create(true)
        .read(true)
        .open(dir.join(LOCK_FILE))?;
    file.try_lock().map_err(io::Error::other)?;
    Ok(file)
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn write_chat(dir: &Path, target: &Path, bytes: &[u8]) -> io::Result<()> {
    let pending = dir.join(PENDING_FILE);
    remove_if_present(&pending)?;
    let result = (|| {
        {
            let mut file = private_file().create_new(true).open(&pending)?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        fs::rename(&pending, target)
    })();
    if result.is_err() {
        let _ = remove_if_present(&pending);
    }
    result
}

fn chat_paths(dir: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
            && let Some(id) = path.file_stem().and_then(|stem| stem.to_str())
            && valid_id(id)
            && entry.file_type()?.is_file()
        {
            paths.push((id.to_owned(), path));
            if paths.len() > MAX_CHATS {
                break;
            }
        }
    }
    Ok(paths)
}

fn read_chats(dir: &Path) -> io::Result<(Vec<SavedChat>, bool)> {
    match dir.try_exists() {
        Ok(false) => return Ok((Vec::new(), false)),
        result => {
            result?;
        }
    }
    let _lock = lock(dir)?;
    let mut load_problem = remove_if_present(&dir.join(PENDING_FILE)).is_err();
    let paths = chat_paths(dir)?;
    load_problem |= paths.len() > MAX_CHATS;
    let mut chats = Vec::new();
    for (id, path) in paths.into_iter().take(MAX_CHATS) {
        match read_chat(&path, &id) {
            Some(chat) => chats.push(chat),
            None => load_problem = true,
        }
    }
    chats.sort_unstable_by(|a, b| {
        b.saved_at_ms
            .cmp(&a.saved_at_ms)
            .then_with(|| b.id.cmp(&a.id))
    });
    Ok((chats, load_problem))
}

fn read_chat(path: &Path, id: &str) -> Option<SavedChat> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(MAX_CHAT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_CHAT_BYTES {
        return None;
    }
    let chat: SavedChat = serde_json::from_slice(&bytes).ok()?;
    (chat.id == id
        && !chat.exchanges.is_empty()
        && chat.exchanges.len() <= MAX_EXCHANGES
        && chat
            .exchanges
            .iter()
            .all(|pair| !pair.question.trim().is_empty() && !pair.answer.trim().is_empty()))
    .then_some(chat)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EncodedFrame;

    fn example() -> Conversation {
        let mut conversation = Conversation {
            id: crate::unique_id("conversation"),
            system: "raw window title and profile notes".into(),
            image: Some(EncodedFrame {
                width: 2,
                height: 1,
                jpeg: vec![147, 92, 7],
            }),
            image_turn: 0,
            turns: Vec::new(),
        };
        conversation.push(Role::User, "Where is the map?");
        conversation.push(Role::Assistant, "Look beside the sign.");
        conversation
    }

    #[test]
    fn only_unique_favorite_openers_for_the_current_game_can_be_reused() {
        let mut library = History::in_memory();
        for (game, question, mark) in [
            ("Another", "Wrong game", true),
            ("", "Unknown", true),
            ("Game", "Unmarked", false),
            ("Game", "First", true),
            ("Game", "Second", true),
            ("GAME", "First", true),
        ] {
            let mut chat = example();
            chat.turns[0].text = question.into();
            chat.push(Role::User, "Follow-up");
            chat.push(Role::Assistant, "Some answer");
            library.save(&chat, game).unwrap();
            library.set_favorite(&chat.id, mark).unwrap();
        }
        assert_eq!(library.favorite_questions("game"), ["First", "Second"]);
        assert!(library.favorite_questions("").is_empty());
    }

    #[test]
    fn favorites_survive_resaving_and_legacy_chats_start_unmarked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_owned();
        let mut history = History::open(Some(path.clone()));
        let mut chat = example();
        history.save(&chat, "Game").unwrap();
        let json = fs::read_to_string(chat_path(&path, &chat.id)).unwrap();
        assert!(!json.contains("favorite"));
        let mut other = History::open(Some(path.clone()));
        assert!(!other.get(&chat.id).unwrap().is_favorite());
        other.set_favorite(&chat.id, true).unwrap();
        chat.push(Role::User, "Now what?");
        chat.push(Role::Assistant, "Go left.");
        history.save(&chat, "Game").unwrap();
        let saved = History::open(Some(path.clone()));
        assert!(saved.get(&chat.id).unwrap().is_favorite());
        other.set_favorite(&chat.id, false).unwrap();
        let reopened = History::open(Some(path));
        let updated = reopened.get(&chat.id).unwrap();
        assert_eq!(updated.exchanges.len(), 2);
        assert_eq!(updated.saved_at_ms, saved.chats()[0].saved_at_ms);
        assert!(!updated.is_favorite());
    }

    #[test]
    fn a_failed_favorite_change_never_restores_a_deleted_chat() {
        let dir = tempfile::tempdir().unwrap();
        let mut history = History::open(Some(dir.path().to_owned()));
        let chat = example();
        history.save(&chat, "Game").unwrap();
        fs::remove_file(chat_path(dir.path(), &chat.id)).unwrap();
        assert_eq!(
            history.set_favorite(&chat.id, true),
            Err(HistoryError::Storage)
        );
        assert!(!history.get(&chat.id).unwrap().is_favorite());
        assert!(!chat_path(dir.path(), &chat.id).exists());
    }

    #[test]
    fn local_search_matches_games_and_follow_ups_with_turkish_or_ascii_input() {
        let mut chat = example();
        chat.push(Role::User, "Hangi eşyayı almalıyım?");
        chat.push(Role::Assistant, "GÖRÜŞ İÇİN totem al.");
        let saved = snapshot(&chat, "Dota 2").unwrap();
        for query in ["", "  DoTA ", "MAP", "sign"] {
            assert_eq!(saved.matching_exchange(query), Some(0));
        }
        for query in ["görüş için", "gorus icin", "ESYAYI", "Almalıyım"] {
            assert_eq!(saved.matching_exchange(query), Some(1));
        }
        assert_eq!(saved.matching_exchange("window title"), None);
        assert_eq!(saved.matching_exchange("private"), None);
        let json = serde_json::to_string(&saved).unwrap();
        assert!(!json.contains("search_text"));
        assert!(!json.contains("gorus icin"));
    }

    #[test]
    fn saving_is_explicit_and_only_writes_completed_text_pairs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saved-chats");
        let mut history = History::open(Some(path.clone()));
        let mut chat = example();
        chat.push(Role::User, "An unfinished follow-up");
        assert!(!path.exists());
        assert!(!history.contains(&chat.id));

        history.save(&chat, "Example game").unwrap();
        let bytes = fs::read_to_string(chat_path(&path, &chat.id)).unwrap();
        assert!(bytes.contains("Where is the map?"));
        assert!(bytes.contains("Look beside the sign."));
        for omitted in [
            "raw window title",
            "profile notes",
            "jpeg",
            "image",
            "unfinished",
        ] {
            assert!(!bytes.contains(omitted));
        }
        let reopened = History::open(Some(path));
        let saved = reopened.get(&chat.id).unwrap();
        assert_eq!(saved.game, "Example game");
        assert_eq!(saved.exchanges.len(), 1);
    }

    #[test]
    fn resaving_updates_the_snapshot_and_deletion_survives_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saved-chats");
        let mut history = History::open(Some(path.clone()));
        let mut chat = example();
        history.save(&chat, "Example game").unwrap();
        let other = example();
        history.save(&other, "Another game").unwrap();
        chat.push(Role::User, "What about a shortcut?");
        chat.push(Role::Assistant, "Use the gate.");
        assert_eq!(history.get(&chat.id).unwrap().exchanges.len(), 1);
        history.save(&chat, "Example game").unwrap();
        let mut reopened = History::open(Some(path.clone()));
        assert_eq!(reopened.chats().len(), 2);
        assert_eq!(reopened.get(&chat.id).unwrap().exchanges.len(), 2);
        reopened.delete(&chat.id).unwrap();
        let after_delete = History::open(Some(path));
        assert!(!after_delete.contains(&chat.id));
        assert!(after_delete.contains(&other.id));
    }

    #[test]
    fn limits_preserve_the_previous_snapshot_and_require_explicit_deletion() {
        let mut history = History::in_memory();
        let mut chat = example();
        history.save(&chat, "").unwrap();
        chat.push(Role::User, "A follow-up");
        chat.push(Role::Assistant, "a".repeat(MAX_CHAT_BYTES));
        assert_eq!(history.save(&chat, ""), Err(HistoryError::TooLarge));
        assert_eq!(history.get(&chat.id).unwrap().exchanges.len(), 1);
        for _ in 1..MAX_CHATS {
            history.save(&example(), "").unwrap();
        }
        let extra = example();
        assert_eq!(history.save(&extra, ""), Err(HistoryError::Full));
        assert_eq!(history.chats().len(), MAX_CHATS);
        history.delete(&chat.id).unwrap();
        history.save(&extra, "").unwrap();
        assert_eq!(history.chats().len(), MAX_CHATS);
    }

    #[test]
    fn an_interrupted_write_is_discarded_and_a_bad_file_does_not_hide_other_chats() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_owned();
        let mut history = History::open(Some(path.clone()));
        let chat = example();
        history.save(&chat, "").unwrap();
        fs::write(path.join(PENDING_FILE), "unfinished write").unwrap();
        fs::write(chat_path(&path, &example().id), "{").unwrap();
        let reopened = History::open(Some(path.clone()));
        assert!(reopened.contains(&chat.id));
        assert!(reopened.load_problem());
        assert!(!path.join(PENDING_FILE).exists());
    }
}
