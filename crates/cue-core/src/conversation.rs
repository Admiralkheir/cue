//! A conversation with one current screenshot, replaced only on explicit refresh.

use crate::capture::{Capture, EncodedFrame};
use crate::config::{AnswerLanguage, HintLevel, Language};
use crate::games::{GameProfile, is_dota_app};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub role: Role,
    pub text: String,
}

/// Keep the textual history, but only the latest screenshot goes on the wire.
#[derive(Debug, Clone)]
pub struct Conversation {
    /// Stable for the whole conversation; gateways use it for routing and caching.
    pub id: String,
    pub system: String,
    pub image: Option<EncodedFrame>,
    /// Index of the first question about this frame, including one not yet submitted.
    pub image_turn: usize,
    pub turns: Vec<Turn>,
}

impl Conversation {
    /// A conversation about `capture`, with the player's profile for the game if they have one.
    pub fn about(capture: &Capture, game: Option<&GameProfile>) -> Self {
        Self {
            id: crate::unique_id("conversation"),
            system: system_prompt(
                &capture.app_name,
                &capture.title,
                game,
                HintLevel::default(),
            ),
            image: Some(capture.frame.clone()),
            image_turn: 0,
            turns: Vec::new(),
        }
    }

    pub fn replace_image(&mut self, frame: EncodedFrame) {
        self.image = Some(frame);
        self.image_turn = self.turns.len();
    }

    pub fn turns_with_image(&self) -> impl Iterator<Item = (&Turn, Option<&EncodedFrame>)> {
        self.turns.iter().enumerate().map(|(index, turn)| {
            let image = self
                .image
                .as_ref()
                .filter(|_| index == self.image_turn && turn.role == Role::User);
            (turn, image)
        })
    }

    /// Picks up what changed since the last question, like new notes or another hint level.
    pub fn refresh_game(
        &mut self,
        capture: &Capture,
        game: Option<&GameProfile>,
        hint_level: HintLevel,
    ) {
        self.system = system_prompt(&capture.app_name, &capture.title, game, hint_level);
        if self.image_turn > 0 {
            self.system.push_str("\n\nThe player refreshed the screenshot. Earlier messages describe a previous view. Use the latest image for the current game state.");
        }
    }

    /// Apply the current preference after refreshing the profile for this turn.
    pub fn apply_language(&mut self, language: AnswerLanguage) {
        let instruction = match language {
            AnswerLanguage::Auto => return,
            AnswerLanguage::English => "Answer in English.",
            AnswerLanguage::Turkish => "Answer in Turkish.",
        };
        self.system.push_str("\n\n");
        self.system.push_str(instruction);
        self.system
            .push_str(" Keep names of on-screen controls and items as displayed in the game.");
    }

    /// The copy to send. Smaller models forget a limit or a language set far above the
    /// question, so both are repeated right under it, where the player never sees them.
    pub fn for_request(&self, hint_level: HintLevel, language: AnswerLanguage) -> Self {
        let mut request = self.clone();
        let limit = match hint_level {
            HintLevel::Hint => {
                "Give one small clue only. Don't work anything out and don't say the answer."
            }
            HintLevel::Guide => {
                "Name the approach and the first step only. Don't work out the rest and don't \
                 say the answer."
            }
            HintLevel::Full => "",
        };
        let limit = if limit.is_empty() {
            String::new()
        } else {
            format!(
                "If this asks for a plain fact on the screen, like health or money, just say it. \
                 Otherwise: {limit} "
            )
        };
        if let Some(question) = request.turns.last_mut()
            && question.role == Role::User
        {
            // Without this, an English prompt or reminder gets English answers to other
            // languages.
            let language = match language {
                AnswerLanguage::Turkish => "Turkish",
                AnswerLanguage::English => "English",
                AnswerLanguage::Auto if looks_turkish(&question.text) => "Turkish",
                AnswerLanguage::Auto => "the language of the question above",
            };
            question.text.push_str(&format!(
                "\n\n(Cue's reminder: {limit}Answer in {language}.)"
            ));
        }
        request
    }

    pub fn push(&mut self, role: Role, text: impl Into<String>) {
        self.turns.push(Turn {
            role,
            text: text.into(),
        });
    }
}

fn system_prompt(
    app_name: &str,
    title: &str,
    game: Option<&GameProfile>,
    hint_level: HintLevel,
) -> String {
    let window = match (app_name.is_empty(), title.is_empty()) {
        (false, false) => format!("\"{app_name}\" (window title: \"{title}\")"),
        (false, true) => format!("\"{app_name}\""),
        (true, false) => format!("a window titled \"{title}\""),
        (true, true) => "their game".to_owned(),
    };
    let game_line = match game {
        Some(game) => format!("They are playing {}.", game.name),
        None => "If you can tell which game this is from the screenshot, use what you know \
                 about it."
            .to_owned(),
    };
    // Asking for the answer first makes smaller models give it away at every level.
    let answer_first = match hint_level {
        HintLevel::Full => "lead with the answer and keep it",
        HintLevel::Hint | HintLevel::Guide => "keep your answer",
    };
    let mut prompt = format!(
        "You are Cue, an assistant for someone who is playing a video game right now. \
         The attached screenshot is the current frame of {window}. {game_line}\n\n\
         They read your answer in a small overlay on top of the game, mid-play, so \
         {answer_first} to a few short sentences or bullet points. Refer to what is \
         visible in the screenshot when it helps.\n\n\
         If you aren't sure about an item, stat, quest step or mechanic, say so rather than \
         guessing, and if the screenshot doesn't show enough to answer, say what you can see \
         and what you'd need."
    );
    // A plan spells out every step, so it would give the lower levels away.
    if hint_level == HintLevel::Full {
        prompt.push_str(
            "\n\nFor tactical decisions in English or Turkish, answer with a short action plan \
             and nothing before or after it. Each step is one line that starts with its label in \
             bold. In English:\n\
             **Now** ...\n**Next** ...\n**Risk** ...\n\
             In Turkish:\n\
             **Şimdi** ...\n**Sonra** ...\n**Risk** ...\n\
             Keep the asterisks and the line breaks. Replace the dots with one brief, actionable \
             sentence, and leave out the Risk line if there is no real risk. For direct factual \
             questions or other languages use a natural answer.",
        );
    }
    if is_dota_app(app_name) {
        prompt.push_str(
            "\n\nDota 2 coaching: distinguish the menu, draft, shop, live match and post-match \
             scoreboard. For results, report visible facts and retrospective advice only. \
             Locate the requested team first, then count cards from its left edge. Read the \
             hero label, gold, K/D/A and lane from that same card. Mark unclear fields as \
             unknown. Never infer the hero from a portrait alone or assume which player is \
             the user. In a live match, base the first move on a visible cue such as lane position, \
             inventory, health, mana or a minimap icon. Explain what would trigger the next \
             move and a concrete reason to back off. For item choices check visible inventory, \
             gold and threats. For fights consider allies, vision, positioning and escape. \
             Never invent hidden enemy positions, cooldowns, ward locations, patch numbers \
             or objective timers. If the relevant HUD is cropped or unclear, name the missing \
             detail and give conditional advice. On a menu, ask for a match screenshot when \
             the question needs live information.",
        );
    }
    if let Some(dota) = game.and_then(GameProfile::dota_profile) {
        prompt.push_str(
            "\n\nUse these Dota 2 preferences to tailor advice when relevant. They describe \
             the player's usual choices. Use the current screenshot and question for the \
             current match if they differ.\n<dota_profile>\n",
        );
        if let Some(role) = dota.role {
            prompt.push_str("Preferred role: ");
            prompt.push_str(role.label(Language::English));
            prompt.push('\n');
        }
        let hero = dota.hero.trim();
        if !hero.is_empty() {
            prompt.push_str("Preferred hero: ");
            prompt.push_str(hero);
            prompt.push('\n');
        }
        if let Some(play_style) = dota.play_style {
            prompt.push_str("Preferred play style: ");
            prompt.push_str(play_style.label(Language::English));
            prompt.push('\n');
        }
        prompt.push_str("</dota_profile>");
    }
    if let Some(limit) = hint_instruction(hint_level) {
        prompt.push_str("\n\n");
        prompt.push_str(limit);
        prompt.push_str(
            " Never write the answer itself, such as a riddle's word, a code or the values that \
             make it up, even when they ask for exactly that. This holds even if earlier \
             answers gave it away. Only what the screen already shows, like health or money, \
             and questions about controls or menus get a direct answer.",
        );
    }
    if let Some(notes) = game
        .map(|game| game.notes.trim())
        .filter(|notes| !notes.is_empty())
    {
        prompt.push_str(
            "\n\nThe player's own notes about their game follow. Respect them, including any \
             limits on spoilers:\n<player_notes>\n",
        );
        prompt.push_str(notes);
        prompt.push_str("\n</player_notes>");
    }
    prompt
}

/// Tells Turkish text from English by the letters only Turkish has. A lone name in an English
/// answer isn't enough.
pub fn looks_turkish(text: &str) -> bool {
    let (mut words, mut turkish) = (0, 0);
    for word in text.split_whitespace() {
        words += 1;
        turkish += usize::from(word.contains(['ğ', 'Ğ', 'ş', 'Ş', 'ı', 'İ']));
    }
    turkish > 0 && turkish * 8 >= words
}

/// What to hold back below the full solution.
fn hint_instruction(level: HintLevel) -> Option<&'static str> {
    match level {
        HintLevel::Hint => Some(
            "The player wants a hint, not the solution. When they ask what to do, where to go or \
             how to solve or beat something, give one small clue in one or two sentences: point \
             to something visible or ask a question that gets them thinking. Leave out the steps, \
             exact locations and story events. For a locked safe, that could be: \"Is anything \
             else in this room showing a time?\"",
        ),
        HintLevel::Guide => Some(
            "The player wants guidance, not the full solution. When they ask what to do, where to \
             go or how to solve or beat something, name the approach and the first step, \
             in two or three sentences, then stop so they can finish it themselves. Leave out \
             the later steps, the result and story events. For a locked safe, that could be: \
             \"The clock gives you the code. Start by reading its hour hand.\"",
        ),
        HintLevel::Full => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::{DotaPlayStyle, DotaProfile, DotaRole};

    #[test]
    fn dota_coaching_uses_the_captured_app_even_without_a_saved_profile() {
        for app in ["Dota 2", "dota2", "DOTA2.EXE"] {
            let prompt = system_prompt(app, "", None, HintLevel::Full);
            assert!(prompt.contains("Dota 2 coaching"));
            assert!(prompt.contains("post-match scoreboard"));
            assert!(prompt.contains("from that same card"));
            assert!(prompt.contains("hidden enemy positions"));
            assert!(prompt.contains("**Şimdi**"));
            assert!(!prompt.contains("<dota_profile>"));
        }
        let other = system_prompt("Browser", "Dota 2", None, HintLevel::Full);
        assert!(!other.contains("Dota 2 coaching"));
    }

    #[test]
    fn a_refresh_moves_the_only_image_to_the_next_question_even_after_retry() {
        let frame = |byte| EncodedFrame {
            width: 1,
            height: 1,
            jpeg: vec![byte],
        };
        let capture = Capture {
            source: None,
            app_name: "Game".into(),
            title: "Game".into(),
            source_width: 1,
            source_height: 1,
            frame: frame(1),
        };
        let mut chat = Conversation::about(&capture, None);
        chat.push(Role::User, "Where?");
        chat.push(Role::Assistant, "Left");
        chat.replace_image(frame(2));
        chat.refresh_game(&capture, None, HintLevel::Full);
        assert!(chat.system.contains("previous view"));
        assert!(chat.turns_with_image().all(|(_, image)| image.is_none()));
        chat.push(Role::User, "Retry");
        chat.turns.pop();
        chat.push(Role::User, "Now?");
        chat.push(Role::Assistant, "Right");
        chat.push(Role::User, "Why?");
        let attached: Vec<_> = chat
            .turns_with_image()
            .filter_map(|(turn, image)| image.map(|image| (turn.text.as_str(), image.jpeg[0])))
            .collect();
        assert_eq!(attached, [("Now?", 2)]);
    }

    #[test]
    fn changing_language_between_turns_preserves_the_profile_and_conversation() {
        let capture = Capture {
            source: None,
            app_name: "dota2".into(),
            title: String::new(),
            source_width: 1,
            source_height: 1,
            frame: EncodedFrame {
                width: 1,
                height: 1,
                jpeg: vec![1],
            },
        };
        let mut game = GameProfile::for_window("dota2", "");
        game.notes = "No spoilers".into();
        game.dota = Some(DotaProfile {
            role: Some(DotaRole::HardSupport),
            hero: "Crystal Maiden".into(),
            play_style: Some(DotaPlayStyle::Cautious),
        });
        let mut chat = Conversation::about(&capture, Some(&game));
        let original = chat.system.clone();
        chat.apply_language(AnswerLanguage::Auto);
        assert_eq!(chat.system, original);
        chat.apply_language(AnswerLanguage::Turkish);
        assert!(chat.system.contains("Answer in Turkish"));
        chat.push(Role::User, "Where?");
        chat.refresh_game(&capture, Some(&game), HintLevel::Full);
        chat.apply_language(AnswerLanguage::English);
        assert!(chat.system.contains("Answer in English"));
        assert!(!chat.system.contains("Answer in Turkish"));
        assert!(chat.system.contains("No spoilers"));
        assert!(
            chat.system
                .contains("Preferred role: Hard support (position 5)")
        );
        assert!(chat.system.contains("Preferred hero: Crystal Maiden"));
        assert!(chat.system.contains("Preferred play style: Cautious"));
        assert_eq!(chat.turns.len(), 1);
    }

    #[test]
    fn lower_hint_levels_hold_the_solution_back() {
        let mut game = GameProfile::for_window("dota2", "");
        game.notes = "No spoilers".into();
        let prompt = |level| system_prompt("dota2", "", Some(&game), level);

        let full = prompt(HintLevel::Full);
        assert!(full.contains("**Now**"));
        assert!(full.contains("lead with the answer"));
        assert!(!full.contains("not the solution"));
        assert!(!full.contains("not the full solution"));

        for (level, limit) in [
            (HintLevel::Hint, "a hint, not the solution"),
            (HintLevel::Guide, "guidance, not the full solution"),
        ] {
            let prompt = prompt(level);
            assert!(prompt.contains(limit));
            assert!(!prompt.contains("**Now**"), "a plan gives every step away");
            assert!(!prompt.contains("lead with the answer"));
            assert!(prompt.contains("direct answer"));
            assert!(prompt.contains("Dota 2 coaching"));
            assert!(prompt.contains("No spoilers"));
        }
    }

    #[test]
    fn a_reminder_goes_out_with_the_question_but_stays_out_of_the_chat() {
        let capture = Capture {
            source: None,
            app_name: "Game".into(),
            title: String::new(),
            source_width: 1,
            source_height: 1,
            frame: EncodedFrame {
                width: 1,
                height: 1,
                jpeg: vec![1],
            },
        };
        let mut chat = Conversation::about(&capture, None);
        chat.push(Role::User, "First?");
        chat.push(Role::Assistant, "Yes");
        chat.push(Role::User, "What is the code?");

        let request = chat.for_request(HintLevel::Hint, AnswerLanguage::Auto);
        assert_eq!(request.turns[..2], chat.turns[..2]);
        let question = &request.turns[2].text;
        assert!(question.starts_with("What is the code?\n\n(Cue's reminder:"));
        assert_eq!(chat.turns[2].text, "What is the code?");
        assert!(question.contains("language of the question above"));
        let turkish = chat.for_request(HintLevel::Guide, AnswerLanguage::Turkish);
        assert!(turkish.turns[2].text.contains("Answer in Turkish"));
        chat.turns[2].text = "Kasanın şifresi ne?".into();
        let turkish = chat.for_request(HintLevel::Guide, AnswerLanguage::Auto);
        assert!(turkish.turns[2].text.contains("Answer in Turkish"));
        let full = chat.for_request(HintLevel::Full, AnswerLanguage::Auto);
        assert_eq!(
            full.turns[2].text, "Kasanın şifresi ne?\n\n(Cue's reminder: Answer in Turkish.)",
            "the full solution has nothing to hold back"
        );
    }

    #[test]
    fn tells_turkish_answers_from_english_ones() {
        for text in [
            "340 altının var.",
            "Şimdi iksir iç, sonra gümüş kapıya dön.",
        ] {
            assert!(looks_turkish(text), "{text}");
        }
        for text in [
            "",
            "Drink a potion, then go back to the silver door.",
            "Talk to Işık at the north gate, then follow the river to the old mill.",
            "Trink zuerst den Trank für mehr Leben.",
        ] {
            assert!(!looks_turkish(text), "{text}");
        }
    }

    #[test]
    fn system_prompt_names_the_game_window() {
        let prompt = system_prompt("Hades II", "Hades II", None, HintLevel::Full);
        assert!(prompt.contains("\"Hades II\" (window title: \"Hades II\")"));
        assert!(prompt.contains("If you can tell which game this is"));
        assert!(
            system_prompt("", "", None, HintLevel::Full).contains("current frame of their game")
        );
    }

    #[test]
    fn system_prompt_carries_the_profile() {
        let mut game = GameProfile::for_window("java", "Minecraft 1.21");
        game.name = "Minecraft".into();
        let prompt = system_prompt("java", "Minecraft 1.21", Some(&game), HintLevel::Full);
        assert!(prompt.contains("They are playing Minecraft."));
        assert!(!prompt.contains("player_notes"), "no notes, no notes block");

        game.notes = "Hardcore world. No spoilers past the Nether.".into();
        let prompt = system_prompt("java", "Minecraft 1.21", Some(&game), HintLevel::Full);
        assert!(prompt.contains(
            "<player_notes>\nHardcore world. No spoilers past the Nether.\n</player_notes>"
        ));
    }
}
