//! The web workspace bridge: what a page in the entity's `WKWebView` may
//! send, and what it gets back.
//!
//! On iOS the page calls
//! `window.webkit.messageHandlers.entity.postMessage(message)`, which returns
//! a promise because the handler is a `WKScriptMessageHandlerWithReply`
//! added in the page's own content world (it has to be, for the page to
//! call it). So treat everything that arrives as written by the page: the
//! boundary is here, not in WebKit. Swift passes the raw JSON and *which
//! workspace's web view it came from* to [`Bridge::handle`]; the message
//! never names its own workspace, so a page cannot claim another's tools.
//!
//! The bridge executes nothing. It parses, limits, and checks the call
//! against the workspace's own narrowed tool list and grants, then hands a
//! [`Checked`] call to the harness, which runs it like any other call (and
//! asks the person in a native sheet when the check says so, never inside
//! the page).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::authority::{Capability, Grants};
use crate::tools::{CallError, Checked, Registry, ToolCall};

/// The largest message a page may send.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// Notes a page may log per minute (they become observations).
const LOG_LIMIT_PER_MINUTE: usize = 30;

/// A message from a page.
#[derive(Deserialize, Debug, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PageMessage {
    /// Call a tool from the workspace's list.
    Call {
        v: u32,
        id: String,
        tool: String,
        #[serde(default)]
        args: BTreeMap<String, Value>,
    },
    /// Tell the entity something happened in the page (a button, a result).
    /// Stored as an observation, length-limited; it is data, never an
    /// instruction to the model.
    Note { v: u32, id: String, text: String },
}

/// The reply the page's promise resolves with.
#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PageReply {
    /// The call passed; the harness runs it and pushes the outcome to the
    /// page with `callAsyncJavaScript` under this id.
    Accepted {
        id: String,
        asks_person: bool,
    },
    Noted {
        id: String,
    },
    Refused {
        id: Option<String>,
        reason: Refusal,
    },
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Refusal {
    TooLarge,
    Malformed {
        detail: String,
    },
    UnsupportedVersion,
    UnknownWorkspace,
    /// Not on this workspace's list, whatever the registry holds.
    NotInWorkspace {
        tool: String,
    },
    RateLimited,
    Call {
        error: CallError,
    },
}

/// What the harness does next with an accepted message.
#[derive(Debug, PartialEq)]
pub enum Forward {
    Run(Checked),
    Observe { workspace: String, text: String },
}

/// A page the entity made: its tools and grants, both a subset of what the
/// entity held when it made the page.
pub struct Workspace {
    pub id: String,
    pub tools: BTreeSet<String>,
    pub grants: Grants,
    pub calls_per_minute: usize,
    recent: VecDeque<i64>,
    notes: VecDeque<i64>,
}

#[derive(Default)]
pub struct Bridge {
    workspaces: BTreeMap<String, Workspace>,
}

impl Bridge {
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens a workspace with the registered tools among `tools`, and the
    /// `requested` grants attenuated from `creator`'s: never more than the
    /// entity held when it made the page.
    pub fn open(
        &mut self,
        id: impl Into<String>,
        tools: &[&str],
        requested: &[(Capability, Option<Vec<String>>)],
        creator: &Grants,
        registry: &Registry,
        now_ms: i64,
    ) -> &Workspace {
        let id = id.into();
        let grants = creator.attenuate(requested, now_ms);
        let tools = tools
            .iter()
            .filter(|name| registry.contract(name).is_some())
            .map(|name| name.to_string())
            .collect();
        self.workspaces.insert(
            id.clone(),
            Workspace {
                id: id.clone(),
                tools,
                grants,
                calls_per_minute: 20,
                recent: VecDeque::new(),
                notes: VecDeque::new(),
            },
        );
        &self.workspaces[&id]
    }

    pub fn close(&mut self, id: &str) {
        self.workspaces.remove(id);
    }

    /// Handles one raw message from the web view of `workspace`.
    pub fn handle(
        &mut self,
        workspace: &str,
        raw: &str,
        registry: &Registry,
        now_ms: i64,
    ) -> (PageReply, Option<Forward>) {
        let refuse = |id: Option<String>, reason| (PageReply::Refused { id, reason }, None);
        if raw.len() > MAX_MESSAGE_BYTES {
            return refuse(None, Refusal::TooLarge);
        }
        let Some(space) = self.workspaces.get_mut(workspace) else {
            return refuse(None, Refusal::UnknownWorkspace);
        };
        let message: PageMessage = match serde_json::from_str(raw) {
            Ok(message) => message,
            Err(error) => {
                return refuse(
                    None,
                    Refusal::Malformed {
                        detail: error.to_string(),
                    },
                )
            }
        };
        match message {
            PageMessage::Call { v, .. } | PageMessage::Note { v, .. } if v != 1 => {
                refuse(None, Refusal::UnsupportedVersion)
            }
            PageMessage::Call { id, tool, args, .. } => {
                if !space.tools.contains(&tool) {
                    return refuse(Some(id), Refusal::NotInWorkspace { tool });
                }
                if !within_rate(&mut space.recent, space.calls_per_minute, now_ms) {
                    return refuse(Some(id), Refusal::RateLimited);
                }
                let call = ToolCall { tool, args };
                match registry.check(&call, &space.grants, now_ms) {
                    Ok(checked) => (
                        PageReply::Accepted {
                            id,
                            asks_person: checked.ask_person,
                        },
                        Some(Forward::Run(checked)),
                    ),
                    Err(error) => refuse(Some(id), Refusal::Call { error }),
                }
            }
            PageMessage::Note { id, text, .. } => {
                if !within_rate(&mut space.notes, LOG_LIMIT_PER_MINUTE, now_ms) {
                    return refuse(Some(id), Refusal::RateLimited);
                }
                let text: String = text.chars().take(500).collect();
                (
                    PageReply::Noted { id },
                    Some(Forward::Observe {
                        workspace: space.id.clone(),
                        text,
                    }),
                )
            }
        }
    }
}

fn within_rate(times: &mut VecDeque<i64>, per_minute: usize, now_ms: i64) -> bool {
    while times.front().is_some_and(|&at| now_ms - at >= 60_000) {
        times.pop_front();
    }
    if times.len() >= per_minute {
        return false;
    }
    times.push_back(now_ms);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authority::PersonApproval;
    use crate::tools::tests::{contract, fetch_tool};
    use crate::tools::{Approval, Effect, Origin};

    fn setup() -> (Registry, Grants) {
        let mut registry = Registry::new();
        registry.register(fetch_tool()).unwrap();
        registry
            .register(contract(
                "chat_post",
                Origin::Core,
                Effect::ChangesOthers,
                Approval::FirstUse,
            ))
            .unwrap();
        let mut grants = Grants::none();
        let approval = PersonApproval::confirmed_by_person("web", 0);
        grants.grant(
            &approval,
            Capability::Network,
            Some(vec!["example.org".into()]),
            None,
        );
        (registry, grants)
    }

    #[test]
    fn a_page_only_reaches_its_own_tools_and_narrowed_grants() {
        let (registry, grants) = setup();
        let mut bridge = Bridge::new();
        bridge.open(
            "board",
            &["web_fetch", "missing_tool"],
            &[(Capability::Network, Some(vec!["api.example.org".into()]))],
            &grants,
            &registry,
            0,
        );
        let (reply, forward) = bridge.handle(
            "board",
            r#"{"op":"call","v":1,"id":"1","tool":"web_fetch","args":{"url":"https://api.example.org/x"}}"#,
            &registry,
            0,
        );
        assert_eq!(
            reply,
            PageReply::Accepted {
                id: "1".into(),
                asks_person: false
            }
        );
        assert!(matches!(forward, Some(Forward::Run(_))));
        // The entity may fetch example.org itself; this page may not.
        let (reply, _) = bridge.handle(
            "board",
            r#"{"op":"call","v":1,"id":"2","tool":"web_fetch","args":{"url":"https://example.org/"}}"#,
            &registry,
            0,
        );
        assert!(matches!(
            reply,
            PageReply::Refused {
                reason: Refusal::Call { .. },
                ..
            }
        ));
        let (reply, _) = bridge.handle(
            "board",
            r#"{"op":"call","v":1,"id":"3","tool":"chat_post"}"#,
            &registry,
            0,
        );
        assert!(matches!(
            reply,
            PageReply::Refused {
                reason: Refusal::NotInWorkspace { .. },
                ..
            }
        ));
    }

    #[test]
    fn malformed_unknown_and_oversized_messages_are_refused() {
        let (registry, grants) = setup();
        let mut bridge = Bridge::new();
        bridge.open("w", &["web_fetch"], &[], &grants, &registry, 0);
        let refused = |reply: &PageReply| matches!(reply, PageReply::Refused { .. });
        assert!(refused(&bridge.handle("other", "{}", &registry, 0).0));
        assert!(refused(&bridge.handle("w", "not json", &registry, 0).0));
        assert!(refused(
            &bridge
                .handle("w", r#"{"op":"grant","v":1,"id":"x"}"#, &registry, 0)
                .0
        ));
        assert!(refused(
            &bridge
                .handle(
                    "w",
                    r#"{"op":"note","v":1,"id":"x","text":"hi","workspace":"z"}"#,
                    &registry,
                    0
                )
                .0
        ));
        assert!(refused(
            &bridge
                .handle(
                    "w",
                    r#"{"op":"note","v":2,"id":"x","text":"hi"}"#,
                    &registry,
                    0
                )
                .0
        ));
        let big = format!(
            r#"{{"op":"note","v":1,"id":"x","text":"{}"}}"#,
            "a".repeat(MAX_MESSAGE_BYTES)
        );
        assert_eq!(
            bridge.handle("w", &big, &registry, 0).0,
            PageReply::Refused {
                id: None,
                reason: Refusal::TooLarge
            }
        );
    }

    #[test]
    fn calls_are_rate_limited_per_workspace() {
        let (registry, grants) = setup();
        let mut bridge = Bridge::new();
        bridge.open(
            "w",
            &["web_fetch"],
            &[(Capability::Network, Some(vec!["example.org".into()]))],
            &grants,
            &registry,
            0,
        );
        let message = r#"{"op":"call","v":1,"id":"1","tool":"web_fetch","args":{"url":"https://example.org/"}}"#;
        for _ in 0..20 {
            assert!(matches!(
                bridge.handle("w", message, &registry, 1).0,
                PageReply::Accepted { .. }
            ));
        }
        assert!(matches!(
            bridge.handle("w", message, &registry, 2).0,
            PageReply::Refused {
                reason: Refusal::RateLimited,
                ..
            }
        ));
        assert!(matches!(
            bridge.handle("w", message, &registry, 60_001).0,
            PageReply::Accepted { .. }
        ));
    }

    #[test]
    fn notes_become_bounded_observations() {
        let (registry, grants) = setup();
        let mut bridge = Bridge::new();
        bridge.open("w", &[], &[], &grants, &registry, 0);
        let long = format!(
            r#"{{"op":"note","v":1,"id":"n","text":"{}"}}"#,
            "b".repeat(2000)
        );
        match bridge.handle("w", &long, &registry, 0).1 {
            Some(Forward::Observe { text, .. }) => assert_eq!(text.len(), 500),
            other => panic!("{other:?}"),
        }
    }
}
