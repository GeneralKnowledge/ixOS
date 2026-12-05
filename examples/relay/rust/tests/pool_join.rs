//! First milestone, PR 1 (docs/relay-workshop-first-milestone.md): a
//! device joins a compute pool with a one-time code, gets its records
//! through the outbox, and stays unknown to Relay otherwise. Three Relay
//! devices on one machine, over localhost.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use relay_core::pool::{PoolError, Roles, Side, Status};
use relay_core::{NearbyDevice, RelayCore};

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    forge_runtime::block_on(future)
}

fn device(dir: &Path, name: &str) -> Arc<RelayCore> {
    let core = RelayCore::with_default_servers(
        dir.join(name).to_string_lossy().into_owned(),
        name.into(),
        relay_core::RelayServers::default(),
    )
    .unwrap();
    core.set_pool_keys(&keys(dir, name));
    core
}

fn keys(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}-authority"))
}

fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn id(core: &RelayCore) -> String {
    block_on(core.device_service()).unwrap().endpoint_id
}

fn address(core: &RelayCore) -> String {
    format!(
        "127.0.0.1:{}",
        block_on(core.device_service()).unwrap().port
    )
}

/// `core` sees `others` nearby.
fn sees(core: &RelayCore, others: &[&RelayCore]) {
    core.devices_nearby(
        others
            .iter()
            .map(|o| NearbyDevice {
                endpoint_id: id(o),
                addresses: vec![address(o)],
            })
            .collect(),
    );
}

const DONATE: Roles = Roles {
    request: false,
    donate: true,
};

#[test]
fn a_device_joins_once_with_a_code_and_gets_its_records() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = device(dir.path(), "laptop");
    let worker = device(dir.path(), "worker");
    let stranger = device(dir.path(), "stranger");
    let laptop_keys = keys(dir.path(), "laptop");
    let network = laptop.pool_create(&laptop_keys).unwrap();

    // Only the authority invites.
    assert_eq!(
        block_on(worker.pool_invite(&keys(dir.path(), "worker"), "x", DONATE)),
        Err(PoolError::NoNetwork)
    );
    let invite = block_on(laptop.pool_invite(&laptop_keys, "Worker", DONATE)).unwrap();
    assert_eq!(invite.code.split('-').count(), 4);
    assert_eq!(invite.authority_device, id(&laptop));

    // A wrong code names no invitation.
    assert!(matches!(
        block_on(stranger.pool_join(&id(&laptop), "wrong-words-here-now", vec![address(&laptop)])),
        Err(PoolError::Refused(_))
    ));
    assert_eq!(
        stranger.pool_show(&keys(dir.path(), "stranger")).unwrap(),
        None
    );

    // The right one, typed loosely: joined, pinned, a member with nothing
    // granted.
    let typed = invite.code.replace('-', " ").to_uppercase();
    let joined =
        block_on(worker.pool_join(&invite.authority_device, &typed, vec![address(&laptop)]))
            .unwrap();
    assert_eq!(joined, network);
    let seen = worker
        .pool_show(&keys(dir.path(), "worker"))
        .unwrap()
        .unwrap();
    assert_eq!(seen.network, network);
    assert!(!seen.authority);
    assert_eq!(seen.members.len(), 1);
    assert_eq!(seen.members[0].member, id(&worker));
    assert_eq!(seen.members[0].display_name, "Worker");
    assert!(seen.members[0].grants.is_empty());
    // The authority holds it too, bound to the worker's own key.
    let held = laptop.pool_show(&laptop_keys).unwrap().unwrap();
    assert!(held.members.iter().any(|m| m.member == id(&worker)));

    // Used up: not again, not by another device. With no invitation open
    // the laptop doesn't even take the stranger's connection.
    assert!(
        block_on(stranger.pool_join(&id(&laptop), &invite.code, vec![address(&laptop)])).is_err()
    );
    assert_eq!(
        stranger.pool_show(&keys(dir.path(), "stranger")).unwrap(),
        None
    );
    assert_eq!(
        block_on(worker.pool_join(&id(&laptop), &invite.code, vec![address(&laptop)])),
        Err(PoolError::AlreadyInPool)
    );

    // Grants and standing reach the member through the outbox.
    sees(&laptop, &[&worker]);
    laptop
        .pool_grant(
            &laptop_keys,
            &id(&worker),
            "file.inspect",
            Side::Donate,
            "files",
        )
        .unwrap();
    block_on(laptop.pool_sync()).unwrap();
    let worker_keys = keys(dir.path(), "worker");
    eventually("the grant on the worker", || {
        worker.pool_show(&worker_keys).unwrap().unwrap().members[0]
            .grants
            .iter()
            .any(|g| g.capability == "file.inspect" && g.ended.is_none())
    });
    laptop
        .pool_set_standing(&laptop_keys, &id(&worker), Status::Suspended)
        .unwrap();
    block_on(laptop.pool_sync()).unwrap();
    eventually("the suspension on the worker", || {
        let shown = worker.pool_show(&worker_keys).unwrap().unwrap();
        shown.policy_version == 2 && shown.members[0].status == Some(Status::Suspended)
    });

    // The worker keeps that newest policy beside its key folder too, so
    // an older copy of its database can't bring the old standing back.
    assert!(std::fs::read_dir(&worker_keys).unwrap().any(|e| e
        .unwrap()
        .path()
        .extension()
        .is_some_and(|x| x == "policy")));

    // Being a pool contact gives nothing else: the laptop isn't a device
    // of the worker's, and the worker sees no devices.
    assert!(worker.devices().is_empty());
    assert!(laptop.devices().is_empty());
}

#[test]
fn a_device_in_no_pool_answers_no_join() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = device(dir.path(), "laptop");
    let worker = device(dir.path(), "worker");
    // The laptop isn't in a pool: a join to it is refused.
    assert!(block_on(worker.pool_join(&id(&laptop), "a-b-c-d", vec![address(&laptop)])).is_err());
    assert_eq!(worker.pool_show(&keys(dir.path(), "worker")).unwrap(), None);
}

#[test]
fn an_invitation_survives_the_authority_restarting() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = device(dir.path(), "laptop");
    let worker = device(dir.path(), "worker");
    let laptop_keys = keys(dir.path(), "laptop");
    let network = laptop.pool_create(&laptop_keys).unwrap();
    let invite = block_on(laptop.pool_invite(&laptop_keys, "Worker", DONATE)).unwrap();
    let laptop_id = id(&laptop);
    // Relay on the laptop stops and starts again before the code is used.
    let laptop = restart(dir.path(), laptop, "laptop");
    assert_eq!(id(&laptop), laptop_id, "the same device");
    let joined =
        block_on(worker.pool_join(&laptop_id, &invite.code, vec![address(&laptop)])).unwrap();
    assert_eq!(joined, network);
    let held = laptop.pool_show(&laptop_keys).unwrap().unwrap();
    assert!(held.members.iter().any(|m| m.member == id(&worker)));
    // Used up across the restart too.
    let laptop = restart(dir.path(), laptop, "laptop");
    let stranger = device(dir.path(), "stranger");
    assert!(
        block_on(stranger.pool_join(&laptop_id, &invite.code, vec![address(&laptop)])).is_err()
    );
}

/// Stops `core` and opens its device again from the same folder.
fn restart(dir: &Path, core: Arc<RelayCore>, name: &str) -> Arc<RelayCore> {
    core.shutdown();
    let closing = Arc::downgrade(&core);
    drop(core);
    eventually("the old core to close", || closing.strong_count() == 0);
    let core = device(dir, name);
    eventually("the endpoint to start again", || {
        block_on(core.device_service()).is_ok()
    });
    core
}
