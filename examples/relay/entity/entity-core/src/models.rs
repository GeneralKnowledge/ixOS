//! Choosing a model by what it can do, not only by whether it is listed.
//!
//! Every engine the entity can use (Apple's on-device model, Bonsai through
//! llama.cpp on the phone, the laptop's 9B over the tailnet) is described by
//! a [`ModelProfile`]: whether it can run now, how it does tool calls, how
//! much context it holds, and where it runs. A use (an answer while
//! listening, the observer, a tool-using task) states its [`Needs`]. The
//! screen shows every model with the gaps that rule it out for this use, and
//! the runtime never sends a job to a model that can't do it.
//!
//! The profile's facts come from the adapter at run time (`describe` in
//! Forge AI, the server's own report), not from a table written here.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Location {
    /// On the iPhone: private, works offline, costs battery and heat.
    Phone,
    /// The laptop over the tailnet: needs the network and the laptop awake.
    Laptop,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ToolCalling {
    /// Text only; tools can't be offered to it.
    None,
    /// Tool calls through a grammar the runtime generates (llama.cpp).
    Grammar,
    /// The engine's own tool-call format.
    Native,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ModelProfile {
    pub id: String,
    /// For the picker, e.g. "Bonsai 9B (iPhone)".
    pub label: String,
    pub location: Location,
    /// `None` when it can run now; otherwise why not, in words the person
    /// can act on ("Turn on Apple Intelligence", "Laptop not reachable").
    pub unavailable: Option<String>,
    pub tool_calling: ToolCalling,
    pub context_tokens: u32,
    pub streams: bool,
    /// Runs on the phone's GPU (llama.cpp Metal). iOS revokes GPU access
    /// from background apps (llama.cpp aborts on the revoked command
    /// buffer), so such a model must be stopped before the app leaves the
    /// screen and can't serve background use.
    pub phone_gpu: bool,
}

/// What a use requires of a model.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Needs {
    pub tools: bool,
    pub min_context_tokens: u32,
    /// Must keep working with no network (a listening session in the field).
    pub on_phone: bool,
    /// Spoken answers need streaming to start speaking early.
    pub streaming: bool,
    /// The app is off screen (a background listening session).
    pub in_background: bool,
}

/// Why a model can't serve a use.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "gap", rename_all = "snake_case")]
pub enum Gap {
    Unavailable {
        reason: String,
    },
    NoToolCalling,
    ContextTooSmall {
        has: u32,
        needs: u32,
    },
    NotOnPhone,
    NoStreaming,
    /// Uses the phone's GPU, which iOS revokes in the background.
    NoGpuInBackground,
}

/// Every reason `model` can't serve `needs`; empty when it can.
pub fn gaps(model: &ModelProfile, needs: &Needs) -> Vec<Gap> {
    let mut out = Vec::new();
    if let Some(reason) = &model.unavailable {
        out.push(Gap::Unavailable {
            reason: reason.clone(),
        });
    }
    if needs.tools && model.tool_calling == ToolCalling::None {
        out.push(Gap::NoToolCalling);
    }
    if model.context_tokens < needs.min_context_tokens {
        out.push(Gap::ContextTooSmall {
            has: model.context_tokens,
            needs: needs.min_context_tokens,
        });
    }
    if needs.on_phone && model.location != Location::Phone {
        out.push(Gap::NotOnPhone);
    }
    if needs.streaming && !model.streams {
        out.push(Gap::NoStreaming);
    }
    if needs.in_background && model.location == Location::Phone && model.phone_gpu {
        out.push(Gap::NoGpuInBackground);
    }
    out
}

/// The person's choice if it fits, else the first model that fits, else
/// every model with its gaps (for the screen to explain).
pub fn choose<'a>(
    models: &'a [ModelProfile],
    needs: &Needs,
    preferred: Option<&str>,
) -> Result<&'a ModelProfile, Vec<(String, Vec<Gap>)>> {
    let fits = |model: &&ModelProfile| gaps(model, needs).is_empty();
    if let Some(model) = preferred.and_then(|id| models.iter().find(|m| m.id == id)) {
        if fits(&model) {
            return Ok(model);
        }
    }
    models.iter().find(fits).ok_or_else(|| {
        models
            .iter()
            .map(|m| (m.id.clone(), gaps(m, needs)))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, location: Location, tools: ToolCalling, context: u32) -> ModelProfile {
        ModelProfile {
            id: id.into(),
            label: id.into(),
            location,
            unavailable: None,
            tool_calling: tools,
            context_tokens: context,
            streams: true,
            phone_gpu: false,
        }
    }

    fn needs(tools: bool, context: u32, on_phone: bool) -> Needs {
        Needs {
            tools,
            min_context_tokens: context,
            on_phone,
            streaming: true,
            in_background: false,
        }
    }

    #[test]
    fn a_listed_model_is_not_assumed_capable() {
        let models = vec![
            model("phone-small", Location::Phone, ToolCalling::None, 4_000),
            model("phone-bonsai", Location::Phone, ToolCalling::Grammar, 8_000),
            model("laptop-9b", Location::Laptop, ToolCalling::Grammar, 32_000),
        ];
        // The person prefers the small model, but this use needs tools.
        let chosen = choose(&models, &needs(true, 2_000, false), Some("phone-small")).unwrap();
        assert_eq!(chosen.id, "phone-bonsai");
        // A long-context task off the phone goes to the laptop.
        assert_eq!(
            choose(&models, &needs(true, 16_000, false), None)
                .unwrap()
                .id,
            "laptop-9b"
        );
        // The preferred model is kept when it fits.
        assert_eq!(
            choose(&models, &needs(false, 2_000, true), Some("phone-small"))
                .unwrap()
                .id,
            "phone-small"
        );
    }

    #[test]
    fn behind_the_lock_screen_gpu_models_are_ruled_out() {
        let mut metal = model("phone-bonsai", Location::Phone, ToolCalling::Grammar, 8_000);
        metal.phone_gpu = true;
        let models = vec![
            metal,
            model("phone-cpu", Location::Phone, ToolCalling::None, 4_000),
            model("laptop-9b", Location::Laptop, ToolCalling::Grammar, 32_000),
        ];
        let mut background = needs(false, 2_000, false);
        background.in_background = true;
        assert_eq!(
            choose(&models, &background, Some("phone-bonsai"))
                .unwrap()
                .id,
            "phone-cpu"
        );
        assert_eq!(gaps(&models[0], &background), vec![Gap::NoGpuInBackground]);
    }

    #[test]
    fn when_nothing_fits_every_model_says_why() {
        let mut laptop = model("laptop-9b", Location::Laptop, ToolCalling::Grammar, 32_000);
        laptop.unavailable = Some("Laptop not reachable".into());
        let models = vec![
            model("phone-small", Location::Phone, ToolCalling::None, 4_000),
            laptop,
        ];
        let why = choose(&models, &needs(true, 16_000, false), None).unwrap_err();
        assert_eq!(
            why[0].1,
            vec![
                Gap::NoToolCalling,
                Gap::ContextTooSmall {
                    has: 4_000,
                    needs: 16_000
                }
            ]
        );
        assert_eq!(
            why[1].1,
            vec![Gap::Unavailable {
                reason: "Laptop not reachable".into()
            }]
        );
    }
}
