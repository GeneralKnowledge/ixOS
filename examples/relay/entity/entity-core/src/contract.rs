//! The shared contracts (1060 repo, `experiments/contracts/`), Rust side.
//!
//! The laptop's Python runtimes and this crate exchange the same JSON. The
//! schemas, fixtures and `VERSIONS.json` are copied into `contracts/` next
//! to this crate by `sync_to_ixos.sh`; `tests/contracts.rs` checks every
//! fixture and scenario against the code here. What lives here is the part
//! a schema can't say:
//!
//! - hashing: canonical JSON and SHA-256, so an approval binds one argument
//!   set on both sides;
//! - [`Authority`]: permission (a standing grant for a category), operation
//!   approval (one person's yes to one call id and one argument hash, used
//!   once) and execution kept apart;
//! - [`CancelBook`]: what `POST /v1/cancel` answers and the request
//!   lifecycle (exactly one `finished` per request; a cancel never rolls
//!   back an external action);
//! - audit chains, split classification and profile freshness;
//! - [`ToolContract`] to and from the wire shape, and the activity class
//!   names.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::activity::ActivityClass;
use crate::authority::Capability;
use crate::tools::{
    safe_relative_path, url_host, Approval, ArgKind, ArgSpec, Effect, Origin, Runtime, ToolContract,
};

// ------------------------------------------------------------------ hashing

/// Sorted keys, no whitespace, UTF-8 without `\u` escapes for non-ASCII:
/// the same bytes as Python's `json.dumps(v, sort_keys=True,
/// separators=(",", ":"), ensure_ascii=False)`. Keep hashed numbers integral.
pub fn canonical_json(value: &Value) -> String {
    // serde_json's map is a BTreeMap (no `preserve_order`), so keys come out
    // sorted; compact output is the default.
    serde_json::to_string(value).expect("a Value always serialises")
}

pub fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn args_sha256(args: &Value) -> String {
    sha256_hex(&canonical_json(args))
}

// ------------------------------------------------------------------ audit

pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Index of the first record that breaks the hash chain, or `None`.
pub fn audit_verify(records: &[Value]) -> Option<usize> {
    let mut prev = GENESIS.to_string();
    for (i, record) in records.iter().enumerate() {
        let Some(object) = record.as_object() else {
            return Some(i);
        };
        let mut body = object.clone();
        let hash = body.remove("hash");
        let ok = object.get("seq") == Some(&json!(i))
            && object.get("prev_hash") == Some(&Value::String(prev.clone()))
            && hash
                == Some(Value::String(sha256_hex(&canonical_json(&Value::Object(
                    body,
                )))));
        if !ok {
            return Some(i);
        }
        prev = object["hash"].as_str().unwrap_or_default().to_string();
    }
    None
}

// ------------------------------------------------------------------ tool authority

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WireArg {
    #[serde(rename = "type")]
    pub kind: String,
    pub description: String,
    #[serde(rename = "maxLength", default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<usize>,
    #[serde(rename = "enum", default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WireArgs {
    #[serde(rename = "type")]
    pub kind: String,
    pub properties: BTreeMap<String, WireArg>,
    pub required: Vec<String>,
    #[serde(rename = "additionalProperties")]
    pub additional_properties: bool,
}

/// `tool_contract` as it travels between runtimes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WireTool {
    pub name: String,
    pub purpose: String,
    pub args: WireArgs,
    pub output: String,
    pub needs: Vec<String>,
    pub effect: Effect,
    pub retry_safe: bool,
    pub approval: Approval,
    pub origin: Origin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<Runtime>,
    pub timeout_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_bytes: Option<usize>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GrantScope {
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub capability: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Actor {
    pub kind: String,
    pub id: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PermissionGrant {
    pub grant_id: String,
    pub scope: GrantScope,
    pub granted_by: Actor,
    pub granted_at_ms: i64,
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
    pub audit_id: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct OperationApproval {
    pub approval_id: String,
    pub call_id: String,
    pub tool: String,
    pub args_sha256: String,
    pub decision: String,
    pub decided_by: Actor,
    pub decided_at_ms: i64,
    pub single_use: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CallProposal {
    pub call_id: String,
    pub tool: String,
    #[serde(default)]
    pub args: Map<String, Value>,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub activity_id: Option<String>,
}

pub fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push(
                (prev[j + 1] + 1)
                    .min(cur[j] + 1)
                    .min(prev[j] + usize::from(ca != *cb)),
            );
        }
        prev = cur;
    }
    prev[b.len()]
}

/// `(path, issue)` pairs, sorted, for a call's arguments.
pub fn arg_problems(args: &WireArgs, values: &Map<String, Value>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for name in &args.required {
        if !values.contains_key(name) {
            out.push((format!("args.{name}"), "missing".to_string()));
        }
    }
    for (name, value) in values {
        let Some(spec) = args.properties.get(name) else {
            out.push((format!("args.{name}"), "unexpected".to_string()));
            continue;
        };
        let ok = match spec.kind.as_str() {
            "string" => value.as_str().is_some_and(|text| {
                spec.max_length
                    .is_none_or(|max| text.chars().count() <= max)
                    && spec
                        .choices
                        .as_ref()
                        .is_none_or(|c| c.iter().any(|x| x == text))
                    && match spec.format.as_deref() {
                        Some("relative_path") => safe_relative_path(text),
                        Some("url") => url_host(text).is_some(),
                        _ => true,
                    }
            }),
            "integer" => value.as_i64().is_some_and(|n| {
                !value.is_f64()
                    && spec.minimum.is_none_or(|m| n >= m)
                    && spec.maximum.is_none_or(|m| n <= m)
            }),
            "boolean" => value.is_boolean(),
            _ => false,
        };
        if !ok {
            out.push((format!("args.{name}"), "bad".to_string()));
        }
    }
    out.sort();
    out
}

/// Permission and operation approval kept apart (tool/1.0).
///
/// - `never`: the tool's needs must be covered by grants (no needs: no
///   permission needed).
/// - `first_use`: needs a grant scoped to this tool; without one the answer
///   is `pending_approval` of kind `permission` (a person's yes becomes a
///   grant).
/// - `always`: needs covered by grants (else `not_permitted`) and an
///   approved, unused approval for this call id, tool and argument hash
///   (else `pending_approval` of kind `operation`). Executing uses it up.
#[derive(Default)]
pub struct Authority {
    tools: BTreeMap<String, WireTool>,
    grants: BTreeMap<String, PermissionGrant>,
    approvals: BTreeMap<String, OperationApproval>,
    consumed: BTreeSet<String>,
}

impl Authority {
    pub fn new(tools: Vec<WireTool>) -> Self {
        Self {
            tools: tools.into_iter().map(|t| (t.name.clone(), t)).collect(),
            ..Self::default()
        }
    }

    pub fn grant(&mut self, grant: PermissionGrant) {
        self.grants.insert(grant.grant_id.clone(), grant);
    }

    pub fn revoke(&mut self, grant_id: &str) {
        self.grants.remove(grant_id);
    }

    pub fn approve(&mut self, approval: OperationApproval) {
        self.approvals
            .insert(approval.approval_id.clone(), approval);
    }

    fn live(&self, now_ms: i64) -> impl Iterator<Item = &PermissionGrant> {
        self.grants
            .values()
            .filter(move |g| g.expires_at_ms.is_none_or(|e| e > now_ms))
    }

    /// What the runtime answers before anything runs, as the fixtures spell it.
    pub fn check(&self, call: &CallProposal, now_ms: i64) -> Value {
        let Some(tool) = self.tools.get(&call.tool) else {
            let best = self
                .tools
                .keys()
                .map(|n| (levenshtein(&call.tool, n), n.clone()))
                .min();
            let did_you_mean = best.filter(|(d, _)| *d <= 3).map(|(_, n)| n);
            return json!({"status": "rejected", "error": "unknown_tool", "did_you_mean": did_you_mean});
        };
        let problems = arg_problems(&tool.args, &call.args);
        if !problems.is_empty() {
            let list: Vec<Value> = problems.into_iter().map(|(p, i)| json!([p, i])).collect();
            return json!({"status": "rejected", "error": "invalid_args", "problems": list});
        }
        let tool_grant = self
            .live(now_ms)
            .find(|g| g.scope.tool.as_deref() == Some(tool.name.as_str()));
        if tool.approval == Approval::FirstUse {
            return match tool_grant {
                None => json!({"status": "pending_approval", "kind": "permission"}),
                Some(g) => json!({"status": "allowed", "covered_by": {"grant_id": g.grant_id}}),
            };
        }
        let host = tool
            .args
            .properties
            .iter()
            .find(|(name, spec)| {
                spec.format.as_deref() == Some("url") && call.args.contains_key(*name)
            })
            .and_then(|(name, _)| call.args[name].as_str().and_then(url_host));
        let mut cover: Option<Value> = tool_grant.map(|g| json!({"grant_id": g.grant_id}));
        if cover.is_none() {
            for capability in &tool.needs {
                let found = self.live(now_ms).find(|g| {
                    g.scope.capability.as_deref() == Some(capability.as_str())
                        && (g.scope.target.is_none() || g.scope.target == host)
                });
                match found {
                    None => {
                        return json!({"status": "rejected", "error": "not_permitted",
                                      "capability": capability, "target": host});
                    }
                    Some(g) => {
                        if cover.is_none() {
                            cover = Some(json!({"grant_id": g.grant_id}));
                        }
                    }
                }
            }
        }
        if tool.approval == Approval::Never {
            let covered_by = cover.unwrap_or_else(|| json!({"no_permission_needed": true}));
            return json!({"status": "allowed", "covered_by": covered_by});
        }
        let hash = args_sha256(&Value::Object(call.args.clone()));
        for (id, a) in &self.approvals {
            if !self.consumed.contains(id)
                && a.call_id == call.call_id
                && a.tool == tool.name
                && a.args_sha256 == hash
                && a.decision == "approved"
                && a.decided_by.kind == "person"
            {
                return json!({"status": "allowed", "covered_by": {"approval_id": id}});
            }
        }
        json!({"status": "pending_approval", "kind": "operation"})
    }

    /// Checks again at execution time and uses up the approval it relied on.
    pub fn execute(&mut self, call: &CallProposal, now_ms: i64) -> Value {
        let result = self.check(call, now_ms);
        if result["status"] != "allowed" {
            return result;
        }
        if let Some(id) = result["covered_by"]["approval_id"].as_str() {
            self.consumed.insert(id.to_string());
        }
        json!({"status": "executed", "covered_by": result["covered_by"]})
    }
}

// ------------------------------------------------------------------ cancellation

/// `POST /v1/cancel` and the request lifecycle (activity/1.0). States:
/// waiting, running, paused, finished. A cancel of a running or paused
/// request takes effect at the next pass boundary.
#[derive(Default)]
pub struct CancelBook {
    state: BTreeMap<String, &'static str>,
    reason: BTreeMap<String, String>,
    stop_pending: BTreeSet<String>,
    pub events: Vec<Value>,
}

impl CancelBook {
    fn event(&mut self, id: &str, event: &str, reason: Option<&str>) {
        let mut e = json!({"request_id": id, "event": event});
        if let Some(r) = reason {
            e["finish_reason"] = json!(r);
        }
        self.events.push(e);
    }

    pub fn submit(&mut self, id: &str) {
        self.state.insert(id.into(), "waiting");
        self.event(id, "queued", None);
    }

    fn move_to(&mut self, id: &str, from: &str, to: &'static str, event: &str) {
        assert_eq!(
            self.state.get(id).copied(),
            Some(from),
            "{id}: {event} from {from}"
        );
        self.state.insert(id.into(), to);
        self.event(id, event, None);
    }

    pub fn admit(&mut self, id: &str) {
        self.move_to(id, "waiting", "running", "admitted");
    }

    pub fn pause(&mut self, id: &str) {
        self.move_to(id, "running", "paused", "paused");
    }

    pub fn resume(&mut self, id: &str) {
        self.move_to(id, "paused", "running", "resumed");
    }

    pub fn finish(&mut self, id: &str, reason: &str) {
        if self.state.get(id).copied() == Some("finished") {
            return;
        }
        let reason = if self.stop_pending.remove(id) {
            "cancelled"
        } else {
            reason
        };
        self.state.insert(id.into(), "finished");
        self.reason.insert(id.into(), reason.into());
        self.event(id, "finished", Some(reason));
    }

    pub fn boundary(&mut self, id: &str) {
        if self.stop_pending.contains(id) {
            self.finish(id, "cancelled");
        }
    }

    pub fn cancel(&mut self, id: &str) -> Value {
        match self.state.get(id).copied() {
            None => json!({"request_id": id, "result": "unknown", "state_before": null}),
            Some("waiting") => {
                self.finish(id, "cancelled");
                json!({"request_id": id, "result": "completed", "state_before": "waiting"})
            }
            Some(st @ ("running" | "paused")) => {
                self.stop_pending.insert(id.into());
                json!({"request_id": id, "result": "accepted", "state_before": st})
            }
            Some(_) => json!({"request_id": id, "result": "too_late", "state_before": "finished",
                              "final_reason": self.reason[id]}),
        }
    }
}

// ------------------------------------------------------------------ eval and capability

/// Problems with an eval/1.0 report the schema can't see (empty = consistent).
pub fn eval_consistent(report: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut tally: BTreeMap<&str, u64> = [("exact", 0), ("near_tie", 0), ("genuine", 0)].into();
    for (i, split) in report["splits"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let class = split["class"].as_str().unwrap_or_default();
        if let Some(n) = tally.get_mut(class) {
            *n += 1;
        }
        if class != "exact" {
            let (diff, line) = (
                split["diff"].as_f64().unwrap_or(f64::NAN),
                split["line"].as_f64().unwrap_or(f64::NAN),
            );
            let want = if diff < line { "near_tie" } else { "genuine" };
            if class != want {
                out.push(format!(
                    "splits[{i}]: diff {diff} vs line {line} is {want}, not {class}"
                ));
            }
            if split["baseline_token"] == split["candidate_token"] {
                out.push(format!("splits[{i}]: a split needs two different tokens"));
            }
        }
    }
    for (class, n) in tally {
        if report["counts"][class].as_u64() != Some(n) {
            out.push(format!("counts.{class} != tally {n}"));
        }
    }
    out
}

pub fn profile_fresh(profile: &Value, now_ms: i64) -> bool {
    let generated = profile["generated_at_ms"].as_i64().unwrap_or(i64::MAX);
    let ttl = profile["ttl_ms"].as_i64().unwrap_or(0);
    now_ms < generated.saturating_add(ttl)
}

// ------------------------------------------------------------------ wire mapping

/// The shared class name (activity/1.0) of a phone activity class.
pub fn class_name(class: ActivityClass) -> &'static str {
    match class {
        ActivityClass::DirectInteraction => "direct",
        ActivityClass::Participation => "participate",
        ActivityClass::Understanding => "understand",
        ActivityClass::MemoryMaintenance => "consolidate",
        ActivityClass::Research => "research",
    }
}

/// Free text with no `maxLength` on the wire gets this cap on the phone.
pub const DEFAULT_MAX_CHARS: usize = 4096;
/// The phone's output cap when the wire contract doesn't set one.
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 65536;

impl ToolContract {
    /// The shared tool/1.0 shape (arguments as the portable JSON Schema subset).
    pub fn to_wire(&self) -> WireTool {
        let mut properties = BTreeMap::new();
        for spec in &self.args {
            let mut arg = WireArg {
                kind: "string".into(),
                description: spec.description.clone(),
                max_length: None,
                choices: None,
                format: None,
                minimum: None,
                maximum: None,
            };
            match &spec.kind {
                ArgKind::Text { max_chars } => arg.max_length = Some(*max_chars),
                ArgKind::Integer { min, max } => {
                    arg.kind = "integer".into();
                    arg.minimum = Some(*min);
                    arg.maximum = Some(*max);
                }
                ArgKind::Boolean => arg.kind = "boolean".into(),
                ArgKind::Choice { options } => arg.choices = Some(options.clone()),
                ArgKind::Path => arg.format = Some("relative_path".into()),
                ArgKind::Url => arg.format = Some("url".into()),
            }
            properties.insert(spec.name.clone(), arg);
        }
        WireTool {
            name: self.name.clone(),
            purpose: self.purpose.clone(),
            args: WireArgs {
                kind: "object".into(),
                properties,
                required: self
                    .args
                    .iter()
                    .filter(|a| a.required)
                    .map(|a| a.name.clone())
                    .collect(),
                additional_properties: false,
            },
            output: self.output.clone(),
            needs: self
                .needs
                .iter()
                .map(|c| {
                    serde_json::to_value(c)
                        .ok()
                        .and_then(|v| v.as_str().map(String::from))
                        .unwrap_or_default()
                })
                .collect(),
            effect: self.effect,
            retry_safe: self.retry_safe,
            approval: self.approval,
            origin: self.origin,
            runtime: Some(self.runtime),
            timeout_ms: self.timeout_ms,
            max_output_bytes: Some(self.max_output_bytes),
        }
    }

    /// A phone contract from the shared shape. Fails on a capability the
    /// phone doesn't have (e.g. `discord_moderate`) or an argument outside
    /// the portable subset. A missing runtime means `remote`.
    pub fn from_wire(wire: &WireTool) -> Result<ToolContract, String> {
        let mut needs = Vec::new();
        for name in &wire.needs {
            let cap: Capability = serde_json::from_value(json!(name))
                .map_err(|_| format!("capability {name} does not exist on the phone"))?;
            needs.push(cap);
        }
        let mut args = Vec::new();
        for (name, a) in &wire.args.properties {
            let kind = match (a.kind.as_str(), a.format.as_deref(), &a.choices) {
                ("string", Some("relative_path"), None) => ArgKind::Path,
                ("string", Some("url"), None) => ArgKind::Url,
                ("string", None, Some(options)) => ArgKind::Choice {
                    options: options.clone(),
                },
                ("string", None, None) => ArgKind::Text {
                    max_chars: a.max_length.unwrap_or(DEFAULT_MAX_CHARS),
                },
                ("integer", None, None) => ArgKind::Integer {
                    min: a.minimum.unwrap_or(i64::MIN),
                    max: a.maximum.unwrap_or(i64::MAX),
                },
                ("boolean", None, None) => ArgKind::Boolean,
                _ => return Err(format!("argument {name} is outside the portable subset")),
            };
            args.push(ArgSpec {
                name: name.clone(),
                kind,
                required: wire.args.required.contains(name),
                description: a.description.clone(),
            });
        }
        Ok(ToolContract {
            name: wire.name.clone(),
            purpose: wire.purpose.clone(),
            args,
            output: wire.output.clone(),
            needs,
            effect: wire.effect,
            retry_safe: wire.retry_safe,
            approval: wire.approval,
            runtime: wire.runtime.unwrap_or(Runtime::Remote),
            origin: wire.origin,
            timeout_ms: wire.timeout_ms,
            max_output_bytes: wire.max_output_bytes.unwrap_or(DEFAULT_MAX_OUTPUT_BYTES),
        })
    }
}
