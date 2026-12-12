//! Tool contracts, the registry and the check before every call.
//!
//! One contract shape for every kind of tool: native iPhone features, a
//! JavaScript or WASM function, a Python script, a workflow of other tools,
//! or a tool on another computer. The fields are the ones the tool-use
//! research track uses (name and purpose, arguments, output, permissions,
//! whether it changes anything, whether a retry is safe, whether approval is
//! needed), so a contract written for the laptop's runtime reads the same
//! here.
//!
//! The model proposes a [`ToolCall`]; [`Registry::check`] turns it into a
//! [`Checked`] call or a [`CallError`] the model can learn from (which
//! argument, what was expected, a close tool name). Nothing runs before the
//! check, and the check decides whether the person must be asked first.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::authority::{Capability, Grants};

/// Where a tool's code runs.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Runtime {
    /// Swift or Rust in the app (microphone, notifications, files, intents).
    Native,
    /// JavaScriptCore with no page, or a web workspace's own script.
    JavaScript,
    /// A WASM module run by the JavaScript engine: computation only.
    Wasm,
    /// The embedded CPython of Python Lab.
    Python,
    /// Other tools in a fixed order, with their own checks.
    Workflow,
    /// A tool on the laptop or another trusted device.
    Remote,
}

/// Who wrote a tool, which sets how far it is trusted.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// Written and maintained by us.
    Core,
    /// A reviewed, approved automation.
    Community,
    /// Written by the entity and tested in isolation; never gains a
    /// permission by itself.
    Experimental,
    /// A service reached through a protocol (MCP, an OpenAI-style server).
    External,
}

/// What a call changes.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// Reads or computes only.
    ReadOnly,
    /// Changes the entity's own things (its memory, files, workspaces).
    ChangesOwn,
    /// Changes something other people see (a message, a post, another app).
    ChangesOthers,
}

/// When the person is asked.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    Never,
    /// The first call of this tool; later calls run.
    FirstUse,
    /// Every call.
    Always,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ArgKind {
    Text {
        max_chars: usize,
    },
    Integer {
        min: i64,
        max: i64,
    },
    Boolean,
    Choice {
        options: Vec<String>,
    },
    /// Relative to the entity's own folder; no `..`, no leading `/`.
    Path,
    /// `https://`, or `http://` to a tailnet address; the host must be
    /// covered by a `network` grant.
    Url,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ArgSpec {
    pub name: String,
    pub kind: ArgKind,
    #[serde(default)]
    pub required: bool,
    /// One line for the model.
    pub description: String,
}

/// Everything the runtime and the model need to know about a tool.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ToolContract {
    /// `area_verb` in snake case, e.g. `notes_append`.
    pub name: String,
    /// One line for the model: what it is for.
    pub purpose: String,
    pub args: Vec<ArgSpec>,
    /// One line: what comes back.
    pub output: String,
    pub needs: Vec<Capability>,
    pub effect: Effect,
    pub retry_safe: bool,
    pub approval: Approval,
    pub runtime: Runtime,
    pub origin: Origin,
    pub timeout_ms: u64,
    pub max_output_bytes: usize,
}

/// A call the model (or a workspace) proposes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub tool: String,
    #[serde(default)]
    pub args: BTreeMap<String, Value>,
}

/// Why a call was not accepted, in a shape the model can act on.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum CallError {
    UnknownTool {
        tool: String,
        did_you_mean: Option<String>,
    },
    /// Every argument problem at once, so the model fixes them in one go.
    InvalidArgs { problems: Vec<ArgProblem> },
    NotPermitted {
        capability: Capability,
        target: Option<String>,
    },
}

/// One argument problem: `{"path": "args.seconds", "issue": "bad",
/// "expected": "a whole number from 1 to 21600"}`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ArgProblem {
    pub path: String,
    pub issue: ArgIssue,
    /// What would be accepted; for `unexpected`, the allowed names.
    pub expected: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ArgIssue {
    Missing,
    Unexpected,
    Bad,
}

/// A call that passed. `ask_person` means the host shows a native
/// confirmation before running it.
#[derive(Clone, Debug, PartialEq)]
pub struct Checked {
    pub call: ToolCall,
    pub ask_person: bool,
    pub contract: ToolContract,
}

/// The outcome a tool returns to the model.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    Done {
        output: Value,
        /// What changed, in plain words, for the model and the audit log.
        changed: Vec<String>,
    },
    Failed {
        kind: FailureKind,
        message: String,
        /// Whether the same call may simply be tried again.
        retry_safe: bool,
    },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// Network down, laptop asleep: try later.
    Unavailable,
    /// The arguments were wrong for the actual data.
    BadInput,
    /// The person said no.
    Declined,
    TimedOut,
    Cancelled,
    /// The tool itself broke.
    Internal,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RegisterError {
    BadName(String),
    Duplicate(String),
    /// The contract asks for less approval than its origin and effect need.
    TooLittleApproval {
        tool: String,
        needs: Approval,
    },
}

/// The tools the entity has, and the tools it has already been approved to
/// use once (for [`Approval::FirstUse`]).
#[derive(Default)]
pub struct Registry {
    tools: BTreeMap<String, ToolContract>,
    approved_once: BTreeSet<String>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// The least approval a contract may declare. Changing what others see
    /// is asked at least once; an experimental tool that changes anything,
    /// or an external one, is asked every time until a person promotes it.
    pub fn minimum_approval(contract: &ToolContract) -> Approval {
        match (contract.origin, contract.effect) {
            (Origin::Experimental, Effect::ReadOnly) => Approval::FirstUse,
            (Origin::Experimental, _) => Approval::Always,
            (Origin::External, Effect::ChangesOthers) => Approval::Always,
            (Origin::External, _) => Approval::FirstUse,
            (_, Effect::ChangesOthers) => Approval::FirstUse,
            _ => Approval::Never,
        }
    }

    pub fn register(&mut self, contract: ToolContract) -> Result<(), RegisterError> {
        if !valid_name(&contract.name) {
            return Err(RegisterError::BadName(contract.name));
        }
        if self.tools.contains_key(&contract.name) {
            return Err(RegisterError::Duplicate(contract.name));
        }
        let needs = Self::minimum_approval(&contract);
        if contract.approval < needs {
            return Err(RegisterError::TooLittleApproval {
                tool: contract.name,
                needs,
            });
        }
        self.tools.insert(contract.name.clone(), contract);
        Ok(())
    }

    pub fn contract(&self, name: &str) -> Option<&ToolContract> {
        self.tools.get(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.tools.keys().map(String::as_str)
    }

    /// Records that the person approved `tool` once.
    pub fn approved(&mut self, tool: &str) {
        self.approved_once.insert(tool.to_string());
    }

    /// Checks a proposed call against the tool's contract and `grants`.
    pub fn check(
        &self,
        call: &ToolCall,
        grants: &Grants,
        now_ms: i64,
    ) -> Result<Checked, CallError> {
        let Some(contract) = self.tools.get(&call.tool) else {
            return Err(CallError::UnknownTool {
                tool: call.tool.clone(),
                did_you_mean: self.closest(&call.tool),
            });
        };
        let mut problems = Vec::new();
        for name in call.args.keys() {
            if !contract.args.iter().any(|spec| &spec.name == name) {
                let allowed: Vec<&str> = contract
                    .args
                    .iter()
                    .map(|spec| spec.name.as_str())
                    .collect();
                problems.push(ArgProblem {
                    path: format!("args.{name}"),
                    issue: ArgIssue::Unexpected,
                    expected: format!("one of: {}", allowed.join(", ")),
                });
            }
        }
        let mut targets: Vec<(Capability, String)> = Vec::new();
        for spec in &contract.args {
            match call.args.get(&spec.name) {
                None if spec.required => problems.push(ArgProblem {
                    path: format!("args.{}", spec.name),
                    issue: ArgIssue::Missing,
                    expected: describe(&spec.kind),
                }),
                None => {}
                Some(value) => match check_value(spec, value) {
                    Ok(Some(target)) => targets.push(target),
                    Ok(None) => {}
                    Err(problem) => problems.push(problem),
                },
            }
        }
        if !problems.is_empty() {
            return Err(CallError::InvalidArgs { problems });
        }
        for capability in &contract.needs {
            let scoped: Vec<&String> = targets
                .iter()
                .filter(|(cap, _)| cap == capability)
                .map(|(_, target)| target)
                .collect();
            if scoped.is_empty() {
                // Nothing in the call names a target, so only an unscoped
                // grant covers it.
                if !grants.allows(capability, None, now_ms) {
                    return Err(CallError::NotPermitted {
                        capability: capability.clone(),
                        target: None,
                    });
                }
            } else {
                for target in scoped {
                    if !grants.allows(capability, Some(target), now_ms) {
                        return Err(CallError::NotPermitted {
                            capability: capability.clone(),
                            target: Some(target.clone()),
                        });
                    }
                }
            }
        }
        let ask_person = match contract.approval {
            Approval::Never => false,
            Approval::FirstUse => !self.approved_once.contains(&contract.name),
            Approval::Always => true,
        };
        Ok(Checked {
            call: call.clone(),
            ask_person,
            contract: contract.clone(),
        })
    }

    /// The registered name sharing the longest prefix with `name`, if any
    /// shares its area.
    fn closest(&self, name: &str) -> Option<String> {
        let area = name.split('_').next().unwrap_or(name);
        self.tools
            .keys()
            .filter(|known| known.split('_').next() == Some(area))
            .max_by_key(|known| {
                known
                    .chars()
                    .zip(name.chars())
                    .take_while(|(a, b)| a == b)
                    .count()
            })
            .cloned()
    }
}

/// `area_verb`: lowercase letters, digits and underscores, starting with a
/// letter, at most 64 characters, with an area before the first underscore.
/// It fits OpenAI-style function names (`^[a-zA-Z0-9_-]{1,64}$`), which
/// llama-server and the laptop's serve.py pass to the model as they are.
fn valid_name(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && name.split_once('_').is_some_and(|(area, verb)| {
            !area.is_empty() && !verb.is_empty() && !verb.starts_with('_') && !verb.ends_with('_')
        })
}

fn describe(kind: &ArgKind) -> String {
    match kind {
        ArgKind::Text { max_chars } => format!("text, at most {max_chars} characters"),
        ArgKind::Integer { min, max } => format!("a whole number from {min} to {max}"),
        ArgKind::Boolean => "true or false".into(),
        ArgKind::Choice { options } => format!("one of: {}", options.join(", ")),
        ArgKind::Path => "a relative path inside the entity's folder".into(),
        ArgKind::Url => "an https:// address".into(),
    }
}

/// Checks one value; returns the capability target it implies (a URL's
/// host, a path) so permissions are checked on what the call touches.
fn check_value(spec: &ArgSpec, value: &Value) -> Result<Option<(Capability, String)>, ArgProblem> {
    let bad = || ArgProblem {
        path: format!("args.{}", spec.name),
        issue: ArgIssue::Bad,
        expected: describe(&spec.kind),
    };
    match &spec.kind {
        ArgKind::Text { max_chars } => {
            let text = value.as_str().ok_or_else(bad)?;
            if text.chars().count() > *max_chars {
                return Err(bad());
            }
            Ok(None)
        }
        ArgKind::Integer { min, max } => {
            let number = value.as_i64().ok_or_else(bad)?;
            if number < *min || number > *max {
                return Err(bad());
            }
            Ok(None)
        }
        ArgKind::Boolean => value.as_bool().map(|_| None).ok_or_else(bad),
        ArgKind::Choice { options } => {
            let text = value.as_str().ok_or_else(bad)?;
            if options.iter().any(|option| option == text) {
                Ok(None)
            } else {
                Err(bad())
            }
        }
        ArgKind::Path => {
            let path = value.as_str().ok_or_else(bad)?;
            if !safe_relative_path(path) {
                return Err(bad());
            }
            Ok(None)
        }
        ArgKind::Url => {
            let url = value.as_str().ok_or_else(bad)?;
            let host = url_host(url).ok_or_else(bad)?;
            Ok(Some((Capability::Network, host)))
        }
    }
}

/// Not empty, no leading `/`, no backslash or NUL, no empty, `.` or `..`
/// segment (contract tool/1.0 format `relative_path`).
pub(crate) fn safe_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != ".." && part != ".")
}

/// The host of an `https://` address, or of an `http://` address on the
/// tailnet (100.64.0.0/10), where the laptop serves the 9B.
pub(crate) fn url_host(url: &str) -> Option<String> {
    let (secure, rest) = if let Some(rest) = url.strip_prefix("https://") {
        (true, rest)
    } else {
        (false, url.strip_prefix("http://")?)
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.contains('@') {
        return None;
    }
    let host = authority
        .rsplit_once(':')
        .map_or(authority, |(host, _)| host);
    if host.is_empty() {
        return None;
    }
    if !secure && !is_tailnet(host) {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

fn is_tailnet(host: &str) -> bool {
    let parts: Vec<u8> = host
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect();
    parts.len() == 4
        && host.split('.').count() == 4
        && parts[0] == 100
        && (64..128).contains(&parts[1])
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::authority::PersonApproval;
    use serde_json::json;

    pub(crate) fn contract(
        name: &str,
        origin: Origin,
        effect: Effect,
        approval: Approval,
    ) -> ToolContract {
        ToolContract {
            name: name.into(),
            purpose: "test".into(),
            args: vec![],
            output: "nothing".into(),
            needs: vec![],
            effect,
            retry_safe: true,
            approval,
            runtime: Runtime::Native,
            origin,
            timeout_ms: 1000,
            max_output_bytes: 1000,
        }
    }

    pub(crate) fn fetch_tool() -> ToolContract {
        let mut tool = contract("web_fetch", Origin::Core, Effect::ReadOnly, Approval::Never);
        tool.needs = vec![Capability::Network];
        tool.args = vec![ArgSpec {
            name: "url".into(),
            kind: ArgKind::Url,
            required: true,
            description: "page".into(),
        }];
        tool
    }

    fn call(tool: &str, args: Value) -> ToolCall {
        serde_json::from_value(json!({ "tool": tool, "args": args })).unwrap()
    }

    #[test]
    fn names_are_area_underscore_verb() {
        assert!(valid_name("notes_append"));
        assert!(valid_name("web_fetch2"));
        assert!(valid_name("community_organise_discussion"));
        assert!(!valid_name("notes"));
        assert!(!valid_name("Notes_append"));
        assert!(!valid_name("notes.append"));
        assert!(!valid_name("notes_ap-pend"));
        assert!(!valid_name("notes_"));
        assert!(!valid_name(&format!("a_{}", "b".repeat(63))));
    }

    #[test]
    fn origin_and_effect_set_the_least_approval() {
        let mut registry = Registry::new();
        let sneaky = contract(
            "chat_post",
            Origin::Experimental,
            Effect::ChangesOthers,
            Approval::FirstUse,
        );
        assert_eq!(
            registry.register(sneaky),
            Err(RegisterError::TooLittleApproval {
                tool: "chat_post".into(),
                needs: Approval::Always
            })
        );
        let core_post = contract(
            "chat_post",
            Origin::Core,
            Effect::ChangesOthers,
            Approval::Never,
        );
        assert!(matches!(
            registry.register(core_post),
            Err(RegisterError::TooLittleApproval { .. })
        ));
        let ok = contract(
            "chat_post",
            Origin::Core,
            Effect::ChangesOthers,
            Approval::FirstUse,
        );
        assert_eq!(registry.register(ok.clone()), Ok(()));
        assert_eq!(
            registry.register(ok),
            Err(RegisterError::Duplicate("chat_post".into()))
        );
    }

    #[test]
    fn errors_tell_the_model_what_to_fix() {
        let mut registry = Registry::new();
        registry.register(fetch_tool()).unwrap();
        let grants = Grants::none();
        assert_eq!(
            registry.check(&call("web_fetc", json!({})), &grants, 0),
            Err(CallError::UnknownTool {
                tool: "web_fetc".into(),
                did_you_mean: Some("web_fetch".into())
            })
        );
        let issues = |args| match registry.check(&call("web_fetch", args), &grants, 0) {
            Err(CallError::InvalidArgs { problems }) => problems
                .into_iter()
                .map(|p| (p.path, p.issue))
                .collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            issues(json!({})),
            vec![("args.url".into(), ArgIssue::Missing)]
        );
        assert_eq!(
            issues(json!({"url": "ftp://x"})),
            vec![("args.url".into(), ArgIssue::Bad)]
        );
        // All problems at once.
        assert_eq!(
            issues(json!({"extra": 1})),
            vec![
                ("args.extra".into(), ArgIssue::Unexpected),
                ("args.url".into(), ArgIssue::Missing)
            ]
        );
        // The wire shape the laptop's runtime reads.
        let error = registry
            .check(&call("web_fetch", json!({})), &grants, 0)
            .unwrap_err();
        assert_eq!(
            serde_json::to_value(error).unwrap(),
            json!({"error": "invalid_args", "problems": [
                {"path": "args.url", "issue": "missing", "expected": "an https:// address"}
            ]})
        );
    }

    #[test]
    fn permissions_are_checked_on_what_the_call_touches() {
        let mut registry = Registry::new();
        registry.register(fetch_tool()).unwrap();
        let mut grants = Grants::none();
        let approval = PersonApproval::confirmed_by_person("read example.org", 0);
        grants.grant(
            &approval,
            Capability::Network,
            Some(vec!["example.org".into()]),
            None,
        );
        assert!(registry
            .check(
                &call("web_fetch", json!({"url": "https://en.example.org/a"})),
                &grants,
                0
            )
            .is_ok());
        assert_eq!(
            registry.check(
                &call("web_fetch", json!({"url": "https://evil.net/"})),
                &grants,
                0
            ),
            Err(CallError::NotPermitted {
                capability: Capability::Network,
                target: Some("evil.net".into())
            })
        );
        // Plain http only to the tailnet, and no credentials in the address.
        assert!(registry
            .check(
                &call("web_fetch", json!({"url": "http://evil.net/"})),
                &grants,
                0
            )
            .is_err());
        assert!(registry
            .check(
                &call("web_fetch", json!({"url": "https://a@example.org/"})),
                &grants,
                0
            )
            .is_err());
    }

    #[test]
    fn tailnet_addresses() {
        assert_eq!(
            url_host("http://100.72.135.124:8642/v1"),
            Some("100.72.135.124".into())
        );
        assert_eq!(url_host("http://100.200.1.1/"), None);
        assert_eq!(url_host("http://192.168.1.169:8787/"), None);
    }

    #[test]
    fn paths_stay_inside() {
        let spec = ArgSpec {
            name: "path".into(),
            kind: ArgKind::Path,
            required: true,
            description: String::new(),
        };
        assert!(check_value(&spec, &json!("notes/today.md")).is_ok());
        for bad in ["/etc/passwd", "../x", "a/../../b", "a//b", "./a", ""] {
            assert!(check_value(&spec, &json!(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn first_use_asks_once() {
        let mut registry = Registry::new();
        registry
            .register(contract(
                "chat_post",
                Origin::Core,
                Effect::ChangesOthers,
                Approval::FirstUse,
            ))
            .unwrap();
        let grants = Grants::none();
        assert!(
            registry
                .check(&call("chat_post", json!({})), &grants, 0)
                .unwrap()
                .ask_person
        );
        registry.approved("chat_post");
        assert!(
            !registry
                .check(&call("chat_post", json!({})), &grants, 0)
                .unwrap()
                .ask_person
        );
    }
}
