//! EVREN's authenticated model catalog and OpenAI-compatible Chat Completions.
use std::{sync::LazyLock, time::Duration};

use serde_json::Value;

use super::{ChatCompletions, Completion, OnEvent, Options, Provider, ProviderError, Search, http};
use crate::{Conversation, ModelInfo};

const ENDPOINT: &str = "https://evren-llmapi.ssyz.org.tr/v1";

// Cue constructs a provider per question. Reuse connections, but keep authorization
// on each request and check the account's current vision models before every upload.
static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    http::agent_config()
        .max_redirects(0)
        .timeout_recv_response(Some(Duration::from_secs(120)))
        .build()
        .into()
});

pub(super) struct Evren {
    models_url: String,
    key: String,
    agent: ureq::Agent,
    chat: ChatCompletions,
}

struct VisionModel {
    id: String,
    tools: bool,
}

impl VisionModel {
    fn from_entry(entry: &Value) -> Option<Self> {
        let id = entry["id"].as_str()?.trim();
        let task = entry["task"].as_str()?;
        if id.is_empty()
            || id.chars().any(char::is_control)
            || !matches!(task, "chat" | "vision_chat")
        {
            return None;
        }
        // Explicit capability flags take precedence over older catalog hints.
        let caps = &entry["capabilities"];
        let vision = caps["vision"].as_bool().unwrap_or_else(|| {
            task == "vision_chat"
                || entry["modalities"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item == "image"))
        });
        if !vision || caps["max_images_per_request"].as_u64() == Some(0) {
            return None;
        }
        Some(Self {
            id: id.into(),
            tools: caps["tools"].as_bool() == Some(true),
        })
    }
}

impl Evren {
    pub(super) fn new(key: String, base_url: Option<&str>) -> Result<Self, ProviderError> {
        if key.trim().is_empty() {
            return Err(ProviderError::MissingKey);
        }
        if base_url.is_some_and(|url| url.trim().trim_end_matches('/') != ENDPOINT) {
            return Err(ProviderError::Configuration(format!(
                "EVREN requires {ENDPOINT}"
            )));
        }
        Ok(Self::at(ENDPOINT, key))
    }

    fn at(endpoint: &str, key: String) -> Self {
        let agent = AGENT.clone();
        let chat = ChatCompletions::with_agent(
            format!("{endpoint}/chat/completions"),
            key.clone(),
            agent.clone(),
        )
        .with_provider_budget();
        Self {
            models_url: format!("{endpoint}/models"),
            key,
            agent,
            chat,
        }
    }

    fn catalog(&self) -> Result<Vec<VisionModel>, ProviderError> {
        let response = http::get_json(
            self.agent
                .get(&self.models_url)
                .header("authorization", &format!("Bearer {}", self.key))
                .config()
                .timeout_per_call(Some(Duration::from_secs(15)))
                .build(),
        )?;
        let data = response["data"]
            .as_array()
            .ok_or_else(|| ProviderError::Protocol("EVREN model list without data".into()))?;
        let mut models: Vec<_> = data.iter().filter_map(VisionModel::from_entry).collect();
        models.sort_by(|a, b| a.id.cmp(&b.id));
        models.dedup_by(|a, b| a.id == b.id);
        Ok(models)
    }
}

impl Provider for Evren {
    fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        Ok(self
            .catalog()?
            .into_iter()
            .map(|model| ModelInfo {
                id: model.id,
                display_name: None,
                vision: Some(true),
            })
            .collect())
    }

    fn stream(
        &self,
        model: &str,
        mut options: Options<'_>,
        conversation: &Conversation,
        on_event: &mut OnEvent<'_>,
    ) -> Result<Completion, ProviderError> {
        // Saved picks can outlive the account's access or the model's vision support.
        let selected = self
            .catalog()?
            .into_iter()
            .find(|item| item.id == model)
            .ok_or_else(|| {
                ProviderError::Configuration(
                    "Refresh EVREN and choose an available vision chat model.".into(),
                )
            })?;
        if !selected.tools {
            options.search = Search::Off;
        }
        self.chat.stream(model, options, conversation, on_event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::mock::{FakeSearch, MockServer, Reply};
    use crate::providers::{Event, StopReason};
    use crate::{EncodedFrame, Role};
    use std::ops::ControlFlow;

    const LIST: &str = r#"{"data":[
        {"id":"qwen3-vl-30b","task":"vision_chat","modalities":["text","image"]},
        {"id":"multimodal","task":"chat","capabilities":{"vision":true,"tools":true}},
        {"id":"image-chat","task":"chat","modalities":["image","text"],"capabilities":null},
        {"id":"image-chat","task":"chat","modalities":["image","text"]},
        {"id":"unsupported","task":"vision_chat","capabilities":{"vision":false}},
        {"id":"disabled","task":"chat","capabilities":{"vision":true,"max_images_per_request":0}},
        {"id":"auto","task":"chat","modalities":["text"]},
        {"id":"ocr","task":"ocr","capabilities":{"vision":true}},
        {"id":"embed","task":"embedding","modalities":["image"]},
        {"id":"","task":"vision_chat"}
    ]}"#;

    fn client(server: &MockServer) -> Evren {
        Evren::at(&format!("{}/v1", server.url), "test-key".into())
    }

    fn conversation() -> Conversation {
        let mut chat = Conversation {
            id: "test".into(),
            system: "Test".into(),
            image_turn: 0,
            turns: Vec::new(),
            image: Some(EncodedFrame {
                width: 1,
                height: 1,
                jpeg: vec![255, 216],
            }),
        };
        chat.push(Role::User, "Where?");
        chat
    }

    #[test]
    fn requires_a_key_and_the_official_endpoint() {
        assert!(matches!(
            Evren::new(String::new(), None),
            Err(ProviderError::MissingKey)
        ));
        assert!(Evren::new("test".into(), Some("https://example.org/v1")).is_err());
        assert_eq!(
            Evren::new("test".into(), None).unwrap().models_url,
            "https://evren-llmapi.ssyz.org.tr/v1/models"
        );
    }

    #[test]
    fn lists_only_image_capable_chat_models_for_this_key() {
        let server = MockServer::start(vec![Reply::json(200, LIST)]);
        let models = client(&server).list_models().unwrap();
        assert_eq!(
            models.iter().map(|m| &*m.id).collect::<Vec<_>>(),
            ["image-chat", "multimodal", "qwen3-vl-30b"]
        );
        assert!(models.iter().all(|m| m.vision == Some(true)));
        let requests = server.requests();
        assert_eq!(requests[0].path, "/v1/models");
        assert_eq!(requests[0].header("authorization"), Some("Bearer test-key"));
    }

    #[test]
    fn shared_transport_keeps_credentials_and_model_access_separate() {
        let server = MockServer::start(vec![
            Reply::json(200, LIST),
            Reply::json(200, r#"{"data":[]}"#),
        ]);
        assert!(!client(&server).list_models().unwrap().is_empty());
        let other = Evren::at(&format!("{}/v1", server.url), "other-key".into());
        assert!(other.list_models().unwrap().is_empty());
        let requests = server.requests();
        assert_eq!(requests[0].header("authorization"), Some("Bearer test-key"));
        assert_eq!(
            requests[1].header("authorization"),
            Some("Bearer other-key")
        );
    }

    #[test]
    fn stale_picks_and_catalog_errors_never_send_a_frame() {
        for reply in [
            Reply::json(200, LIST),
            Reply::json(403, r#"{"error":{"code":"terms_not_accepted"}}"#),
            Reply::json(200, "{}"),
        ] {
            let server = MockServer::start(vec![reply]);
            let result = client(&server).stream(
                "unsupported",
                Options::default(),
                &conversation(),
                &mut |_| ControlFlow::Continue(()),
            );
            assert!(result.is_err());
            let requests = server.requests();
            assert_eq!(requests.len(), 1);
            assert!(requests[0].body.is_empty());
        }
    }

    #[test]
    fn streams_images_and_usage_and_only_offers_supported_tools() {
        for (model, tools) in [("qwen3-vl-30b", false), ("multimodal", true)] {
            let server = MockServer::start(vec![
                Reply::json(200, LIST),
                Reply::new(
                    200,
                    "text/event-stream",
                    concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Left\"},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":3}}\n\n",
                        "data: [DONE]\n\n"
                    ),
                ),
            ]);
            let search = FakeSearch::new("");
            let options = Options {
                search: Search::Tool(&search),
                ..Default::default()
            };
            let mut answer = String::new();
            let result = client(&server)
                .stream(model, options, &conversation(), &mut |event| {
                    if let Event::Text(piece) = event {
                        answer.push_str(piece);
                    }
                    ControlFlow::Continue(())
                })
                .unwrap();
            assert_eq!(result.stop, StopReason::EndTurn);
            assert_eq!(answer, "Left");
            assert_eq!(result.usage.input_tokens, 12);
            assert_eq!(result.usage.output_tokens, 3);
            let requests = server.requests();
            assert_eq!(requests[1].path, "/v1/chat/completions");
            assert_eq!(requests[1].header("authorization"), Some("Bearer test-key"));
            let body: Value = serde_json::from_str(&requests[1].body).unwrap();
            assert_eq!(body["model"], model);
            assert_eq!(body["stream"], true);
            assert_eq!(body.get("tools").is_some(), tools);
            assert!(body.get("max_tokens").is_none());
            assert_eq!(
                body["messages"][1]["content"][0]["image_url"]["url"],
                "data:image/jpeg;base64,/9g="
            );
        }
    }
}
