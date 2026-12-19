//! BBW's published records as the app sees them, read from API v1 JSON
//! (GeneralKnowledge/1060 `bbw/api/API.md`). Parsing is lenient: a field the
//! app doesn't know is ignored and a missing one takes its empty value, so
//! additive API changes never break an installed app.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Category {
    pub id: String,
    pub name: String,
    /// The short name for navigation ("Politics").
    pub nav: String,
    pub description: String,
    /// Shown in the main subject list (transport and society are secondary).
    pub main_nav: bool,
}

#[derive(uniffi::Enum, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum AreaKind {
    Uk,
    Nation,
    Region,
    Other,
}

#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Area {
    pub id: String,
    pub name: String,
    pub kind: AreaKind,
    pub parent: Option<String>,
}

/// One line in a feed: a story BBW knows about, checked or waiting.
#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StoryCard {
    pub id: String,
    pub headline: String,
    pub bbw_headline: Option<String>,
    pub source_name: String,
    /// awaiting_analysis, under_review, published, insufficient_evidence, withheld, failed
    pub audit_status: String,
    pub primary_category: Option<String>,
    pub categories: Vec<String>,
    pub areas: Vec<String>,
    pub places: Vec<String>,
    pub demo: bool,
    /// Set when BBW has published an analysis.
    pub article_id: Option<String>,
    /// ISO 8601: the analysis's publication time, or when BBW first saw the story.
    pub time: String,
    pub read_minutes: Option<u32>,
}

#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct BbwSentence {
    pub text: String,
    /// Claim ids and evidence ids the sentence rests on.
    pub from: Vec<String>,
}

#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub id: String,
    pub text: String,
    /// fact, attributed, prediction, framing ...
    pub kind: String,
    pub attributed_to: Option<String>,
}

#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub id: String,
    /// evidence, context, language ...
    pub assessment: String,
    /// "problem" or "credit": BBW says when the original got it right.
    pub polarity: String,
    pub excerpt: Option<String>,
    pub finding: String,
    pub suggested: Option<String>,
    /// SUPPORTED, REFUTED, NOT_ENOUGH_INFO, CONFLICTING, or none.
    pub label: Option<String>,
    pub severity: Option<String>,
    pub confidence: Option<String>,
    /// evidence, text (the article's own wording), interpretation
    pub basis: Option<String>,
    pub uncertain: Option<String>,
    pub evidence_ids: Vec<String>,
    /// upheld, weakened, overturned
    pub skeptic_verdict: Option<String>,
    pub skeptic_argument: Option<String>,
}

#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EvidenceUse {
    pub claim_id: String,
    pub label: String,
    /// A verbatim passage from the fetched document.
    pub snippet: String,
    pub note: String,
}

#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EvidenceDoc {
    pub id: String,
    pub url: String,
    pub title: String,
    pub kind: String,
    pub authority: String,
    pub doc_date: Option<String>,
    pub fetched_at: String,
    pub sha256: String,
    pub uses: Vec<EvidenceUse>,
}

#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    pub rev: u32,
    pub time: String,
    pub status: String,
    pub reason: String,
}

/// One published BBW analysis: the original (headline and link only), BBW's
/// version, the claims, the findings with the Skeptic's verdicts, and the
/// evidence with its provenance.
#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Article {
    pub id: String,
    pub rev: u32,
    pub demo: bool,
    pub audit_status: String,
    pub status: String,
    pub published_at: String,
    pub read_minutes: Option<u32>,
    pub primary_category: Option<String>,
    pub secondary_categories: Vec<String>,
    pub areas: Vec<String>,
    pub places: Vec<String>,
    pub source_name: String,
    pub original_headline: String,
    pub original_url: String,
    pub bbw_headline: String,
    pub sentences: Vec<BbwSentence>,
    pub claims: Vec<Claim>,
    pub findings: Vec<Finding>,
    pub evidence: Vec<EvidenceDoc>,
    pub revisions: Vec<Revision>,
    pub checkworthy_claims: u32,
    pub claims_with_evidence: u32,
}

#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct InvestigationStory {
    pub id: String,
    pub original_headline: String,
    pub bbw_headline: String,
    pub audit_status: String,
    pub areas: Vec<String>,
    pub problems: u32,
    pub credits: u32,
}

/// A deeper look at one or more published analyses (not a subject).
#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Investigation {
    pub id: String,
    pub title: String,
    pub question: String,
    pub primary_category: Option<String>,
    pub areas: Vec<String>,
    pub demo: bool,
    pub published_at: String,
    pub stories: Vec<InvestigationStory>,
}

// --- parsing -----------------------------------------------------------------------------

fn s(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn opt(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|x| !x.is_empty())
        .map(str::to_string)
}

fn list(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn num(v: &Value, k: &str) -> Option<u32> {
    v.get(k)
        .and_then(Value::as_u64)
        .map(|n| n.min(u32::MAX as u64) as u32)
}

fn items<'a>(v: &'a Value, k: &str) -> impl Iterator<Item = &'a Value> {
    v.get(k).and_then(Value::as_array).into_iter().flatten()
}

/// A list endpoint answers `{"items": [...]}`; the static exports are bare arrays.
pub fn item_list(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        other => other
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    }
}

pub fn category(v: &Value) -> Category {
    Category {
        id: s(v, "id"),
        name: s(v, "name"),
        nav: opt(v, "nav").unwrap_or_else(|| s(v, "name")),
        description: s(v, "description"),
        main_nav: v.get("main_nav").and_then(Value::as_bool).unwrap_or(true),
    }
}

pub fn area(v: &Value) -> Area {
    Area {
        id: s(v, "id"),
        name: s(v, "name"),
        kind: match v.get("kind").and_then(Value::as_str) {
            Some("uk") => AreaKind::Uk,
            Some("nation") => AreaKind::Nation,
            Some("region") => AreaKind::Region,
            _ => AreaKind::Other,
        },
        parent: opt(v, "parent"),
    }
}

pub fn story_card(v: &Value) -> StoryCard {
    let analysis = v.get("analysis").cloned().unwrap_or(Value::Null);
    StoryCard {
        id: s(v, "id"),
        headline: s(v, "headline"),
        bbw_headline: analysis
            .get("bbw")
            .and_then(|b| b.get("headline"))
            .and_then(Value::as_str)
            .map(str::to_string),
        source_name: v.get("source").map(|x| s(x, "name")).unwrap_or_default(),
        audit_status: opt(v, "audit_status").unwrap_or_else(|| "awaiting_analysis".into()),
        primary_category: opt(v, "primary_category"),
        categories: list(v, "categories"),
        areas: list(v, "areas"),
        places: list(v, "places"),
        demo: v.get("demo").and_then(Value::as_bool).unwrap_or(false),
        article_id: opt(v, "article"),
        time: opt(&analysis, "published_at")
            .or_else(|| opt(v, "sort_time"))
            .unwrap_or_else(|| s(v, "first_seen")),
        read_minutes: num(&analysis, "read_minutes"),
    }
}

pub fn article(v: &Value) -> Article {
    let cls = v.get("classification").cloned().unwrap_or(Value::Null);
    let original = v.get("original").cloned().unwrap_or(Value::Null);
    let bbw = v.get("bbw").cloned().unwrap_or(Value::Null);
    let coverage = v.get("coverage").cloned().unwrap_or(Value::Null);
    Article {
        id: s(v, "id"),
        rev: num(v, "rev").unwrap_or(1),
        demo: v.get("demo").and_then(Value::as_bool).unwrap_or(false),
        audit_status: s(v, "audit_status"),
        status: s(v, "status"),
        published_at: s(v, "published_at"),
        read_minutes: num(v, "read_minutes"),
        primary_category: opt(&cls, "primary_category"),
        secondary_categories: list(&cls, "secondary_categories"),
        areas: list(&cls, "areas"),
        places: list(&cls, "places"),
        source_name: v.get("source").map(|x| s(x, "name")).unwrap_or_default(),
        original_headline: s(&original, "headline"),
        original_url: s(&original, "url"),
        bbw_headline: s(&bbw, "headline"),
        sentences: items(&bbw, "sentences")
            .map(|x| BbwSentence {
                text: s(x, "text"),
                from: list(x, "from"),
            })
            .collect(),
        claims: items(v, "claims")
            .map(|c| Claim {
                id: s(c, "id"),
                text: s(c, "text"),
                kind: s(c, "type"),
                attributed_to: opt(c, "attributed_to"),
            })
            .collect(),
        findings: items(v, "findings")
            .map(|f| {
                let sk = f.get("skeptic").cloned().unwrap_or(Value::Null);
                Finding {
                    id: s(f, "id"),
                    assessment: s(f, "assessment"),
                    polarity: s(f, "polarity"),
                    excerpt: opt(f, "excerpt"),
                    finding: s(f, "finding"),
                    suggested: opt(f, "suggested"),
                    label: opt(f, "label"),
                    severity: opt(f, "severity"),
                    confidence: opt(f, "confidence"),
                    basis: opt(f, "basis"),
                    uncertain: opt(f, "uncertain"),
                    evidence_ids: list(f, "evidence"),
                    skeptic_verdict: opt(&sk, "verdict"),
                    skeptic_argument: opt(&sk, "argument"),
                }
            })
            .collect(),
        evidence: items(v, "evidence")
            .map(|e| EvidenceDoc {
                id: s(e, "id"),
                url: s(e, "url"),
                title: s(e, "title"),
                kind: s(e, "kind"),
                authority: s(e, "authority"),
                doc_date: opt(e, "doc_date"),
                fetched_at: s(e, "fetched_at"),
                sha256: s(e, "sha256"),
                uses: items(e, "uses")
                    .map(|u| EvidenceUse {
                        claim_id: s(u, "claim"),
                        label: s(u, "label"),
                        snippet: s(u, "snippet"),
                        note: s(u, "note"),
                    })
                    .collect(),
            })
            .collect(),
        revisions: items(v, "revisions")
            .map(|r| Revision {
                rev: num(r, "rev").unwrap_or(1),
                time: s(r, "t"),
                status: s(r, "status"),
                reason: s(r, "reason"),
            })
            .collect(),
        checkworthy_claims: num(&coverage, "worthy").unwrap_or(0),
        claims_with_evidence: num(&coverage, "with_evidence").unwrap_or(0),
    }
}

pub fn investigation(v: &Value) -> Investigation {
    Investigation {
        id: s(v, "id"),
        title: s(v, "title"),
        question: s(v, "question"),
        primary_category: opt(v, "primary_category"),
        areas: list(v, "areas"),
        demo: v.get("demo").and_then(Value::as_bool).unwrap_or(false),
        published_at: s(v, "published_at"),
        stories: items(v, "stories")
            .map(|x| InvestigationStory {
                id: s(x, "id"),
                original_headline: s(x, "original_headline"),
                bbw_headline: s(x, "bbw_headline"),
                audit_status: s(x, "audit_status"),
                areas: list(x, "areas"),
                problems: num(x, "problems").unwrap_or(0),
                credits: num(x, "credits").unwrap_or(0),
            })
            .collect(),
    }
}
