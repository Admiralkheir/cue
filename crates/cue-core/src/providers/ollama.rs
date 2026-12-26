//! Ollama's native API for installed vision models.

use std::io::{BufRead, BufReader};
use std::time::Duration;

use serde_json::{Value, json};

use super::http::{self, error_message};
use super::{Completion, Event, OnEvent, Options, Provider, ProviderError, StopReason, Usage};
use crate::conversation::{Conversation, Role};
use crate::provider::ModelInfo;

const LOCAL_ENDPOINT: &str = "http://127.0.0.1:11434";

/// Ollama's own default is 4k on most graphics cards, which a screenshot and the answer
/// budget fill by themselves. Past the limit it drops the oldest messages first, and the
/// screenshot goes with them. Ollama lowers this to what the model supports. It's the same
/// for both tiers because a different size makes Ollama load the model again.
const CONTEXT_TOKENS: u32 = 16_384;
/// Leaves at least half of the context for the screenshot and the conversation.
const MAX_ANSWER_TOKENS: u32 = CONTEXT_TOKENS / 2;

pub(super) struct Ollama {
    endpoint: String,
    agent: ureq::Agent,
}

impl Ollama {
    pub(super) fn new(endpoint: Option<&str>) -> Result<Self, ProviderError> {
        if endpoint.is_some_and(|url| url.trim().trim_end_matches('/') != LOCAL_ENDPOINT) {
            return Err(ProviderError::Configuration(format!(
                "Ollama requires the local endpoint {LOCAL_ENDPOINT}"
            )));
        }
        Ok(Self::loopback(LOCAL_ENDPOINT))
    }

    fn loopback(endpoint: &str) -> Self {
        let agent = http::agent_config()
            .proxy(None)
            .max_redirects(0)
            .timeout_recv_response(Some(Duration::from_secs(120)))
            .build()
            .into();
        Self {
            endpoint: endpoint.to_owned(),
            agent,
        }
    }

    fn installed_tags(&self) -> Result<Vec<String>, ProviderError> {
        let reply = http::get_json(
            self.agent
                .get(format!("{}/api/tags", self.endpoint))
                .config()
                .timeout_per_call(Some(Duration::from_secs(15)))
                .build(),
        )?;
        let tags = match reply.get("models") {
            Some(Value::Array(tags)) => tags.as_slice(),
            Some(Value::Null) => &[],
            _ => return Err(ProviderError::Protocol("missing Ollama model list".into())),
        };
        let mut installed: Vec<String> = tags
            .iter()
            .filter(|tag| !remote_model(tag))
            .filter_map(|tag| {
                tag["model"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .or_else(|| tag["name"].as_str())
            })
            .filter(|id| local_model_name(id))
            .map(str::to_owned)
            .collect();
        installed.sort_unstable();
        installed.dedup();
        Ok(installed)
    }

    fn has_local_vision(&self, model: &str) -> Result<bool, ProviderError> {
        let request = self
            .agent
            .post(format!("{}/api/show", self.endpoint))
            .config()
            .timeout_per_call(Some(Duration::from_secs(15)))
            .build();
        let reply = match http::send_json(request, &json!({ "model": model })) {
            Ok(mut body) => body.read_to_string().map_err(http::network)?,
            // A tag might have been deleted since the list was returned.
            Err(ProviderError::Http { status: 404, .. }) => return Ok(false),
            Err(error) => return Err(error),
        };
        let details: Value = serde_json::from_str(&reply)
            .map_err(|error| ProviderError::Protocol(error.to_string()))?;
        if let Some(error) = error_message(&details) {
            return Err(ProviderError::Api(error));
        }
        Ok(!remote_model(&details)
            && details["capabilities"]
                .as_array()
                .is_some_and(|capabilities| capabilities.iter().any(|value| value == "vision")))
    }
}

impl Provider for Ollama {
    fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        let mut models = Vec::new();
        for id in self.installed_tags()? {
            if self.has_local_vision(&id)? {
                models.push(ModelInfo {
                    id,
                    display_name: None,
                    vision: Some(true),
                });
            }
        }
        Ok(models)
    }

    fn stream(
        &self,
        model: &str,
        options: Options<'_>,
        conversation: &Conversation,
        on_event: &mut OnEvent<'_>,
    ) -> Result<Completion, ProviderError> {
        let unavailable = || {
            ProviderError::Configuration(
                "Choose an installed Ollama model with vision support".into(),
            )
        };
        if !local_model_name(model) {
            return Err(unavailable());
        }
        let model = self
            .installed_tags()?
            .into_iter()
            .find(|tag| without_latest(tag) == without_latest(model))
            .ok_or_else(unavailable)?;
        // Validate again at send time. An installed tag can be updated after discovery.
        if !self.has_local_vision(&model)? {
            return Err(unavailable());
        }

        let mut messages = vec![json!({ "role": "system", "content": conversation.system })];
        for (turn, image) in conversation.turns_with_image() {
            let role = match turn.role {
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            let mut message = json!({ "role": role, "content": turn.text });
            if let Some(image) = image {
                message["images"] = json!([http::base64(image)]);
            }
            messages.push(message);
        }
        let body = json!({
            "model": model,
            "stream": true,
            "options": {
                "num_ctx": CONTEXT_TOKENS,
                "num_predict": super::max_tokens(options.effort).min(MAX_ANSWER_TOKENS),
            },
            "messages": messages,
        });
        let request = self.agent.post(format!("{}/api/chat", self.endpoint));
        let mut response = http::send_json(request, &body)?;
        read_stream(BufReader::new(response.as_reader()), on_event)
    }
}

fn remote_model(model: &Value) -> bool {
    ["remote_host", "remote_model"].into_iter().any(|field| {
        model
            .get(field)
            .is_some_and(|value| !value.is_null() && value.as_str() != Some(""))
    })
}

fn local_model_name(model: &str) -> bool {
    if model.is_empty() || model.contains(char::is_whitespace) || model.contains("://") {
        return false;
    }
    let name = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    let name = without_latest(&name);
    !name.is_empty()
        && !name.ends_with(":local")
        && !name.ends_with(":cloud")
        && !name.ends_with("-cloud")
}

fn without_latest(model: &str) -> &str {
    model.strip_suffix(":latest").unwrap_or(model)
}

fn read_stream(
    reader: impl BufRead,
    on_event: &mut OnEvent<'_>,
) -> Result<Completion, ProviderError> {
    let mut usage = Usage::default();
    for line in reader.lines() {
        let line = line.map_err(|error| ProviderError::Network(error.to_string()))?;
        if line.trim().is_empty() {
            continue;
        }
        let chunk: Value = serde_json::from_str(&line)
            .map_err(|error| ProviderError::Protocol(error.to_string()))?;
        if chunk.get("error").is_some() {
            return Err(ProviderError::Api(
                error_message(&chunk).unwrap_or_else(|| "unknown Ollama error".into()),
            ));
        }
        if let Some(input_tokens) = chunk["prompt_eval_count"].as_u64() {
            usage.input_tokens = input_tokens;
        }
        if let Some(output_tokens) = chunk["eval_count"].as_u64() {
            usage.output_tokens = output_tokens;
        }
        if let Some(text) = chunk["message"]["content"]
            .as_str()
            .filter(|text| !text.is_empty())
            && on_event(Event::Text(text)).is_break()
        {
            return Ok(Completion {
                stop: StopReason::Cancelled,
                usage,
            });
        }
        if chunk["done"].as_bool() == Some(true) {
            let stop = match chunk["done_reason"].as_str() {
                Some("length") => StopReason::MaxTokens,
                None | Some("" | "stop") => StopReason::EndTurn,
                Some(reason) => StopReason::Other(reason.into()),
            };
            return Ok(Completion { stop, usage });
        }
    }
    Err(ProviderError::Protocol(
        "Ollama stream ended before completion".into(),
    ))
}

#[cfg(test)]
mod tests {
    use std::ops::ControlFlow;

    use super::*;
    use crate::capture::EncodedFrame;
    use crate::provider::{ProviderAccount, ProviderKind};
    use crate::providers::mock::{FakeSearch, MockServer, Reply};
    use crate::providers::{Search, connect};

    const TAGS: &str = r#"{"models":[{"model":"vision:latest"}]}"#;
    const VISION: &str = r#"{"capabilities":["completion","vision"]}"#;

    #[test]
    fn connects_without_a_key_and_requires_the_local_endpoint() {
        let mut account = ProviderAccount {
            id: "local".into(),
            kind: ProviderKind::Ollama,
            label: None,
            base_url: None,
        };
        assert!(connect(&account, None).is_ok());
        account.base_url = Some(format!("{LOCAL_ENDPOINT}/"));
        assert!(connect(&account, None).is_ok());
        account.base_url = Some("http://example.com:11434".into());
        assert!(matches!(
            connect(&account, None),
            Err(ProviderError::Configuration(_))
        ));
    }

    #[test]
    fn lists_only_confirmed_local_vision_models() {
        let server = MockServer::start(vec![
            Reply::json(
                200,
                r#"{"models":[
                    {"name":"vision:latest"},
                    {"model":"text:latest"},
                    {"model":"alias:latest"},
                    {"model":"hidden:latest","remote_model":"upstream"},
                    {"model":"other:20b-cloud"}
                ]}"#,
            ),
            Reply::json(
                200,
                r#"{"capabilities":["vision"],"remote_host":"https://ollama.com"}"#,
            ),
            Reply::json(200, r#"{"capabilities":["completion"]}"#),
            Reply::json(200, VISION),
        ]);
        let models = Ollama::loopback(&server.url).list_models().unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "vision:latest");
        assert_eq!(models[0].vision, Some(true));
        let requests = server.requests();
        assert_eq!(requests[0].path, "/api/tags");
        assert_eq!(requests.len(), 4);
        for request in &requests[1..] {
            assert_eq!(request.path, "/api/show");
            assert!(request.header("authorization").is_none());
        }
    }

    fn conversation() -> Conversation {
        let mut conversation = Conversation {
            id: "id".into(),
            system: "System prompt".into(),
            image: Some(EncodedFrame {
                width: 1,
                height: 1,
                jpeg: vec![1, 2, 3],
            }),
            image_turn: 2,
            turns: Vec::new(),
        };
        conversation.push(Role::User, "First question");
        conversation.push(Role::Assistant, "First answer");
        conversation.push(Role::User, "Next question");
        conversation
    }

    #[test]
    fn sends_one_image_and_streams_content_and_usage() {
        let server = MockServer::start(vec![
            Reply::json(200, TAGS),
            Reply::json(200, VISION),
            Reply::new(
                200,
                "application/x-ndjson",
                concat!(
                    "{\"message\":{\"thinking\":\"private\"},\"done\":false}\n",
                    "{\"message\":{\"content\":\"Look\"},\"done\":false}\r\n\n",
                    "{\"message\":{\"content\":\" up\"},\"done\":true,\"done_reason\":\"length\",",
                    "\"prompt_eval_count\":42,\"eval_count\":7}"
                ),
            ),
        ]);
        let search = FakeSearch::new("unused");
        let options = Options {
            search: Search::Tool(&search),
            ..Options::default()
        };
        let mut words = Vec::new();
        let completion = Ollama::loopback(&server.url)
            .stream("vision", options, &conversation(), &mut |event| {
                if let Event::Text(word) = event {
                    words.push(word.to_owned());
                }
                ControlFlow::Continue(())
            })
            .unwrap();
        assert_eq!(words, ["Look", " up"]);
        assert_eq!(completion.stop, StopReason::MaxTokens);
        assert_eq!(
            completion.usage,
            Usage {
                input_tokens: 42,
                cached_input_tokens: 0,
                output_tokens: 7,
                web_searches: 0
            }
        );
        assert!(search.queries().is_empty());

        let requests = server.requests();
        let request = &requests[2];
        assert_eq!(request.path, "/api/chat");
        assert!(request.header("authorization").is_none());
        let body: Value = serde_json::from_str(&request.body).unwrap();
        assert_eq!(body["model"], "vision:latest");
        assert_eq!(body["stream"], true);
        assert_eq!(
            body["options"],
            json!({ "num_ctx": 16_384, "num_predict": 8_192 })
        );
        assert!(body.get("tools").is_none());
        assert_eq!(
            body["messages"],
            json!([
                { "role": "system", "content": "System prompt" },
                { "role": "user", "content": "First question" },
                { "role": "assistant", "content": "First answer" },
                { "role": "user", "content": "Next question", "images": ["AQID"] },
            ])
        );
    }

    #[test]
    fn stops_before_chat_if_live_metadata_reports_a_remote_model() {
        let server = MockServer::start(vec![
            Reply::json(200, TAGS),
            Reply::json(
                200,
                r#"{"capabilities":["vision"],"remote_model":"remote-vision"}"#,
            ),
        ]);
        let result = Ollama::loopback(&server.url).stream(
            "vision:latest",
            Options::default(),
            &conversation(),
            &mut |_| ControlFlow::Continue(()),
        );
        assert!(matches!(result, Err(ProviderError::Configuration(_))));
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].body, r#"{"model":"vision:latest"}"#);
    }

    #[test]
    fn rejects_cloud_model_names_with_or_without_latest() {
        for name in [
            "vendor/model:cloud",
            "vendor/model:cloud:latest",
            "model:20b-cloud",
            "model:20b-cloud:latest",
            "model-cloud:latest",
            "MODEL-CLOUD:LATEST",
        ] {
            assert!(!local_model_name(name), "{name}");
        }
        assert!(local_model_name("my-cloud-notes/vision:latest"));
    }

    #[test]
    fn stops_reading_when_the_text_callback_cancels() {
        let input = b"{\"message\":{\"content\":\"first\"},\"done\":false}\ninvalid\n";
        let result = read_stream(input.as_slice(), &mut |_| ControlFlow::Break(())).unwrap();
        assert_eq!(result.stop, StopReason::Cancelled);
    }

    #[test]
    fn reports_stream_errors_and_truncation() {
        let mut on_event = |_: Event<'_>| ControlFlow::Continue(());
        assert!(matches!(
            read_stream(b"{\"error\":\"model unavailable\"}\n".as_slice(), &mut on_event),
            Err(ProviderError::Api(error)) if error == "model unavailable"
        ));
        assert!(matches!(
            read_stream(b"{\"done\":false}\n".as_slice(), &mut on_event),
            Err(ProviderError::Protocol(_))
        ));
    }
}
