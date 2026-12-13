//! Which model answers: Apple's, Bonsai on the phone, or the laptop's
//! server, chosen by what each can do now (entity-core's `models`,
//! docs/entity-runtime.md section 6).
//!
//! The host adds the phone's engines (`add_engine`, saying whether each runs
//! on the phone's GPU); `use_laptop` adds the laptop's OpenAI-style server,
//! which Rust reaches itself. The person picks one (`select_engine`). The
//! assistant and the companion always use the *effective* engine: the pick,
//! unless the app is off screen and the pick needs the GPU (iOS revokes it
//! from background apps, and llama.cpp aborts when it does), in which case
//! the laptop or another engine that fits takes over, or none, with a
//! reason the screen shows.

use std::sync::Arc;

use entity_core::models::{self, Gap, Location, ModelProfile, Needs, ToolCalling};
use forge_services::ai::openai::OpenAiServer;
use forge_services::ai::{LanguageModel, TextOut};

use super::{
    AiModel, AiModelError, AiModelInfo, AiRequest, AssistantCore, AssistantError, TextSink,
};

/// The id the laptop's server engine is listed under.
pub const LAPTOP_ENGINE_ID: &str = "laptop";

#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineLocation {
    Phone,
    Laptop,
}

const LAPTOP_SETTING: &str = "laptop_address";
const PICK_SETTING: &str = "engine_pick";

/// One engine as the picker shows it.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct EngineOption {
    pub id: String,
    pub name: String,
    pub location: EngineLocation,
    pub phone_gpu: bool,
    pub context_tokens: u32,
    /// The person's pick.
    pub selected: bool,
    /// The one answering now (the pick, or its stand-in off screen).
    pub effective: bool,
    /// Why it can't answer now, if it can't.
    pub why_not: Option<String>,
}

pub(super) struct EngineEntry {
    pub(super) model: Arc<dyn AiModel>,
    pub(super) phone_gpu: bool,
    pub(super) location: EngineLocation,
}

#[derive(Default)]
pub(super) struct Engines {
    pub(super) entries: Vec<EngineEntry>,
    pub(super) selected: Option<String>,
    pub(super) in_background: bool,
    /// Why no engine answers now, when none does.
    pub(super) paused: Option<String>,
}

impl Engines {
    fn profile(entry: &EngineEntry) -> ModelProfile {
        let info = entry.model.describe();
        ModelProfile {
            id: info.id,
            label: info.name,
            location: match entry.location {
                EngineLocation::Phone => Location::Phone,
                EngineLocation::Laptop => Location::Laptop,
            },
            unavailable: if info.available {
                None
            } else {
                Some(
                    info.unavailable_reason
                        .unwrap_or_else(|| "unavailable".into()),
                )
            },
            tool_calling: ToolCalling::None,
            context_tokens: info.context_tokens,
            streams: true,
            phone_gpu: entry.phone_gpu,
        }
    }

    fn needs(&self) -> Needs {
        Needs {
            tools: false,
            min_context_tokens: 0,
            on_phone: false,
            streaming: true,
            in_background: self.in_background,
        }
    }

    /// The engine that should answer now, or why none can.
    pub(super) fn effective(&self) -> Result<Arc<dyn AiModel>, String> {
        let profiles: Vec<ModelProfile> = self.entries.iter().map(Self::profile).collect();
        match models::choose(&profiles, &self.needs(), self.selected.as_deref()) {
            Ok(chosen) => {
                let index = profiles.iter().position(|p| p.id == chosen.id).unwrap_or(0);
                Ok(Arc::clone(&self.entries[index].model))
            }
            Err(why) => Err(
                match why
                    .iter()
                    .find(|(id, _)| Some(id) == self.selected.as_ref())
                {
                    Some((_, gaps)) => describe_gaps(gaps),
                    None => "no model can answer now".into(),
                },
            ),
        }
    }

    pub(super) fn options(&self) -> Vec<EngineOption> {
        let needs = self.needs();
        let effective = self.effective().ok().map(|m| m.describe().id);
        self.entries
            .iter()
            .map(|entry| {
                let profile = Self::profile(entry);
                let gaps = models::gaps(&profile, &needs);
                EngineOption {
                    selected: self.selected.as_deref() == Some(profile.id.as_str()),
                    effective: effective.as_deref() == Some(profile.id.as_str()),
                    why_not: (!gaps.is_empty()).then(|| describe_gaps(&gaps)),
                    id: profile.id,
                    name: profile.label,
                    location: entry.location,
                    phone_gpu: entry.phone_gpu,
                    context_tokens: profile.context_tokens,
                }
            })
            .collect()
    }
}

fn describe_gaps(gaps: &[Gap]) -> String {
    gaps.iter()
        .map(|gap| match gap {
            Gap::Unavailable { reason } => reason.clone(),
            Gap::NoToolCalling => "it can't use tools".into(),
            Gap::ContextTooSmall { has, needs } => {
                format!("it holds {has} tokens, this needs {needs}")
            }
            Gap::NotOnPhone => "it doesn't run on the phone".into(),
            Gap::NoStreaming => "it doesn't stream".into(),
            Gap::NoGpuInBackground => {
                "it needs the GPU, which iOS stops while the phone is locked".into()
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[uniffi::export]
impl AssistantCore {
    /// Adds (or replaces, by id) one of the phone's engines. `phone_gpu`:
    /// it runs on the GPU (llama.cpp Metal). The first engine added becomes
    /// the pick.
    pub fn add_engine(&self, engine: Arc<dyn AiModel>, phone_gpu: bool) {
        self.add_entry(EngineEntry {
            model: engine,
            phone_gpu,
            location: EngineLocation::Phone,
        });
    }

    /// Adds the laptop's OpenAI-style server (`bonsai_serve`,
    /// `llama-server`) at `address`: `100.x.y.z:8642`, or a full
    /// `http(s)://…` address, with or without `/v1`.
    pub fn use_laptop(&self, address: String) -> Result<(), AssistantError> {
        let base = laptop_base_url(&address)?;
        self.save_setting(LAPTOP_SETTING, Some(address.trim()));
        let server = OpenAiServer::new(crate::chat::http_client(), base).context_tokens(16_384);
        self.add_entry(EngineEntry {
            model: Arc::new(ServerEngine { server }),
            phone_gpu: false,
            location: EngineLocation::Laptop,
        });
        Ok(())
    }

    pub fn remove_laptop(&self) {
        self.save_setting(LAPTOP_SETTING, None);
        let mut engines = self.inner.engines();
        engines
            .entries
            .retain(|e| e.location != EngineLocation::Laptop);
        if engines.selected.as_deref() == Some(LAPTOP_ENGINE_ID) {
            engines.selected = engines.entries.first().map(|e| e.model.describe().id);
        }
        drop(engines);
        self.inner.refresh_engine();
    }

    /// The laptop address in use (saved across launches), for the field.
    pub fn laptop_address(&self) -> Option<String> {
        self.setting(LAPTOP_SETTING)
    }

    pub fn engines(&self) -> Vec<EngineOption> {
        self.inner.engines().options()
    }

    pub fn select_engine(&self, id: String) -> Result<(), AssistantError> {
        let mut engines = self.inner.engines();
        if !engines.entries.iter().any(|e| e.model.describe().id == id) {
            return Err(AssistantError::NotFound {
                what: format!("engine {id}"),
            });
        }
        engines.selected = Some(id.clone());
        drop(engines);
        self.save_setting(PICK_SETTING, Some(&id));
        self.inner.refresh_engine();
        Ok(())
    }

    /// The app left or came back to the screen. Off screen, an engine that
    /// needs the GPU stands down: an answer it is writing is stopped first.
    pub fn set_in_background(&self, in_background: bool) {
        self.inner.engines().in_background = in_background;
        if in_background {
            if let (Some(current), Some(engine)) = (self.current_generation(), self.inner.engine())
            {
                let id = engine.describe().id;
                let gpu = self
                    .inner
                    .engines()
                    .entries
                    .iter()
                    .any(|e| e.phone_gpu && e.model.describe().id == id);
                if gpu {
                    current.cancel();
                }
            }
        }
        self.inner.refresh_engine();
    }

    /// Why no engine answers now (off screen with only GPU engines, say),
    /// or `None` when one does.
    pub fn engine_paused(&self) -> Option<String> {
        self.inner.engines().paused.clone()
    }
}

impl AssistantCore {
    /// Re-adds the laptop saved by an earlier run (at open).
    pub(crate) fn restore_laptop(&self) {
        if let Some(address) = self.setting(LAPTOP_SETTING) {
            if let Err(err) = self.use_laptop(address) {
                forge_runtime::logging::warn!(target: "assistant", "saved laptop address refused: {err}");
            }
        }
    }

    /// The laptop's saved address, for the settings field.
    pub(crate) fn setting(&self, key: &str) -> Option<String> {
        self.inner.store().setting(key).ok().flatten()
    }

    fn save_setting(&self, key: &str, value: Option<&str>) {
        if let Err(err) = self.inner.store().set_setting(key, value) {
            forge_runtime::logging::warn!(target: "assistant", "engine setting not saved: {err}");
        }
    }

    fn add_entry(&self, entry: EngineEntry) {
        let id = entry.model.describe().id;
        let mut engines = self.inner.engines();
        engines.entries.retain(|e| e.model.describe().id != id);
        engines.entries.push(entry);
        // The person's saved pick wins once its engine is back; until
        // then, the first engine added.
        let saved = self.setting(PICK_SETTING);
        if engines.selected.is_none() || saved.as_deref() == Some(id.as_str()) {
            engines.selected = Some(id);
        }
        drop(engines);
        self.inner.refresh_engine();
    }
}

fn laptop_base_url(address: &str) -> Result<String, AssistantError> {
    let trimmed = address.trim().trim_end_matches('/');
    let bad = || AssistantError::InvalidInput {
        reason: format!("not a server address: {trimmed}"),
    };
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return Err(bad());
    }
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.contains("://") {
        return Err(bad());
    } else {
        format!("http://{trimmed}")
    };
    Ok(if with_scheme.ends_with("/v1") {
        with_scheme
    } else {
        format!("{with_scheme}/v1")
    })
}

/// The laptop's server as an engine. Stopping the answer closes the stream,
/// so the server stops too.
struct ServerEngine {
    server: OpenAiServer,
}

struct SinkOut(Arc<TextSink>);

impl TextOut for SinkOut {
    fn push(&self, delta: &str) -> bool {
        self.0.push(delta.to_string())
    }

    fn is_stopped(&self) -> bool {
        self.0.is_stopped()
    }
}

#[async_trait::async_trait]
impl AiModel for ServerEngine {
    fn describe(&self) -> AiModelInfo {
        let mut info: AiModelInfo = self.server.describe().into();
        info.id = LAPTOP_ENGINE_ID.into();
        info.name = "Laptop (over the network)".into();
        info
    }

    async fn generate(&self, request: AiRequest, sink: Arc<TextSink>) -> Result<(), AiModelError> {
        // Called on the assistant's own thread (block_on), so blocking on
        // the HTTP stream here is fine.
        self.server
            .generate(request.into(), Arc::new(SinkOut(sink)))
            .map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn laptop_addresses() {
        assert_eq!(
            laptop_base_url("100.72.135.124:8642").unwrap(),
            "http://100.72.135.124:8642/v1"
        );
        assert_eq!(
            laptop_base_url("http://host:8642/v1/").unwrap(),
            "http://host:8642/v1"
        );
        assert_eq!(laptop_base_url("https://host").unwrap(), "https://host/v1");
        assert!(laptop_base_url("").is_err());
        assert!(laptop_base_url("ftp://x").is_err());
        assert!(laptop_base_url("a b").is_err());
    }

    #[test]
    fn laptop_and_pick_survive_a_relaunch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("assistant.db");
        {
            let core = AssistantCore::open(&path).unwrap();
            core.use_laptop("100.1.2.3:8642".into()).unwrap();
            core.select_engine(LAPTOP_ENGINE_ID.into()).unwrap();
            core.shutdown();
        }
        let core = AssistantCore::open(&path).unwrap();
        assert_eq!(core.laptop_address().as_deref(), Some("100.1.2.3:8642"));
        let options = core.engines();
        assert_eq!(options.len(), 1);
        assert!(options[0].selected);
        core.remove_laptop();
        assert_eq!(core.laptop_address(), None);
        assert!(core.engines().is_empty());
    }
}
