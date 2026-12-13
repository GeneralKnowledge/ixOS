//! AI Lab on a model that runs on another computer: any server with
//! OpenAI's chat API (the 1060 lab's Bonsai server, llama.cpp's
//! `llama-server`, Ollama), reached over Wi-Fi or Tailscale.
//!
//! The phone runs Bonsai 9B at about 19 tok/s, already close to what its
//! memory can deliver; the lab's laptop serves the same model at 60-90 tok/s
//! and the 27B, which is better at hard tasks, at about 17. This puts those
//! models into the same AI Lab screen and records, so the two can be
//! compared run for run.
//!
//! Requests go through the `http` service (URLSession on iOS, so plain
//! `http://` needs App Transport Security's arbitrary loads, which Device Lab
//! sets), and through ureq before the host has installed its services and in
//! tests.

use std::sync::Arc;

use forge_services::ai::openai::OpenAiServer;
use forge_services::ai::{AiError, ChatRequest, LanguageModel, ModelInfo, TextOut};

use crate::ai_lab::AiLab;
use crate::native;
use crate::native::device_status::DeviceStatusService;

/// Who Device Lab says it is to the server, through either client.
const USER_AGENT: &str = concat!("forge-device-lab/", env!("CARGO_PKG_VERSION"));

/// The server's context, when the person gives none: the Bonsai server's
/// default (32K).
pub const DEFAULT_CONTEXT_TOKENS: u32 = 32_768;

/// Why the server could not be used.
#[derive(uniffi::Error, thiserror::Error, Clone, Debug, PartialEq, Eq)]
pub enum LaptopModelError {
    #[error("Type the server's address, such as 100.101.102.103:8099.")]
    BadAddress,
    #[error("{reason}")]
    Unreachable { reason: String },
}

/// The OpenAI API base for what the person typed: `100.1.2.3:8099` becomes
/// `http://100.1.2.3:8099/v1`; an address with a scheme keeps it, and one
/// that already ends in `/v1` is kept as it is. `None` for an empty or
/// unreadable address.
#[uniffi::export]
pub fn laptop_server_base_url(address: String) -> Option<String> {
    let trimmed = address.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return None;
    }
    let full = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let full = full.trim_end_matches('/').to_string();
    let rest = full.split_once("://").map(|(_, rest)| rest).unwrap_or("");
    let host = rest.split(['/', ':']).next().unwrap_or("");
    if host.is_empty() {
        return None;
    }
    Some(if rest.contains('/') {
        full
    } else {
        format!("{full}/v1")
    })
}

/// The models the server at `address` offers (`GET /v1/models`). Blocks for
/// up to the request's timeout: call it off the main thread.
#[uniffi::export]
pub fn laptop_server_models(address: String) -> Result<Vec<String>, LaptopModelError> {
    let base = laptop_server_base_url(address).ok_or(LaptopModelError::BadAddress)?;
    OpenAiServer::new(http_client(), base)
        .models()
        .map_err(|err| LaptopModelError::Unreachable {
            reason: err.to_string(),
        })
}

#[uniffi::export]
impl AiLab {
    /// AI Lab on `model` (or the server's own default) at `address`, with
    /// thinking turned off as on the phone, so short answers aren't used up
    /// thinking. Nothing is sent until the first run.
    #[uniffi::constructor]
    pub fn laptop(
        address: String,
        model: Option<String>,
        context_tokens: Option<u32>,
    ) -> Result<Arc<Self>, LaptopModelError> {
        let base = laptop_server_base_url(address).ok_or(LaptopModelError::BadAddress)?;
        let model = LaptopModel::new(http_client(), base, model, context_tokens);
        Ok(Arc::new(Self::with_model(
            Arc::new(model),
            DeviceStatusService::installed().ok(),
        )))
    }
}

/// A server's model, named for the screen and the run records.
pub struct LaptopModel {
    server: OpenAiServer,
    base_url: String,
    model: Option<String>,
}

impl LaptopModel {
    pub fn new(
        client: Arc<dyn forge_net::HttpClient>,
        base_url: String,
        model: Option<String>,
        context_tokens: Option<u32>,
    ) -> Self {
        let model = model
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty());
        let mut server = OpenAiServer::new(client, base_url.clone())
            .thinking(false)
            .context_tokens(context_tokens.unwrap_or(DEFAULT_CONTEXT_TOKENS));
        if let Some(model) = &model {
            server = server.model(model);
        }
        Self {
            server,
            base_url,
            model,
        }
    }
}

impl LanguageModel for LaptopModel {
    fn describe(&self) -> ModelInfo {
        let info = self.server.describe();
        let host = self
            .base_url
            .split_once("://")
            .map(|(_, rest)| rest.split('/').next().unwrap_or(rest))
            .unwrap_or(&self.base_url);
        let name = self.model.as_deref().unwrap_or("the server's model");
        ModelInfo {
            id: format!("laptop:{}", info.id),
            name: format!("{name} on {host}"),
            ..info
        }
    }

    fn generate(&self, request: ChatRequest, out: Arc<dyn TextOut>) -> Result<(), AiError> {
        self.server.generate(request, out)
    }
}

fn http_client() -> Arc<dyn forge_net::HttpClient> {
    static CLIENT: std::sync::OnceLock<Arc<native::http::PreferInstalled>> =
        std::sync::OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        Arc::new(native::http::HttpService::prefer_installed(
            Arc::new(forge_net::UreqClient::with_user_agent(USER_AGENT)),
            |client| client.user_agent(USER_AGENT),
        ))
    });
    Arc::clone(client) as Arc<dyn forge_net::HttpClient>
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_net::{Method, Response, StaticClient};
    use forge_services::ai::Collect;
    use serde_json::Value;

    #[test]
    fn addresses_become_api_bases() {
        let base = |a: &str| laptop_server_base_url(a.into());
        assert_eq!(
            base("100.72.1.2:8099").as_deref(),
            Some("http://100.72.1.2:8099/v1")
        );
        assert_eq!(
            base(" http://laptop:8099/ ").as_deref(),
            Some("http://laptop:8099/v1")
        );
        assert_eq!(
            base("https://ai.example/v1").as_deref(),
            Some("https://ai.example/v1")
        );
        assert_eq!(base(""), None);
        assert_eq!(base("http://"), None);
        assert_eq!(base("two words"), None);
    }

    #[test]
    fn answers_stream_with_thinking_off() {
        let client = Arc::new(StaticClient::new().route(
            Method::Post,
            "http://100.1.2.3:8099/v1/chat/completions",
            Ok(Response::new(
                200,
                "data: {\"choices\":[{\"delta\":{\"content\":\"Blue \"}}]}\n\n\
                 data: {\"choices\":[{\"delta\":{\"content\":\"light.\"}}]}\n\n\
                 data: [DONE]\n\n",
            )),
        ));
        let model = LaptopModel::new(
            client.clone(),
            "http://100.1.2.3:8099/v1".into(),
            Some("bonsai-9b".into()),
            None,
        );
        let info = model.describe();
        assert_eq!(info.id, "laptop:bonsai-9b");
        assert_eq!(info.name, "bonsai-9b on 100.1.2.3:8099");
        assert_eq!(info.context_tokens, DEFAULT_CONTEXT_TOKENS);

        let out = Arc::new(Collect::new());
        model
            .generate(ChatRequest::new("Be brief.", "Why blue?", 40), out.clone())
            .unwrap();
        assert_eq!(out.text(), "Blue light.");
        let sent: Value = serde_json::from_slice(&client.received()[0].body).unwrap();
        assert_eq!(sent["model"], "bonsai-9b");
        assert_eq!(sent["chat_template_kwargs"]["enable_thinking"], false);
        assert_eq!(sent["stream"], true);
    }

    #[test]
    fn a_blank_model_asks_the_server_default() {
        let model = LaptopModel::new(
            Arc::new(StaticClient::new()),
            "http://laptop:8099/v1".into(),
            Some("  ".into()),
            Some(8192),
        );
        let info = model.describe();
        assert_eq!(info.name, "the server's model on laptop:8099");
        assert_eq!(info.context_tokens, 8192);
    }

    #[test]
    fn a_bad_address_is_refused() {
        assert_eq!(
            laptop_server_models("".into()).unwrap_err(),
            LaptopModelError::BadAddress
        );
        assert!(AiLab::laptop(" ".into(), None, None).is_err());
    }
}
