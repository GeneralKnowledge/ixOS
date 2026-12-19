use super::*;
use forge_app::RuntimeEvent;
use forge_net::{Method, Response, StaticClient};
use forge_runtime::block_on;

fn open(dir: &std::path::Path) -> Arc<AppCore> {
    AppCore::new(dir.to_string_lossy().into_owned()).unwrap()
}

fn open_with(dir: &std::path::Path, http: StaticClient) -> Arc<AppCore> {
    AppCore::open(dir.to_string_lossy().into_owned(), Arc::new(http)).unwrap()
}

fn published(app: &AppCore) -> StoryCard {
    app.feed(FeedFilter::default()).into_iter().next().unwrap()
}

fn dispute(story: &str, claim: &str) -> DisputeInput {
    DisputeInput {
        story_id: story.into(),
        claim_id: claim.into(),
        reason: "  The council's report gives a different figure. ".into(),
        what_is_wrong: String::new(),
        urls: vec!["https://example.org/report".into(), "  ".into()],
        quotations: vec![],
        credit: Credit::Named,
        pseudonym: None,
        confidentiality: Confidentiality::Public,
    }
}

#[test]
fn starts_on_the_demo_and_reads_it_offline() {
    let dir = tempfile::tempdir().unwrap();
    let app = open(dir.path());
    let info = app.content_info();
    assert_eq!(info.source, ContentSource::Demo);
    assert!(info.stories > 0 && info.articles_offline > 0);
    assert_eq!(app.categories().len(), 12);
    let feed = app.feed(FeedFilter::default());
    assert!(!feed.is_empty());
    assert!(feed.iter().all(|s| s.demo && s.article_id.is_some()));
    assert!(feed.windows(2).all(|w| w[0].time >= w[1].time));
    assert!(feed.iter().all(|s| s.bbw_headline.is_some()));
    let all = app.feed(FeedFilter {
        include_queue: true,
        ..Default::default()
    });
    assert!(all.len() > feed.len());
    let a = block_on(app.open_article(feed[0].article_id.clone().unwrap(), None)).unwrap();
    assert!(!a.claims.is_empty() && !a.findings.is_empty());
    assert!(
        a.findings.iter().any(|f| f.polarity == "credit")
            || a.findings.iter().any(|f| f.polarity == "problem")
    );
}

#[test]
fn nation_filter_includes_its_regions_and_uk_means_uk_wide() {
    let dir = tempfile::tempdir().unwrap();
    let app = open(dir.path());
    let scot = app.feed(FeedFilter {
        area: Some("scotland".into()),
        include_queue: true,
        ..Default::default()
    });
    assert!(!scot.is_empty());
    let inside = area_and_inside(&app.areas(), "scotland");
    assert!(inside.contains("scotland/glasgow"));
    assert!(scot
        .iter()
        .all(|s| s.areas.iter().any(|a| inside.contains(a))));
    assert_eq!(area_and_inside(&app.areas(), "uk").len(), 1);
    let housing = app.feed(FeedFilter {
        category: Some("housing".into()),
        ..Default::default()
    });
    assert!(housing
        .iter()
        .all(|s| s.primary_category.as_deref() == Some("housing")
            || s.categories.contains(&"housing".into())));
}

#[test]
fn saved_and_follows_persist() {
    let dir = tempfile::tempdir().unwrap();
    let app = open(dir.path());
    let s = published(&app);
    block_on(app.save_story(s.id.clone())).unwrap();
    block_on(app.save_story(s.id.clone())).unwrap();
    assert_eq!(
        block_on(app.save_story("nope".into())),
        Err(AppError::NotFound {
            what: "nope".into()
        })
    );
    block_on(app.follow(FollowKind::Area, "scotland".into())).unwrap();
    assert!(block_on(app.follow(FollowKind::Category, "weather".into())).is_err());
    app.shutdown();
    drop(app);
    let app = open(dir.path());
    assert_eq!(app.saved().len(), 1);
    assert!(app.is_saved(s.id.clone()));
    assert!(app.is_following(FollowKind::Area, "scotland".into()));
    assert!(!app.following_feed().is_empty());
    block_on(app.unsave_story(s.id.clone())).unwrap();
    block_on(app.unfollow(FollowKind::Area, "scotland".into())).unwrap();
    assert!(app.saved().is_empty() && app.following_feed().is_empty());
}

#[test]
fn dispute_drafts_are_pinned_to_claim_and_revision() {
    let dir = tempfile::tempdir().unwrap();
    let app = open(dir.path());
    let s = published(&app);
    let a = app.cached_article(s.article_id.clone().unwrap()).unwrap();
    let c = &a.claims[0];
    let d = block_on(app.save_dispute_draft(None, dispute(&s.id, &c.id))).unwrap();
    assert_eq!((d.rev, d.claim_text.as_str()), (a.rev, c.text.as_str()));
    assert_eq!(
        d.input.reason,
        "The council's report gives a different figure."
    );
    assert_eq!(d.input.urls.len(), 1);
    assert!(matches!(
        block_on(app.save_dispute_draft(None, dispute(&s.id, "c999"))),
        Err(AppError::InvalidInput { field, .. }) if field == "claim"
    ));
    let mut other = dispute(&s.id, &a.claims[1].id);
    assert!(block_on(app.save_dispute_draft(Some(d.id), other.clone())).is_err());
    other.claim_id = c.id.clone();
    other.reason = " ".into();
    assert!(matches!(
        block_on(app.save_dispute_draft(Some(d.id), other.clone())),
        Err(AppError::InvalidInput { field, .. }) if field == "reason"
    ));
    other.reason = "Better reason".into();
    other.credit = Credit::Pseudonymous;
    assert!(block_on(app.save_dispute_draft(Some(d.id), other.clone())).is_err());
    other.pseudonym = Some("Fernbrook Watcher".into());
    other.urls = vec!["ftp://x".into()];
    assert!(block_on(app.save_dispute_draft(Some(d.id), other.clone())).is_err());
    other.urls = vec![];
    let edited = block_on(app.save_dispute_draft(Some(d.id), other)).unwrap();
    assert_eq!(app.drafts(), vec![edited.clone()]);
    block_on(app.delete_draft(edited.id)).unwrap();
    assert!(app.drafts().is_empty());
}

#[test]
fn server_addresses_are_checked() {
    assert_eq!(server_url(" ").unwrap(), "");
    assert_eq!(
        server_url("https://bbw.example/api/v1/").unwrap(),
        "https://bbw.example/api/v1"
    );
    assert!(server_url("http://100.101.1.2:8077/api/v1").is_ok());
    assert!(server_url("http://bbw.example/api/v1").is_err());
    assert!(server_url("https://bbw.example").is_err());
    assert!(server_url("bbw.example/api/v1").is_err());
}

#[test]
fn refresh_reads_the_api_and_keeps_articles_offline() {
    let dir = tempfile::tempdir().unwrap();
    let base = "https://bbw.example/api/v1";
    let demo: Value = serde_json::from_str(DEMO).unwrap();
    let mut story = demo["stories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["article"].is_string())
        .unwrap()
        .clone();
    let aid = story["article"].as_str().unwrap().to_string();
    let mut art = demo["articles"][&aid].clone();
    art["kind"] = "analysis".into();
    story["analysis"] = serde_json::json!({"published_at": "2027-01-01T00:00:00Z", "bbw": {"headline": "Server headline"}});
    let ok = |v: Value| Ok(Response::new(200, serde_json::to_vec(&v).unwrap()));
    let http = StaticClient::new()
        .route(
            Method::Get,
            format!("{base}/stories?limit=100&queue=true"),
            ok(serde_json::json!({"items": [story]})),
        )
        .route(
            Method::Get,
            format!("{base}/categories"),
            ok(serde_json::json!({"items": demo["registry"]["categories"]})),
        )
        .route(
            Method::Get,
            format!("{base}/regions"),
            ok(serde_json::json!({"items": demo["registry"]["areas"]})),
        )
        .route(
            Method::Get,
            format!("{base}/investigations"),
            ok(serde_json::json!({"items": []})),
        )
        .route(Method::Get, format!("{base}/stories/{aid}"), ok(art));
    let app = open_with(dir.path(), http);
    block_on(app.set_server(base.into())).unwrap();
    let events = app.events().unwrap();
    block_on(app.refresh(None)).unwrap();
    assert!(matches!(
        block_on(events.next()),
        Some(RuntimeEvent::Changed { .. })
    ));
    assert_eq!(app.content_info().source, ContentSource::Server);
    let feed = app.feed(FeedFilter::default());
    assert_eq!(feed.len(), 1);
    assert_eq!(feed[0].bbw_headline.as_deref(), Some("Server headline"));
    let a = block_on(app.open_article(aid.clone(), None)).unwrap();
    assert_eq!(a.id, aid);
    app.shutdown();
    drop(app);
    // Offline: the server is unreachable, the kept copy still opens.
    let offline = StaticClient::new().route(
        Method::Get,
        format!("{base}/stories/{aid}"),
        Err(NetError::Offline {
            reason: "no network".into(),
        }),
    );
    let app = open_with(dir.path(), offline);
    assert_eq!(
        block_on(app.open_article(aid.clone(), None)).unwrap().id,
        aid
    );
    assert!(matches!(
        block_on(app.refresh(None)),
        Err(AppError::Server { status: 404 })
    ));
    block_on(app.set_server(String::new())).unwrap();
    block_on(app.refresh(None)).unwrap();
    assert_eq!(app.content_info().source, ContentSource::Demo);
}

#[test]
fn unreadable_offline_copy_falls_back_to_demo() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("publication.json"), "{broken").unwrap();
    let app = open(dir.path());
    assert_eq!(app.content_info().source, ContentSource::Demo);
}

#[test]
fn one_core_per_data_directory_and_typed_errors() {
    let dir = tempfile::tempdir().unwrap();
    let _app = open(dir.path());
    assert_eq!(
        AppCore::new(dir.path().to_string_lossy().into_owned()).err(),
        Some(AppError::InUse)
    );
    assert!(matches!(
        AppCore::new(String::new()),
        Err(AppError::InvalidInput { .. })
    ));
    assert_eq!(app_error_kind(AppError::Timeout), ErrorKind::Network);
}
