//! Game profiles and their matches to captured windows.

use serde::{Deserialize, Serialize};

use crate::config::{HintLevel, Language, OverlaySettings};
use crate::provider::ModelRef;
use crate::recommend::Tier;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameProfile {
    pub id: String,
    pub name: String,
    /// The app (process) name the game runs as, compared without regard to case.
    pub app: String,
    /// Narrows the match for games that run under a shared app name, like Java or an
    /// emulator, by looking for this text in the window title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_contains: Option<String>,
    /// Passed to the model with every question about this game.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// Overrides how much answers about this game give away.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint_level: Option<HintLevel>,
    /// Optional player preferences for Dota 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dota: Option<DotaProfile>,
    /// Overrides the global fast model for this game.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_model: Option<ModelRef>,
    /// Overrides the global deep model for this game.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deep_model: Option<ModelRef>,
    /// Questions offered in the overlay. An empty list uses the built-in suggestions.
    #[serde(
        default,
        deserialize_with = "deserialize_questions",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub questions: Vec<String>,
    /// Overrides the global theme, text size and background opacity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay: Option<OverlaySettings>,
}

impl GameProfile {
    pub const MAX_QUESTIONS: usize = 3;
    pub const MAX_QUESTION_LENGTH: usize = 120;

    /// A new, empty profile for the captured window.
    pub fn for_window(app_name: &str, title: &str) -> Self {
        let name = if app_name.is_empty() { title } else { app_name };
        Self {
            id: crate::unique_id("game"),
            name: name.to_owned(),
            app: app_name.to_owned(),
            title_contains: None,
            notes: String::new(),
            hint_level: None,
            dota: None,
            fast_model: None,
            deep_model: None,
            questions: Vec::new(),
            overlay: None,
        }
    }

    pub fn matches(&self, app_name: &str, title: &str) -> bool {
        let title_matches = match self.title_contains.as_deref().map(str::trim) {
            Some(needle) if !needle.is_empty() => {
                title.to_lowercase().contains(&needle.to_lowercase())
            }
            _ => true,
        };
        let app_matches = self.app.eq_ignore_ascii_case(app_name.trim())
            || (is_dota_app(&self.app) && is_dota_app(app_name));
        !self.app.is_empty() && app_matches && title_matches
    }

    fn is_narrowed(&self) -> bool {
        self.title_contains
            .as_deref()
            .is_some_and(|needle| !needle.trim().is_empty())
    }

    pub fn model_for(&self, tier: Tier) -> Option<&ModelRef> {
        match tier {
            Tier::Fast => self.fast_model.as_ref(),
            Tier::Deep => self.deep_model.as_ref(),
        }
    }

    pub fn dota_profile(&self) -> Option<&DotaProfile> {
        self.dota
            .as_ref()
            .filter(|profile| is_dota_app(&self.app) && !profile.is_empty())
    }
}

pub fn is_dota_app(app: &str) -> bool {
    let app = app.trim();
    ["dota2", "dota2.exe", "Dota 2"]
        .iter()
        .any(|name| app.eq_ignore_ascii_case(name))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DotaProfile {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<DotaRole>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hero: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play_style: Option<DotaPlayStyle>,
}

impl DotaProfile {
    pub fn is_empty(&self) -> bool {
        self.role.is_none() && self.hero.trim().is_empty() && self.play_style.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DotaRole {
    Carry,
    Mid,
    Offlane,
    SoftSupport,
    HardSupport,
}

impl DotaRole {
    pub const ALL: [Self; 5] = [
        Self::Carry,
        Self::Mid,
        Self::Offlane,
        Self::SoftSupport,
        Self::HardSupport,
    ];

    pub fn label(self, language: Language) -> &'static str {
        match (self, language) {
            (Self::Carry, Language::English) => "Carry (position 1)",
            (Self::Carry, Language::Turkish) => "Taşıyıcı (pozisyon 1)",
            (Self::Mid, Language::English) => "Mid (position 2)",
            (Self::Mid, Language::Turkish) => "Orta koridor (pozisyon 2)",
            (Self::Offlane, Language::English) => "Offlane (position 3)",
            (Self::Offlane, Language::Turkish) => "Zor koridor (pozisyon 3)",
            (Self::SoftSupport, Language::English) => "Soft support (position 4)",
            (Self::SoftSupport, Language::Turkish) => "Gezici destek (pozisyon 4)",
            (Self::HardSupport, Language::English) => "Hard support (position 5)",
            (Self::HardSupport, Language::Turkish) => "Ana destek (pozisyon 5)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DotaPlayStyle {
    Cautious,
    Balanced,
    Aggressive,
}

impl DotaPlayStyle {
    pub const ALL: [Self; 3] = [Self::Cautious, Self::Balanced, Self::Aggressive];

    pub fn label(self, language: Language) -> &'static str {
        match (self, language) {
            (Self::Cautious, Language::English) => "Cautious",
            (Self::Cautious, Language::Turkish) => "Temkinli",
            (Self::Balanced, Language::English) => "Balanced",
            (Self::Balanced, Language::Turkish) => "Dengeli",
            (Self::Aggressive, Language::English) => "Aggressive",
            (Self::Aggressive, Language::Turkish) => "Agresif",
        }
    }
}

/// Explicit, editable prompts for the Dota 2 toolbar. The first is role-specific.
pub fn dota_tactics(
    profile: Option<&DotaProfile>,
    language: Language,
) -> [(&'static str, &'static str); 7] {
    let local = |en, tr| {
        if language == Language::Turkish {
            tr
        } else {
            en
        }
    };
    let role = match profile.and_then(|p| p.role) {
        Some(DotaRole::Carry) => (
            "Farm",
            local(
                "Which farm route is safe, and when should I join the team?",
                "Hangi farm rotası güvenli, ne zaman takıma katılayım?",
            ),
        ),
        Some(DotaRole::Mid) => (
            local("Rotation", "Rotasyon"),
            local(
                "Can I leave mid for a rotation? Which lane and when?",
                "Orta koridordan ayrılabilir miyim? Hangi koridora ne zaman gideyim?",
            ),
        ),
        Some(DotaRole::Offlane) => (
            local("Pressure", "Baskı"),
            local(
                "How far can I pressure this lane and what is my escape route?",
                "Bu koridorda nereye kadar baskı kurayım, kaçış rotam ne olsun?",
            ),
        ),
        Some(DotaRole::SoftSupport) => (
            local("Roam", "Baskın"),
            local(
                "Which lane can I gank and who should set up the play?",
                "Hangi koridora baskın yapabilirim, hamleyi kim başlatmalı?",
            ),
        ),
        Some(DotaRole::HardSupport) => (
            local("Wards", "Totem"),
            local(
                "Where can I ward safely and which approach would it cover?",
                "Güvenle nereye totem koyabilirim, hangi geçidi görürüz?",
            ),
        ),
        None => (
            local("Position", "Konum"),
            local(
                "Given what you can see, where should I stand and why?",
                "Ekrandaki duruma göre nerede durmalıyım, neden?",
            ),
        ),
    };
    [
        role,
        (
            local("Lane", "Koridor"),
            local(
                "Should I push, hold the wave or retreat in this lane? What should I watch for?",
                "Bu koridorda dalgayı itmeli, tutmalı veya geri mi çekilmeliyim? Neye dikkat edeyim?",
            ),
        ),
        (
            local("Items", "Eşya"),
            local(
                "Given my inventory and the visible threats, what should I buy next and why?",
                "Envanterime ve görünen tehditlere göre sırada hangi eşyayı neden almalıyım?",
            ),
        ),
        (
            local("Fight", "Savaş"),
            local(
                "Where should I position for the next fight, who is my priority and when should I disengage?",
                "Takım savaşında nerede durayım, önceliğim kim olsun ve ne zaman geri çekileyim?",
            ),
        ),
        (
            local("Map", "Harita"),
            local(
                "Based on the minimap and our vision, which route is safest and where is the risk?",
                "Mini haritaya ve görüşümüze göre en güvenli rota hangisi, neresi riskli?",
            ),
        ),
        (
            local("Objective", "Hedef"),
            local(
                "Should we take a tower, contest Roshan or reset? Which visible cue supports that call?",
                "Kuleye mi gidelim, Roshan’a mı oynayalım, yoksa geri mi çekilelim? Ekranda hangi ipucu bunu destekliyor?",
            ),
        ),
        (
            local("Results", "Maç sonu"),
            local(
                "Who won, what was the score and how long did the match last? Which visible stat suggests one thing to improve next match?",
                "Kim kazandı, skor ve süre neydi? Görünen bir istatistiğe dayanarak gelecek maç için tek bir öneri verebilir misin?",
            ),
        ),
    ]
}

/// Localized defaults. The last suggestion is tailored to the player's preferred role.
pub fn dota_questions(
    profile: Option<&DotaProfile>,
    language: Language,
) -> [&'static str; GameProfile::MAX_QUESTIONS] {
    let role_question = match profile.and_then(|profile| profile.role) {
        Some(DotaRole::Carry) => (
            "Where can I farm safely right now?",
            "Şu anda nerede güvenle farm yapabilirim?",
        ),
        Some(DotaRole::Mid) => (
            "Should I rotate or stay mid?",
            "Başka bir koridora gitmeli miyim, ortada mı kalmalıyım?",
        ),
        Some(DotaRole::Offlane) => (
            "Where should I pressure the enemy?",
            "Rakibe nerede baskı kurmalıyım?",
        ),
        Some(DotaRole::SoftSupport) => (
            "Which lane should I help next?",
            "Sırada hangi koridora yardıma gitmeliyim?",
        ),
        Some(DotaRole::HardSupport) => (
            "Where should I ward next?",
            "Sırada nereye totem koymalıyım?",
        ),
        None => (
            "What should I watch for in the next fight?",
            "Bir sonraki savaşta nelere dikkat etmeliyim?",
        ),
    };
    [
        (
            "Which item should I buy next?",
            "Sırada hangi eşyayı almalıyım?",
        ),
        (
            "Which objective should we play for?",
            "Hangi hedefe odaklanmalıyız?",
        ),
        role_question,
    ]
    .map(|(english, turkish)| match language {
        Language::English => english,
        Language::Turkish => turkish,
    })
}

fn deserialize_questions<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Vec::<String>::deserialize(deserializer)?
        .iter()
        .map(|question| question.trim())
        .filter(|question| !question.is_empty())
        .take(GameProfile::MAX_QUESTIONS)
        .map(|question| {
            question
                .chars()
                .take(GameProfile::MAX_QUESTION_LENGTH)
                .collect()
        })
        .collect())
}

/// The best profile for a window. A profile that also matches the title beats one that
/// only matches the app, so one Java profile can't shadow a Minecraft one.
pub fn find_profile<'a>(
    profiles: &'a [GameProfile],
    app_name: &str,
    title: &str,
) -> Option<&'a GameProfile> {
    profiles
        .iter()
        .filter(|profile| profile.matches(app_name, title))
        .max_by_key(|profile| profile.is_narrowed())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(name: &str, app: &str, title_contains: Option<&str>) -> GameProfile {
        GameProfile {
            title_contains: title_contains.map(str::to_owned),
            name: name.to_owned(),
            ..GameProfile::for_window(app, "")
        }
    }

    #[test]
    fn matches_the_app_without_regard_to_case() {
        let profiles = [profile("Hades II", "Hades II", None)];
        assert_eq!(
            find_profile(&profiles, "hades ii", "Hades II").map(|p| p.name.as_str()),
            Some("Hades II")
        );
        assert!(find_profile(&profiles, "Hades", "Hades II").is_none());
    }

    #[test]
    fn prefers_the_profile_that_also_matches_the_title() {
        let profiles = [
            profile("Any Java app", "java", None),
            profile("Minecraft", "java", Some("minecraft")),
        ];
        let name = |title| find_profile(&profiles, "java", title).map(|p| p.name.as_str());
        assert_eq!(name("Minecraft 1.21.4"), Some("Minecraft"));
        assert_eq!(name("Some Tool"), Some("Any Java app"));
    }

    #[test]
    fn a_blank_title_filter_matches_any_title() {
        let profiles = [profile("Game", "game", Some("  "))];
        assert!(find_profile(&profiles, "game", "whatever").is_some());
    }

    #[test]
    fn new_profiles_are_named_after_the_app() {
        let game = GameProfile::for_window("Hollow Knight", "Hollow Knight");
        assert_eq!(
            (game.name.as_str(), game.app.as_str()),
            ("Hollow Knight", "Hollow Knight")
        );
        assert_eq!(GameProfile::for_window("", "Untitled").name, "Untitled");
        assert_ne!(game.id, GameProfile::for_window("Hollow Knight", "").id);
    }

    #[test]
    fn older_profiles_use_default_questions_appearance_and_dota_preferences() {
        let profile: GameProfile =
            toml::from_str("id = \"old\"\nname = \"Dota 2\"\napp = \"dota2\"").unwrap();
        assert!(profile.questions.is_empty());
        assert!(profile.overlay.is_none());
        assert!(profile.dota_profile().is_none());
    }

    #[test]
    fn game_preferences_round_trip() {
        let profile = GameProfile {
            questions: vec![
                "Şimdi ne almalıyım?".into(),
                "Which objective is next?".into(),
            ],
            hint_level: Some(HintLevel::Hint),
            overlay: Some(OverlaySettings {
                theme: "forest".into(),
                opacity: 0.45,
                text_size: crate::config::TextSize::Large,
                ..OverlaySettings::default()
            }),
            dota: Some(DotaProfile {
                hero: "Crystal Maiden".into(),
                role: Some(DotaRole::HardSupport),
                play_style: Some(DotaPlayStyle::Cautious),
            }),
            ..GameProfile::for_window("dota2", "Dota 2")
        };
        let saved = toml::to_string(&profile).unwrap();
        assert_eq!(toml::from_str::<GameProfile>(&saved).unwrap(), profile);
    }

    #[test]
    fn dota_aliases_still_respect_window_title_restrictions() {
        let mut game = GameProfile::for_window("dota2.exe", "Dota 2");
        assert!(game.matches("Dota 2", "Menu"));
        assert!(game.matches("DOTA2", "Menu"));
        assert!(!game.matches("Dota Underlords", "Dota 2"));
        game.title_contains = Some("Replay".into());
        assert!(!game.matches("Dota 2", "Menu"));
        assert!(game.matches("dota2", "Replay"));
    }

    #[test]
    fn tactical_topics_follow_the_role_and_interface_language() {
        for (role, name) in DotaRole::ALL
            .into_iter()
            .zip(["Farm", "Rotasyon", "Baskı", "Baskın", "Totem"])
        {
            let profile = DotaProfile {
                role: Some(role),
                ..Default::default()
            };
            let topics = dota_tactics(Some(&profile), Language::Turkish);
            assert_eq!(topics[0].0, name);
            assert!(topics.iter().all(|(_, q)| q.ends_with('?')));
            assert_ne!(
                topics[0].1,
                dota_tactics(Some(&profile), Language::English)[0].1
            );
            assert_eq!(topics[3].0, "Savaş");
            assert_eq!(topics[6].0, "Maç sonu");
            assert_eq!(dota_tactics(None, Language::English)[6].0, "Results");
        }
        assert_eq!(dota_tactics(None, Language::English)[0].0, "Position");
    }

    #[test]
    fn dota_suggestions_include_a_localized_question_for_the_preferred_role() {
        let mut profile = GameProfile::for_window(" DOTA2.exe ", "Dota 2");
        profile.dota = Some(DotaProfile {
            role: Some(DotaRole::Carry),
            ..DotaProfile::default()
        });
        assert_eq!(
            dota_questions(profile.dota_profile(), Language::Turkish)[2],
            "Şu anda nerede güvenle farm yapabilirim?"
        );
        profile.app = "Dota Underlords".into();
        assert!(profile.dota_profile().is_none());
    }

    #[test]
    fn limits_questions_loaded_from_config() {
        let long_question = "ş".repeat(GameProfile::MAX_QUESTION_LENGTH + 1);
        let saved = format!(
            r#"
id = "custom"
name = "Game"
app = "game"
questions = ["  First?  ", "   ", "Second?", "{long_question}", "Fourth?"]
"#
        );
        let profile: GameProfile = toml::from_str(&saved).unwrap();
        assert_eq!(
            profile.questions,
            [
                "First?".to_owned(),
                "Second?".to_owned(),
                "ş".repeat(GameProfile::MAX_QUESTION_LENGTH),
            ]
        );
    }
}
