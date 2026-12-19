//! BBW (British Broadcasting Watch) on iPhone: the app's Rust core.
//!
//! It owns everything that isn't presentation: reading BBW's API v1 (or the
//! bundled fictional demo when no server is set), the offline copy of what was
//! last read, saved stories, follows, and dispute drafts. The SwiftUI host in
//! `Sources/AppHost` only presents it. The newsroom itself (the Python agents)
//! lives in GeneralKnowledge/1060 and is never part of the app.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use forge_app::{Cancellation, DataDirectory, ErrorKind, OpenError, Published, Runtime, Stopped};
use forge_net::{HttpClient, NetError, Request, UreqClient};
use forge_runtime::now_ms;
use forge_storage::{JsonFile, StorageError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod model;
pub use model::*;

uniffi::setup_scaffolding!();

pub use forge_native as native;

forge_runtime::log_export!();

const LOCAL_VERSION: u32 = 1;
const CACHE_VERSION: u32 = 1;
/// The fictional demo publication, generated in GeneralKnowledge/1060 by
/// `bbw/scripts/sync_ixos.py` from the same exports the website reads.
const DEMO: &str = include_str!("../fixtures/demo.json");

#[derive(uniffi::Error, thiserror::Error, Clone, Debug, PartialEq, Eq)]
pub enum AppError {
    /// `field` names the input that was refused (for the form), `reason` says why.
    #[error("invalid {field}: {reason}")]
    InvalidInput { field: String, reason: String },
    #[error("not found: {what}")]
    NotFound { what: String },
    #[error("the BBW server answered {status}")]
    Server { status: u16 },
    #[error("the BBW server sent something the app can't read: {reason}")]
    BadResponse { reason: String },
    #[error("storage error: {reason}")]
    Storage { reason: String },
    #[error("BBW is open in another copy of the app")]
    InUse,
    #[error("offline: {reason}")]
    Offline { reason: String },
    #[error("certificate rejected: {reason}")]
    Certificate { reason: String },
    #[error("request timed out")]
    Timeout,
    #[error("network error: {reason}")]
    Network { reason: String },
    #[error("cancelled")]
    Cancelled,
    #[error("interrupted: the app went to the background")]
    Interrupted,
    #[error("the app has been shut down")]
    ShutDown,
}

fn invalid(field: &str, reason: &str) -> AppError {
    AppError::InvalidInput {
        field: field.into(),
        reason: reason.into(),
    }
}

impl From<Stopped> for AppError {
    fn from(stopped: Stopped) -> Self {
        match stopped.kind {
            ErrorKind::Interrupted => Self::Interrupted,
            ErrorKind::ShutDown => Self::ShutDown,
            _ => Self::Cancelled,
        }
    }
}

impl From<StorageError> for AppError {
    fn from(err: StorageError) -> Self {
        Self::Storage {
            reason: err.to_string(),
        }
    }
}

impl From<OpenError> for AppError {
    fn from(err: OpenError) -> Self {
        match err {
            OpenError::InUse { .. } => Self::InUse,
            other => Self::Storage {
                reason: other.to_string(),
            },
        }
    }
}

impl From<NetError> for AppError {
    fn from(err: NetError) -> Self {
        match err {
            NetError::InvalidRequest { reason } => invalid("server", &reason),
            NetError::Offline { reason } => Self::Offline { reason },
            NetError::Certificate { reason } => Self::Certificate { reason },
            NetError::Timeout => Self::Timeout,
            NetError::Cancelled => Self::Cancelled,
            other => Self::Network {
                reason: other.to_string(),
            },
        }
    }
}

#[uniffi::export]
pub fn app_error_kind(error: AppError) -> ErrorKind {
    match error {
        AppError::InvalidInput { .. } => ErrorKind::Invalid,
        AppError::NotFound { .. } => ErrorKind::NotFound,
        AppError::Storage { .. } | AppError::BadResponse { .. } => ErrorKind::Internal,
        AppError::InUse => ErrorKind::Unavailable,
        AppError::Server { .. }
        | AppError::Offline { .. }
        | AppError::Certificate { .. }
        | AppError::Timeout
        | AppError::Network { .. } => ErrorKind::Network,
        AppError::Cancelled => ErrorKind::Cancelled,
        AppError::Interrupted => ErrorKind::Interrupted,
        AppError::ShutDown => ErrorKind::ShutDown,
    }
}

// --- what the person keeps on the phone ------------------------------------------------------

#[derive(uniffi::Enum, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FollowKind {
    Category,
    Area,
    Investigation,
    Story,
}

#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Follow {
    pub kind: FollowKind,
    pub target: String,
    pub since_ms: i64,
}

#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SavedStory {
    pub story_id: String,
    /// Kept so the Saved list reads even when the story has left the feed.
    pub headline: String,
    pub saved_at_ms: i64,
}

/// How a contributor wants to be credited (docs/COMMUNITY.md in 1060).
#[derive(uniffi::Enum, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credit {
    Named,
    Pseudonymous,
    Confidential,
}

#[derive(uniffi::Enum, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confidentiality {
    Public,
    Confidential,
    Restricted,
}

/// What the person types to challenge one claim. A draft stays on the phone
/// until it is sent (sending needs an account: the next milestone).
#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DisputeInput {
    pub story_id: String,
    pub claim_id: String,
    pub reason: String,
    pub what_is_wrong: String,
    pub urls: Vec<String>,
    pub quotations: Vec<String>,
    pub credit: Credit,
    pub pseudonym: Option<String>,
    pub confidentiality: Confidentiality,
}

#[derive(uniffi::Record, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DisputeDraft {
    pub id: i64,
    pub story_id: String,
    /// The analysis revision and claim the person saw: a dispute stays pinned
    /// to them even if BBW publishes a new revision.
    pub rev: u32,
    pub claim_id: String,
    pub claim_text: String,
    pub headline: String,
    pub input: DisputeInput,
    pub updated_at_ms: i64,
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct Local {
    /// Empty: the bundled demo publication.
    server: String,
    saved: Vec<SavedStory>,
    follows: Vec<Follow>,
    drafts: Vec<DisputeDraft>,
    next_draft_id: i64,
}

// --- what BBW published, as last read ---------------------------------------------------------

#[derive(uniffi::Enum, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ContentSource {
    #[default]
    Demo,
    Server,
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct Publication {
    source: ContentSource,
    fetched_at_ms: i64,
    stories: Vec<StoryCard>,
    categories: Vec<Category>,
    areas: Vec<Area>,
    investigations: Vec<Investigation>,
    articles: BTreeMap<String, Article>,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct ContentInfo {
    pub source: ContentSource,
    pub server: Option<String>,
    pub fetched_at_ms: i64,
    pub stories: u32,
    pub articles_offline: u32,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq, Default)]
pub struct FeedFilter {
    pub category: Option<String>,
    /// A nation includes its regions; "uk" means stories filed as UK-wide.
    pub area: Option<String>,
    /// Also list stories still waiting for or under analysis.
    pub include_queue: bool,
}

#[derive(Clone, Default)]
struct Snapshot {
    publication: Publication,
    local: Local,
}

struct State {
    local: Local,
    local_file: JsonFile<Local>,
    publication: Publication,
    cache_file: JsonFile<Publication>,
    published: Arc<Published<Snapshot>>,
}

impl State {
    fn change_local<T>(
        &mut self,
        edit: impl FnOnce(&mut Local) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        let mut next = self.local.clone();
        let value = edit(&mut next)?;
        self.local_file.save(&next)?;
        self.local = next;
        self.publish();
        Ok(value)
    }

    fn change_publication(&mut self, edit: impl FnOnce(&mut Publication)) -> Result<(), AppError> {
        let mut next = self.publication.clone();
        edit(&mut next);
        self.cache_file.save(&next)?;
        self.publication = next;
        self.publish();
        Ok(())
    }

    fn publish(&self) {
        self.published.set(Snapshot {
            publication: self.publication.clone(),
            local: self.local.clone(),
        });
    }
}

#[derive(uniffi::Object)]
pub struct AppCore {
    rt: Runtime<State>,
    snapshot: Arc<Published<Snapshot>>,
    http: Arc<dyn HttpClient>,
}

#[uniffi::export]
impl AppCore {
    #[uniffi::constructor]
    pub fn new(storage_directory: String) -> Result<Arc<Self>, AppError> {
        Self::open(storage_directory, Arc::new(UreqClient::new()))
    }

    // --- reading (queries: never wait for a command) ------------------------------------

    /// Stories for a feed, newest first.
    pub fn feed(&self, filter: FeedFilter) -> Vec<StoryCard> {
        let snap = self.snapshot.get();
        let p = &snap.publication;
        let areas = filter.area.as_deref().map(|a| area_and_inside(&p.areas, a));
        let mut out: Vec<StoryCard> = p
            .stories
            .iter()
            .filter(|s| filter.include_queue || has_analysis(s))
            .filter(|s| match &filter.category {
                Some(c) => {
                    s.primary_category.as_deref() == Some(c.as_str()) || s.categories.contains(c)
                }
                None => true,
            })
            .filter(|s| match &areas {
                Some(set) => s.areas.iter().any(|a| set.contains(a)),
                None => true,
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| b.time.cmp(&a.time));
        out
    }

    pub fn story(&self, id: String) -> Option<StoryCard> {
        self.snapshot
            .get()
            .publication
            .stories
            .iter()
            .find(|s| s.id == id)
            .cloned()
    }

    /// The analysis as last read (works offline once opened).
    pub fn cached_article(&self, id: String) -> Option<Article> {
        self.snapshot.get().publication.articles.get(&id).cloned()
    }

    pub fn categories(&self) -> Vec<Category> {
        self.snapshot.get().publication.categories.clone()
    }

    pub fn areas(&self) -> Vec<Area> {
        self.snapshot.get().publication.areas.clone()
    }

    pub fn investigations(&self) -> Vec<Investigation> {
        let mut out = self.snapshot.get().publication.investigations.clone();
        out.sort_by(|a, b| b.published_at.cmp(&a.published_at));
        out
    }

    pub fn investigation(&self, id: String) -> Option<Investigation> {
        self.snapshot
            .get()
            .publication
            .investigations
            .iter()
            .find(|i| i.id == id)
            .cloned()
    }

    /// Stories whose headline, BBW headline or claims contain every word.
    pub fn search(&self, query: String) -> Vec<StoryCard> {
        let words: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        if words.is_empty() {
            return Vec::new();
        }
        let snap = self.snapshot.get();
        let p = &snap.publication;
        p.stories
            .iter()
            .filter(|s| {
                let mut text = format!(
                    "{} {} {}",
                    s.headline,
                    s.bbw_headline.clone().unwrap_or_default(),
                    s.places.join(" ")
                );
                if let Some(a) = s.article_id.as_ref().and_then(|id| p.articles.get(id)) {
                    for c in &a.claims {
                        text.push(' ');
                        text.push_str(&c.text);
                    }
                }
                let text = text.to_lowercase();
                words.iter().all(|w| text.contains(w.as_str()))
            })
            .cloned()
            .collect()
    }

    pub fn content_info(&self) -> ContentInfo {
        let snap = self.snapshot.get();
        ContentInfo {
            source: snap.publication.source,
            server: Some(snap.local.server.clone()).filter(|s| !s.is_empty()),
            fetched_at_ms: snap.publication.fetched_at_ms,
            stories: snap.publication.stories.len() as u32,
            articles_offline: snap.publication.articles.len() as u32,
        }
    }

    // --- network ------------------------------------------------------------------------

    /// Re-read the feed, subjects, areas and investigations. With no server set,
    /// reloads the bundled demo.
    pub async fn refresh(&self, cancellation: Option<Arc<Cancellation>>) -> Result<(), AppError> {
        let server = self.snapshot.get().local.server.clone();
        if server.is_empty() {
            return self.load_demo().await;
        }
        let http = Arc::clone(&self.http);
        let work = self.rt.foreground(cancellation.as_deref());
        let fresh = self
            .rt
            .run("refresh", work, move |cancel| {
                let get = |path: &str| -> Result<Value, AppError> {
                    let req = Request::get(format!("{server}{path}"))
                        .header("Accept", "application/json")
                        .timeout(Duration::from_secs(20));
                    let resp = http.send_cancellable(&req, cancel)?;
                    if !resp.is_success() {
                        return Err(AppError::Server {
                            status: resp.status,
                        });
                    }
                    serde_json::from_slice(&resp.body).map_err(|e| AppError::BadResponse {
                        reason: e.to_string(),
                    })
                };
                let stories = item_list(&get("/stories?limit=100&queue=true")?);
                let categories = item_list(&get("/categories")?);
                let regions = item_list(&get("/regions")?);
                let investigations = item_list(&get("/investigations")?);
                Ok::<_, AppError>((stories, categories, regions, investigations))
            })
            .await?;
        self.rt
            .command("store-refresh", move |state| {
                state.change_publication(|p| {
                    p.source = ContentSource::Server;
                    p.fetched_at_ms = now_ms();
                    p.stories = fresh.0.iter().map(story_card).collect();
                    p.categories = fresh.1.iter().map(category).collect();
                    p.areas = fresh.2.iter().map(area).collect();
                    p.investigations = fresh.3.iter().map(investigation).collect();
                    // Analyses no longer in the feed stay readable if saved.
                    fill_from_articles(p);
                })
            })
            .await
    }

    /// Open an analysis: from the server when one is set (keeping the copy for
    /// offline reading), else from the demo. Falls back to the kept copy when offline.
    pub async fn open_article(
        &self,
        id: String,
        cancellation: Option<Arc<Cancellation>>,
    ) -> Result<Article, AppError> {
        let snap = self.snapshot.get();
        let server = snap.local.server.clone();
        if server.is_empty() || !is_id(&id) {
            return snap
                .publication
                .articles
                .get(&id)
                .cloned()
                .ok_or(AppError::NotFound { what: id });
        }
        let http = Arc::clone(&self.http);
        let work = self.rt.foreground(cancellation.as_deref());
        let url = format!("{server}/stories/{id}");
        let fetched = self
            .rt
            .run("open-article", work, move |cancel| {
                let req = Request::get(url)
                    .header("Accept", "application/json")
                    .timeout(Duration::from_secs(20));
                let resp = http.send_cancellable(&req, cancel)?;
                if resp.status == 404 {
                    return Err(AppError::NotFound {
                        what: "story".into(),
                    });
                }
                if !resp.is_success() {
                    return Err(AppError::Server {
                        status: resp.status,
                    });
                }
                let v: Value =
                    serde_json::from_slice(&resp.body).map_err(|e| AppError::BadResponse {
                        reason: e.to_string(),
                    })?;
                if v.get("kind").and_then(Value::as_str) != Some("analysis") {
                    return Err(AppError::NotFound {
                        what: "analysis".into(),
                    });
                }
                Ok(article(&v))
            })
            .await;
        match fetched {
            Ok(a) => {
                let keep = a.clone();
                self.rt
                    .command("keep-article", move |state| {
                        state.change_publication(|p| {
                            p.articles.insert(keep.id.clone(), keep);
                        })
                    })
                    .await?;
                Ok(a)
            }
            Err(e @ (AppError::Offline { .. } | AppError::Timeout | AppError::Network { .. })) => {
                snap.publication.articles.get(&id).cloned().ok_or(e)
            }
            Err(e) => Err(e),
        }
    }

    /// Point the app at a BBW API (".../api/v1"), or back to the demo with "".
    pub async fn set_server(&self, url: String) -> Result<(), AppError> {
        let url = server_url(&url)?;
        self.rt
            .command("set-server", move |state| {
                state.change_local(|l| {
                    l.server = url;
                    Ok(())
                })
            })
            .await
    }

    /// Replace what the app shows with the bundled fictional demo.
    pub async fn load_demo(&self) -> Result<(), AppError> {
        let demo = demo_publication()?;
        self.rt
            .command("load-demo", move |state| {
                state.change_publication(|p| *p = demo)
            })
            .await
    }

    // --- saved and following (commands: saved before they return) ------------------------

    pub fn saved(&self) -> Vec<SavedStory> {
        self.snapshot.get().local.saved.clone()
    }

    pub fn is_saved(&self, story_id: String) -> bool {
        self.snapshot
            .get()
            .local
            .saved
            .iter()
            .any(|s| s.story_id == story_id)
    }

    pub async fn save_story(&self, story_id: String) -> Result<(), AppError> {
        let card = self
            .story(story_id.clone())
            .ok_or(AppError::NotFound { what: story_id })?;
        self.rt
            .command("save-story", move |state| {
                state.change_local(|l| {
                    if !l.saved.iter().any(|s| s.story_id == card.id) {
                        l.saved.insert(
                            0,
                            SavedStory {
                                story_id: card.id.clone(),
                                headline: card
                                    .bbw_headline
                                    .clone()
                                    .unwrap_or(card.headline.clone()),
                                saved_at_ms: now_ms(),
                            },
                        );
                    }
                    Ok(())
                })
            })
            .await
    }

    pub async fn unsave_story(&self, story_id: String) -> Result<(), AppError> {
        self.rt
            .command("unsave-story", move |state| {
                state.change_local(|l| {
                    l.saved.retain(|s| s.story_id != story_id);
                    Ok(())
                })
            })
            .await
    }

    pub fn follows(&self) -> Vec<Follow> {
        self.snapshot.get().local.follows.clone()
    }

    pub fn is_following(&self, kind: FollowKind, target: String) -> bool {
        self.snapshot
            .get()
            .local
            .follows
            .iter()
            .any(|f| f.kind == kind && f.target == target)
    }

    pub async fn follow(&self, kind: FollowKind, target: String) -> Result<(), AppError> {
        let snap = self.snapshot.get();
        let p = &snap.publication;
        let known = match kind {
            FollowKind::Category => p.categories.iter().any(|c| c.id == target),
            FollowKind::Area => p.areas.iter().any(|a| a.id == target),
            FollowKind::Investigation => p.investigations.iter().any(|i| i.id == target),
            FollowKind::Story => p.stories.iter().any(|s| s.id == target),
        };
        if !known {
            return Err(AppError::NotFound { what: target });
        }
        self.rt
            .command("follow", move |state| {
                state.change_local(|l| {
                    if !l
                        .follows
                        .iter()
                        .any(|f| f.kind == kind && f.target == target)
                    {
                        l.follows.push(Follow {
                            kind,
                            target,
                            since_ms: now_ms(),
                        });
                    }
                    Ok(())
                })
            })
            .await
    }

    pub async fn unfollow(&self, kind: FollowKind, target: String) -> Result<(), AppError> {
        self.rt
            .command("unfollow", move |state| {
                state.change_local(|l| {
                    l.follows
                        .retain(|f| !(f.kind == kind && f.target == target));
                    Ok(())
                })
            })
            .await
    }

    /// Stories in what the person follows, newest first.
    pub fn following_feed(&self) -> Vec<StoryCard> {
        let snap = self.snapshot.get();
        let p = &snap.publication;
        let follows = &snap.local.follows;
        let mut areas = std::collections::BTreeSet::new();
        for f in follows.iter().filter(|f| f.kind == FollowKind::Area) {
            areas.extend(area_and_inside(&p.areas, &f.target));
        }
        let mut invest_stories = std::collections::BTreeSet::new();
        for f in follows
            .iter()
            .filter(|f| f.kind == FollowKind::Investigation)
        {
            if let Some(i) = p.investigations.iter().find(|i| i.id == f.target) {
                invest_stories.extend(i.stories.iter().map(|s| s.id.clone()));
            }
        }
        let mut out: Vec<StoryCard> = p
            .stories
            .iter()
            .filter(|s| {
                follows.iter().any(|f| match f.kind {
                    FollowKind::Category => {
                        s.primary_category.as_deref() == Some(f.target.as_str())
                            || s.categories.contains(&f.target)
                    }
                    FollowKind::Story => s.id == f.target,
                    _ => false,
                }) || s.areas.iter().any(|a| areas.contains(a))
                    || s.article_id
                        .as_ref()
                        .is_some_and(|a| invest_stories.contains(a))
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| b.time.cmp(&a.time));
        out
    }

    // --- disputes (drafts on the phone) --------------------------------------------------

    pub fn drafts(&self) -> Vec<DisputeDraft> {
        let mut d = self.snapshot.get().local.drafts.clone();
        d.sort_by_key(|x| std::cmp::Reverse(x.updated_at_ms));
        d
    }

    /// Check a dispute and keep it as a draft. `id` None starts a new draft.
    /// Refuses a claim that isn't in the analysis the person is reading.
    pub async fn save_dispute_draft(
        &self,
        id: Option<i64>,
        input: DisputeInput,
    ) -> Result<DisputeDraft, AppError> {
        let input = clean_dispute(input)?;
        let snap = self.snapshot.get();
        let story = snap
            .publication
            .stories
            .iter()
            .find(|s| s.id == input.story_id)
            .cloned()
            .ok_or(AppError::NotFound {
                what: input.story_id.clone(),
            })?;
        let article = story
            .article_id
            .as_ref()
            .and_then(|a| snap.publication.articles.get(a))
            .cloned()
            .ok_or_else(|| invalid("story", "only a published analysis can be disputed"))?;
        let claim = article
            .claims
            .iter()
            .find(|c| c.id == input.claim_id)
            .cloned()
            .ok_or_else(|| invalid("claim", "that claim is not in this analysis"))?;
        self.rt
            .command("save-dispute-draft", move |state| {
                state.change_local(|l| {
                    let now = now_ms();
                    if let Some(id) = id {
                        let d =
                            l.drafts
                                .iter_mut()
                                .find(|d| d.id == id)
                                .ok_or(AppError::NotFound {
                                    what: format!("draft {id}"),
                                })?;
                        if d.story_id != input.story_id || d.claim_id != input.claim_id {
                            return Err(invalid(
                                "claim",
                                "a dispute stays on the claim it was started on",
                            ));
                        }
                        d.input = input;
                        d.updated_at_ms = now;
                        return Ok(d.clone());
                    }
                    l.next_draft_id += 1;
                    let d = DisputeDraft {
                        id: l.next_draft_id,
                        story_id: story.id.clone(),
                        rev: article.rev,
                        claim_id: claim.id.clone(),
                        claim_text: claim.text.clone(),
                        headline: article.bbw_headline.clone(),
                        input,
                        updated_at_ms: now,
                    };
                    l.drafts.push(d.clone());
                    Ok(d)
                })
            })
            .await
    }

    pub async fn delete_draft(&self, id: i64) -> Result<(), AppError> {
        self.rt
            .command("delete-draft", move |state| {
                state.change_local(|l| {
                    let before = l.drafts.len();
                    l.drafts.retain(|d| d.id != id);
                    if l.drafts.len() == before {
                        return Err(AppError::NotFound {
                            what: format!("draft {id}"),
                        });
                    }
                    Ok(())
                })
            })
            .await
    }
}

forge_app::export_runtime!(AppCore, rt);

impl AppCore {
    /// Opens the core with any HTTP client (tests pass a `StaticClient`).
    pub fn open(
        storage_directory: String,
        http: Arc<dyn HttpClient>,
    ) -> Result<Arc<Self>, AppError> {
        forge_runtime::logging::init();
        if storage_directory.is_empty() {
            return Err(invalid("storage", "storage directory must not be empty"));
        }
        let directory = DataDirectory::open(PathBuf::from(storage_directory))?;
        let local_file = JsonFile::new(directory.path().join("local.json"), LOCAL_VERSION);
        let cache_file = JsonFile::new(directory.path().join("publication.json"), CACHE_VERSION);
        let local: Local = local_file.load()?.unwrap_or_default();
        // The offline copy is only a cache: if it can't be read, start from the demo.
        let publication = match cache_file.load() {
            Ok(Some(p)) => p,
            Ok(None) => demo_publication()?,
            Err(e) => {
                forge_runtime::logging::warn!(
                    "offline copy unreadable, starting from the demo: {e}"
                );
                demo_publication()?
            }
        };
        forge_runtime::logging::info!(
            "opened: {} stories, {} saved, {} follows",
            publication.stories.len(),
            local.saved.len(),
            local.follows.len()
        );
        let snapshot = Arc::new(Published::new(Snapshot {
            publication: publication.clone(),
            local: local.clone(),
        }));
        let state = State {
            local,
            local_file,
            publication,
            cache_file,
            published: Arc::clone(&snapshot),
        };
        let rt = Runtime::with_directory("bbw-core", directory, state);
        Ok(Arc::new(Self { rt, snapshot, http }))
    }
}

fn has_analysis(s: &StoryCard) -> bool {
    s.article_id.is_some()
        && matches!(
            s.audit_status.as_str(),
            "published" | "insufficient_evidence"
        )
}

fn is_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn area_and_inside(areas: &[Area], id: &str) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::from([id.to_string()]);
    if id == "uk" {
        return out;
    }
    loop {
        let before = out.len();
        for a in areas {
            if a.parent.as_ref().is_some_and(|p| out.contains(p)) {
                out.insert(a.id.clone());
            }
        }
        if out.len() == before {
            return out;
        }
    }
}

/// The feed's cards carry BBW's headline once an analysis is published; the
/// static exports don't, so take it from the analysis itself.
fn fill_from_articles(p: &mut Publication) {
    for s in &mut p.stories {
        if let Some(a) = s.article_id.as_ref().and_then(|id| p.articles.get(id)) {
            if s.bbw_headline.is_none() {
                s.bbw_headline = Some(a.bbw_headline.clone()).filter(|h| !h.is_empty());
            }
            if !a.published_at.is_empty() {
                s.time = a.published_at.clone();
            }
            s.read_minutes = s.read_minutes.or(a.read_minutes);
        }
    }
}

fn demo_publication() -> Result<Publication, AppError> {
    let v: Value = serde_json::from_str(DEMO).map_err(|e| AppError::BadResponse {
        reason: format!("demo bundle: {e}"),
    })?;
    let reg = v.get("registry").cloned().unwrap_or(Value::Null);
    let mut p = Publication {
        source: ContentSource::Demo,
        fetched_at_ms: now_ms(),
        stories: item_list(v.get("stories").unwrap_or(&Value::Null))
            .iter()
            .map(story_card)
            .collect(),
        categories: item_list(reg.get("categories").unwrap_or(&Value::Null))
            .iter()
            .map(category)
            .collect(),
        areas: item_list(reg.get("areas").unwrap_or(&Value::Null))
            .iter()
            .map(area)
            .collect(),
        investigations: item_list(v.get("investigations").unwrap_or(&Value::Null))
            .iter()
            .map(investigation)
            .collect(),
        articles: v
            .get("articles")
            .and_then(Value::as_object)
            .map(|m| {
                m.values()
                    .map(|a| (model::article(a).id.clone(), model::article(a)))
                    .collect()
            })
            .unwrap_or_default(),
    };
    fill_from_articles(&mut p);
    Ok(p)
}

/// "" (demo), or an https URL ending in /api/v1; plain http only for a server
/// on this machine or the local network, for development.
fn server_url(url: &str) -> Result<String, AppError> {
    let url = url.trim().trim_end_matches('/').to_string();
    if url.is_empty() {
        return Ok(url);
    }
    let rest = if let Some(r) = url.strip_prefix("https://") {
        r
    } else if let Some(r) = url.strip_prefix("http://") {
        let host = r.split(['/', ':']).next().unwrap_or_default();
        let local = host == "localhost"
            || host.ends_with(".local")
            || host.starts_with("127.")
            || host.starts_with("192.168.")
            || host.starts_with("10.")
            || host.starts_with("100.");
        if !local {
            return Err(invalid(
                "server",
                "use https (plain http only on your own network)",
            ));
        }
        r
    } else {
        return Err(invalid("server", "the address must start with https://"));
    };
    if rest.is_empty() || rest.contains(char::is_whitespace) {
        return Err(invalid("server", "not a web address"));
    }
    if !url.ends_with("/api/v1") {
        return Err(invalid("server", "the address must end with /api/v1"));
    }
    Ok(url)
}

fn clean_dispute(mut d: DisputeInput) -> Result<DisputeInput, AppError> {
    d.reason = d.reason.trim().to_string();
    d.what_is_wrong = d.what_is_wrong.trim().to_string();
    if d.reason.is_empty() {
        return Err(invalid("reason", "say why you disagree"));
    }
    if d.reason.chars().count() > 4000 || d.what_is_wrong.chars().count() > 4000 {
        return Err(invalid("reason", "at most 4,000 characters"));
    }
    d.urls = d
        .urls
        .into_iter()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
        .collect();
    if d.urls.len() > 20 {
        return Err(invalid("urls", "at most 20 links"));
    }
    if let Some(bad) = d.urls.iter().find(|u| {
        !(u.starts_with("https://") || u.starts_with("http://")) || u.contains(char::is_whitespace)
    }) {
        return Err(invalid("urls", &format!("not a web link: {bad}")));
    }
    d.quotations = d
        .quotations
        .into_iter()
        .map(|q| q.trim().to_string())
        .filter(|q| !q.is_empty())
        .collect();
    if d.quotations.len() > 20 {
        return Err(invalid("quotations", "at most 20 quotations"));
    }
    d.pseudonym = d
        .pseudonym
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty());
    if d.credit == Credit::Pseudonymous && d.pseudonym.is_none() {
        return Err(invalid("pseudonym", "choose the name to be credited as"));
    }
    Ok(d)
}

#[cfg(test)]
mod tests;
