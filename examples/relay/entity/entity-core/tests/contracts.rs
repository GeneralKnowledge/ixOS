//! Rust conformance with the shared contracts (1060 repo `experiments/contracts/`, copied into `contracts/` by
//! `sync_to_ixos.sh`). The same fixtures drive the Python tests there; both must give the same answers.
//!
//! 1. The fixture set is the one `VERSIONS.json` names (no local edits, no stale copy).
//! 2. Every schema case is accepted or refused as it says, by a validator for the same JSON Schema subset as
//!    `validator.py` (and it refuses any other keyword).
//! 3. Every scenario (authority, cancellation, audit chain, hashing, freshness, eval rule) gives the pinned answer
//!    from `entity_core::contract`.
//! 4. The phone's own types agree: tool contracts convert to and from the wire shape, and the phone's activity
//!    classes are names on the shared list.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use entity_core::activity::ActivityClass;
use entity_core::contract::{
    args_sha256, audit_verify, canonical_json, class_name, eval_consistent, profile_fresh,
    sha256_hex, Authority, CallProposal, CancelBook, OperationApproval, PermissionGrant, WireTool,
};
use entity_core::tools::{Registry, ToolContract};
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("contracts")
}

fn load(p: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(p).unwrap())
        .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn json_files(dir: &Path, base: &Path, out: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            json_files(&p, base, out);
        } else if p.extension().is_some_and(|e| e == "json") {
            out.push(
                p.strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
        }
    }
}

// ------------------------------------------------------------------ schema subset validator

const KNOWN: &[&str] = &[
    "$id",
    "title",
    "description",
    "$defs",
    "type",
    "enum",
    "const",
    "properties",
    "required",
    "additionalProperties",
    "minProperties",
    "pattern",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "items",
    "minItems",
    "allOf",
    "anyOf",
    "oneOf",
    "not",
    "$ref",
    "format",
];

struct Schemas {
    docs: BTreeMap<String, Value>,
}

fn is_type(v: &Value, t: &str) -> bool {
    match t {
        "null" => v.is_null(),
        "boolean" => v.is_boolean(),
        "integer" => {
            v.is_i64() || v.is_u64() || v.as_f64().is_some_and(|f| f.fract() == 0.0 && !v.is_f64())
        }
        "number" => v.is_number(),
        "string" => v.is_string(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        other => panic!("unknown type {other}"),
    }
}

/// JSON equality where 1 == 1.0.
fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_eq(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
        }
        _ => a == b,
    }
}

impl Schemas {
    fn load(dir: &Path) -> Self {
        let mut docs = BTreeMap::new();
        for entry in fs::read_dir(dir).unwrap() {
            let p = entry.unwrap().path();
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            if name.ends_with(".schema.json") {
                let doc = load(&p);
                audit(&doc, &name);
                docs.insert(name, doc);
            }
        }
        Self { docs }
    }

    fn resolve(&self, reference: &str, base: &str) -> (&Value, String) {
        let (file, frag) = reference.split_once('#').unwrap_or((reference, ""));
        let file = if file.is_empty() {
            base.to_string()
        } else {
            file.to_string()
        };
        let mut node = &self.docs[&file];
        for part in frag.split('/').filter(|p| !p.is_empty()) {
            node = &node[part];
        }
        (node, file)
    }

    fn errors(&self, reference: &str, value: &Value) -> Vec<String> {
        let (schema, base) = self.resolve(reference, "");
        let mut out = Vec::new();
        self.check(schema, value, "$", &base, &mut out);
        out
    }

    fn ok(&self, s: &Value, v: &Value, base: &str) -> bool {
        let mut o = Vec::new();
        self.check(s, v, "$", base, &mut o);
        o.is_empty()
    }

    fn check(&self, s: &Value, v: &Value, path: &str, base: &str, out: &mut Vec<String>) {
        if let Some(r) = s.get("$ref").and_then(Value::as_str) {
            let (t, b) = self.resolve(r, base);
            self.check(t, v, path, &b, out);
        }
        if let Some(t) = s.get("type") {
            let types: Vec<&str> = match t {
                Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
                Value::String(x) => vec![x.as_str()],
                _ => panic!("bad type"),
            };
            if !types.iter().any(|t| is_type(v, t)) {
                out.push(format!("{path}: expected {}", types.join("|")));
                return;
            }
        }
        if let Some(c) = s.get("const") {
            if !json_eq(v, c) {
                out.push(format!("{path}: must be {c}"));
            }
        }
        if let Some(e) = s.get("enum").and_then(Value::as_array) {
            if !e.iter().any(|x| json_eq(v, x)) {
                out.push(format!("{path}: not in enum"));
            }
        }
        if let Some(text) = v.as_str() {
            if let Some(p) = s.get("pattern").and_then(Value::as_str) {
                if !Regex::new(p).unwrap().is_match(text) {
                    out.push(format!("{path}: does not match {p}"));
                }
            }
            let n = text.chars().count() as u64;
            if s.get("minLength")
                .and_then(Value::as_u64)
                .is_some_and(|m| n < m)
            {
                out.push(format!("{path}: too short"));
            }
            if s.get("maxLength")
                .and_then(Value::as_u64)
                .is_some_and(|m| n > m)
            {
                out.push(format!("{path}: too long"));
            }
        }
        if let Some(x) = v.as_f64().filter(|_| v.is_number()) {
            if s.get("minimum")
                .and_then(Value::as_f64)
                .is_some_and(|m| x < m)
            {
                out.push(format!("{path}: below minimum"));
            }
            if s.get("maximum")
                .and_then(Value::as_f64)
                .is_some_and(|m| x > m)
            {
                out.push(format!("{path}: above maximum"));
            }
            if s.get("exclusiveMinimum")
                .and_then(Value::as_f64)
                .is_some_and(|m| x <= m)
            {
                out.push(format!("{path}: not above exclusiveMinimum"));
            }
        }
        if let Some(items) = v.as_array() {
            if s.get("minItems")
                .and_then(Value::as_u64)
                .is_some_and(|m| (items.len() as u64) < m)
            {
                out.push(format!("{path}: too few items"));
            }
            if let Some(is) = s.get("items") {
                for (i, x) in items.iter().enumerate() {
                    self.check(is, x, &format!("{path}[{i}]"), base, out);
                }
            }
        }
        if let Some(obj) = v.as_object() {
            if s.get("minProperties")
                .and_then(Value::as_u64)
                .is_some_and(|m| (obj.len() as u64) < m)
            {
                out.push(format!("{path}: too few properties"));
            }
            for k in s
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let k = k.as_str().unwrap();
                if !obj.contains_key(k) {
                    out.push(format!("{path}.{k}: missing"));
                }
            }
            let props = s.get("properties").and_then(Value::as_object);
            for (k, x) in obj {
                match props.and_then(|p| p.get(k)) {
                    Some(ps) => self.check(ps, x, &format!("{path}.{k}"), base, out),
                    None => match s.get("additionalProperties") {
                        Some(Value::Bool(false)) => out.push(format!("{path}.{k}: unexpected")),
                        Some(ap @ Value::Object(_)) => {
                            self.check(ap, x, &format!("{path}.{k}"), base, out)
                        }
                        _ => {}
                    },
                }
            }
        }
        for sub in s
            .get("allOf")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            self.check(sub, v, path, base, out);
        }
        if let Some(any) = s.get("anyOf").and_then(Value::as_array) {
            if !any.iter().any(|sub| self.ok(sub, v, base)) {
                out.push(format!("{path}: matches none of anyOf"));
            }
        }
        if let Some(one) = s.get("oneOf").and_then(Value::as_array) {
            let n = one.iter().filter(|sub| self.ok(sub, v, base)).count();
            if n != 1 {
                out.push(format!("{path}: matches {n} of oneOf"));
            }
        }
        if let Some(not) = s.get("not") {
            if self.ok(not, v, base) {
                out.push(format!("{path}: matches a forbidden shape"));
            }
        }
    }
}

/// Refuses keywords outside the shared subset, as validator.py does.
fn audit(s: &Value, at: &str) {
    let Some(obj) = s.as_object() else { return };
    for (k, v) in obj {
        assert!(KNOWN.contains(&k.as_str()), "{at}: unsupported keyword {k}");
        match k.as_str() {
            "properties" | "$defs" => {
                for (kk, vv) in v.as_object().unwrap() {
                    audit(vv, &format!("{at}/{k}/{kk}"));
                }
            }
            "items" | "not" | "additionalProperties" if v.is_object() => {
                audit(v, &format!("{at}/{k}"))
            }
            "allOf" | "anyOf" | "oneOf" => {
                for (i, vv) in v.as_array().unwrap().iter().enumerate() {
                    audit(vv, &format!("{at}/{k}/{i}"));
                }
            }
            _ => {}
        }
    }
}

// ------------------------------------------------------------------ tests

fn schemas() -> Schemas {
    Schemas::load(&root().join("schemas"))
}

fn schema_cases() -> Vec<(String, Value)> {
    let fix = root().join("fixtures");
    let mut files = Vec::new();
    json_files(&fix, &fix, &mut files);
    files.sort();
    files
        .into_iter()
        .filter(|f| !f.starts_with("scenarios/"))
        .map(|f| {
            let v = load(&fix.join(&f));
            (f, v)
        })
        .collect()
}

fn scenarios(kind: &str) -> Vec<(String, Value)> {
    let dir = root().join("fixtures/scenarios");
    let mut out: Vec<(String, Value)> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().to_string(),
                load(&p),
            )
        })
        .filter(|(_, v)| v["kind"] == kind)
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(!out.is_empty(), "no {kind} scenarios");
    out
}

#[test]
fn fixtures_are_the_versioned_set() {
    let fix = root().join("fixtures");
    let mut files = Vec::new();
    json_files(&fix, &fix, &mut files);
    files.sort();
    let mut h = Sha256::new();
    for rel in &files {
        h.update(rel.as_bytes());
        h.update(b"\n");
        h.update(fs::read(fix.join(rel)).unwrap());
        h.update(b"\n");
    }
    let got: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let versions = load(&root().join("VERSIONS.json"));
    assert_eq!(
        got,
        versions["fixtures_sha256"].as_str().unwrap(),
        "fixtures differ from VERSIONS.json: re-run sync_to_ixos.sh"
    );
    for (name, c) in versions["contracts"].as_object().unwrap() {
        let p = root().join(format!("schemas/{name}.schema.json"));
        let digest: String = Sha256::digest(fs::read(&p).unwrap())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            digest,
            c["sha256"].as_str().unwrap(),
            "{name}: schema differs from VERSIONS.json"
        );
        let title = load(&p)["title"].as_str().unwrap().to_string();
        assert!(
            title.starts_with(&format!("{name}/{}:", c["version"].as_str().unwrap())),
            "{name}: {title}"
        );
    }
}

#[test]
fn schema_cases_accept_and_refuse_as_labelled() {
    let s = schemas();
    let cases = schema_cases();
    assert!(cases.len() >= 60, "only {} cases", cases.len());
    for (name, c) in cases {
        let errs = s.errors(c["def"].as_str().unwrap(), &c["value"]);
        if c["valid"] == true {
            assert!(
                errs.is_empty(),
                "{name} should pass ({}): {errs:?}",
                c["why"]
            );
        } else {
            assert!(!errs.is_empty(), "{name} should be refused: {}", c["why"]);
        }
    }
}

#[test]
fn authority_scenarios() {
    let s = schemas();
    for (name, sc) in scenarios("authority") {
        let tools: Vec<WireTool> = serde_json::from_value(sc["tools"].clone()).unwrap();
        let mut a = Authority::new(tools);
        for (i, step) in sc["steps"].as_array().unwrap().iter().enumerate() {
            let now = step["now_ms"].as_i64().unwrap();
            let at = format!("{name} step {i} {} {}", step["do"], step["note"]);
            match step["do"].as_str().unwrap() {
                "grant" => {
                    assert!(s
                        .errors("tool.schema.json#/$defs/permission_grant", &step["grant"])
                        .is_empty());
                    a.grant(
                        serde_json::from_value::<PermissionGrant>(step["grant"].clone()).unwrap(),
                    );
                }
                "revoke" => a.revoke(step["grant_id"].as_str().unwrap()),
                "approve" => {
                    assert!(s
                        .errors("tool.schema.json#/$defs/approval", &step["approval"])
                        .is_empty());
                    a.approve(
                        serde_json::from_value::<OperationApproval>(step["approval"].clone())
                            .unwrap(),
                    );
                }
                "propose" => {
                    let call: CallProposal = serde_json::from_value(step["call"].clone()).unwrap();
                    assert_eq!(a.check(&call, now), step["expect"], "{at}");
                }
                "execute" => {
                    let call: CallProposal = serde_json::from_value(step["call"].clone()).unwrap();
                    assert_eq!(a.execute(&call, now), step["expect"], "{at}");
                }
                other => panic!("{at}: unknown step {other}"),
            }
        }
    }
}

#[test]
fn cancel_scenarios() {
    let s = schemas();
    for (name, sc) in scenarios("cancel") {
        let mut b = CancelBook::default();
        for (i, step) in sc["steps"].as_array().unwrap().iter().enumerate() {
            let id = step["request_id"].as_str().unwrap();
            match step["do"].as_str().unwrap() {
                "submit" => b.submit(id),
                "admit" => b.admit(id),
                "pause" => b.pause(id),
                "resume" => b.resume(id),
                "boundary" => b.boundary(id),
                "finish" => b.finish(id, step["reason"].as_str().unwrap()),
                "cancel" => {
                    let r = b.cancel(id);
                    assert_eq!(r, step["expect"], "{name} step {i}");
                    assert!(s
                        .errors("activity.schema.json#/$defs/cancel_response", &r)
                        .is_empty());
                }
                other => panic!("unknown step {other}"),
            }
        }
        assert_eq!(Value::Array(b.events.clone()), sc["final_events"], "{name}");
    }
}

#[test]
fn audit_chains() {
    for (_, sc) in scenarios("audit") {
        for ch in sc["chains"].as_array().unwrap() {
            let records = ch["records"].as_array().unwrap();
            let want = ch["first_bad"].as_u64().map(|n| n as usize);
            assert_eq!(audit_verify(records), want, "{}", ch["name"]);
        }
    }
}

#[test]
fn hashing_matches_python_byte_for_byte() {
    for (_, sc) in scenarios("hashing") {
        for c in sc["cases"].as_array().unwrap() {
            assert_eq!(
                canonical_json(&c["value"]),
                c["canonical"].as_str().unwrap()
            );
            assert_eq!(
                sha256_hex(c["canonical"].as_str().unwrap()),
                c["sha256"].as_str().unwrap()
            );
            assert_eq!(args_sha256(&c["value"]), c["sha256"].as_str().unwrap());
        }
    }
}

#[test]
fn profiles_go_stale() {
    for (_, sc) in scenarios("freshness") {
        for c in sc["checks"].as_array().unwrap() {
            assert_eq!(
                profile_fresh(&sc["profile"], c["now_ms"].as_i64().unwrap()),
                c["fresh"] == true
            );
        }
    }
}

#[test]
fn eval_rule() {
    for (_, sc) in scenarios("eval") {
        for r in sc["reports"].as_array().unwrap() {
            assert_eq!(
                eval_consistent(&r["report"]).is_empty(),
                r["consistent"] == true,
                "{:?}",
                eval_consistent(&r["report"])
            );
        }
    }
}

#[test]
fn phone_tool_contracts_speak_the_wire_shape() {
    let s = schemas();
    let mut converted = 0;
    for (name, c) in schema_cases() {
        if c["def"] != "tool.schema.json#/$defs/tool_contract" || c["valid"] != true {
            continue;
        }
        let wire: WireTool =
            serde_json::from_value(c["value"].clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
        match ToolContract::from_wire(&wire) {
            Ok(contract) => {
                converted += 1;
                let back = serde_json::to_value(contract.to_wire()).unwrap();
                assert!(
                    s.errors("tool.schema.json#/$defs/tool_contract", &back)
                        .is_empty(),
                    "{name}: {back}"
                );
                let mut r = Registry::new();
                assert_eq!(r.register(contract.clone()), Ok(()), "{name}");
                assert_eq!(
                    ToolContract::from_wire(&contract.to_wire()),
                    Ok(contract),
                    "{name}: phone -> wire -> phone"
                );
            }
            Err(e) => assert!(e.contains("does not exist on the phone"), "{name}: {e}"),
        }
    }
    assert!(converted >= 3, "only {converted} contracts converted");
}

#[test]
fn phone_activity_classes_are_on_the_shared_list() {
    let s = schemas();
    for class in [
        ActivityClass::DirectInteraction,
        ActivityClass::Participation,
        ActivityClass::Understanding,
        ActivityClass::MemoryMaintenance,
        ActivityClass::Research,
    ] {
        let v = Value::String(class_name(class).into());
        assert!(
            s.errors("common.schema.json#/$defs/activity_class", &v)
                .is_empty(),
            "{v}"
        );
    }
}
