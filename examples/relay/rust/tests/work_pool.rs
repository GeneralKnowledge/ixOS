//! First milestone, PR 2 (docs/relay-workshop-first-milestone.md): a
//! pool member asks another for a task; the worker checks the pool's
//! grants before fetching anything, then waits for its person, who
//! approves or declines; the requester can cancel; a repeated submission
//! creates nothing twice. Two Relay devices on one machine, over
//! localhost.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use relay_core::pool::{PoolError, Roles, Side};
use relay_core::work_task::{CancelCause, Failure, Role, TaskState};
use relay_core::{NearbyDevice, RelayCore, TaskView};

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

fn task(core: &RelayCore, role: Role, task: &str) -> Option<TaskView> {
    core.work_status()
        .unwrap()
        .into_iter()
        .find(|t| t.role == role && t.id == task)
}

fn state(core: &RelayCore, role: Role, id: &str) -> Option<TaskState> {
    task(core, role, id).map(|t| t.state)
}

const REQUEST: Roles = Roles {
    request: true,
    donate: false,
};
const DONATE: Roles = Roles {
    request: false,
    donate: true,
};

#[test]
fn a_task_waits_for_approval_and_is_approved_declined_or_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = device(dir.path(), "laptop");
    let worker = device(dir.path(), "worker");
    let laptop_keys = keys(dir.path(), "laptop");
    laptop.pool_create(&laptop_keys).unwrap();
    // The laptop is the authority and a member that may ask; the worker
    // joins with a code and may donate.
    laptop
        .pool_admit(&laptop_keys, &id(&laptop), "Laptop", REQUEST)
        .unwrap();
    let invite = block_on(laptop.pool_invite(&laptop_keys, "Worker", DONATE)).unwrap();
    block_on(worker.pool_join(
        &invite.authority_device,
        &invite.code,
        vec![address(&laptop)],
    ))
    .unwrap();
    sees(&laptop, &[&worker]);
    sees(&worker, &[&laptop]);
    let input = dir.path().join("input.txt");
    std::fs::write(&input, "one\ntwo\nthree\n").unwrap();

    // Not granted here yet: refused before anything leaves.
    assert!(matches!(
        block_on(laptop.work_submit(&id(&worker), "file.inspect", &input)),
        Err(PoolError::NotGranted { .. })
    ));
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
    eventually("the worker's grant on the worker", || {
        worker
            .pool_show(&keys(dir.path(), "worker"))
            .unwrap()
            .is_some_and(|p| p.members.iter().any(|m| !m.grants.is_empty()))
    });
    // The laptop's own grant, not yet sent to the worker: the laptop lets
    // it go, and the worker refuses it on arrival, before fetching the
    // input, from what it holds.
    laptop
        .pool_grant(
            &laptop_keys,
            &id(&laptop),
            "file.inspect",
            Side::Request,
            "files",
        )
        .unwrap();
    let refused = block_on(laptop.work_submit(&id(&worker), "file.inspect", &input)).unwrap();
    eventually("the refusal on the laptop", || {
        state(&laptop, Role::Requester, &refused) == Some(TaskState::Declined)
    });
    let shown = task(&laptop, Role::Requester, &refused).unwrap();
    assert_eq!(shown.failure, Some(Failure::NotAllowed));
    assert!(shown.note.unwrap().contains("grant"), "says why");
    assert!(
        task(&worker, Role::Worker, &refused).is_none(),
        "nothing recorded"
    );

    // Granted on both: it arrives, its input comes, and it waits for the
    // worker's person. Its answer is lost once: the laptop sends it again,
    // and the worker answers from its record, creating nothing twice.
    block_on(laptop.pool_sync()).unwrap();
    eventually("the laptop's grant on the worker", || {
        worker
            .pool_show(&keys(dir.path(), "worker"))
            .unwrap()
            .is_some_and(|p| {
                p.members
                    .iter()
                    .any(|m| m.member == id(&laptop) && !m.grants.is_empty())
            })
    });
    laptop.lose_next_answers(1);
    let approved = block_on(laptop.work_submit(&id(&worker), "file.inspect", &input)).unwrap();
    eventually("the task waiting on the worker", || {
        worker
            .work_pending()
            .unwrap()
            .iter()
            .any(|t| t.id == approved)
    });
    let pending = worker.work_pending().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].peer_name, "Laptop");
    assert_eq!(pending[0].workload.as_deref(), Some("files"));
    assert_eq!(pending[0].input_bytes, 14);
    assert_eq!(pending[0].max_seconds, Some(300));
    block_on(worker.work_approve(&approved[..8])).unwrap();
    assert_eq!(
        state(&worker, Role::Worker, &approved),
        Some(TaskState::Queued)
    );
    eventually("Queued on the laptop", || {
        state(&laptop, Role::Requester, &approved) == Some(TaskState::Queued)
    });
    // Approving again is refused: it isn't waiting any more.
    assert!(block_on(worker.work_approve(&approved)).is_err());
    let on_worker: Vec<_> = worker
        .work_status()
        .unwrap()
        .into_iter()
        .filter(|t| t.role == Role::Worker)
        .collect();
    assert_eq!(
        on_worker.len(),
        1,
        "the repeated submission made nothing new"
    );

    // Declined by the worker's person.
    let declined = block_on(laptop.work_submit(&id(&worker), "file.inspect", &input)).unwrap();
    eventually("the second task waiting", || {
        worker
            .work_pending()
            .unwrap()
            .iter()
            .any(|t| t.id == declined)
    });
    block_on(worker.work_decline(&declined)).unwrap();
    eventually("Declined on the laptop", || {
        state(&laptop, Role::Requester, &declined) == Some(TaskState::Declined)
    });
    assert_eq!(
        task(&laptop, Role::Requester, &declined).unwrap().failure,
        None
    );

    // Cancelled by the requester while it waits.
    let cancelled = block_on(laptop.work_submit(&id(&worker), "file.inspect", &input)).unwrap();
    eventually("the third task waiting", || {
        worker
            .work_pending()
            .unwrap()
            .iter()
            .any(|t| t.id == cancelled)
    });
    let asked = block_on(laptop.work_cancel(&cancelled)).unwrap();
    assert!(asked.cancel_requested);
    eventually("Cancelled on both", || {
        state(&worker, Role::Worker, &cancelled) == Some(TaskState::Cancelled)
            && state(&laptop, Role::Requester, &cancelled) == Some(TaskState::Cancelled)
    });
    assert_eq!(
        task(&laptop, Role::Requester, &cancelled)
            .unwrap()
            .cancelled,
        Some(CancelCause::Requested)
    );
    assert!(worker.work_pending().unwrap().is_empty());

    // Still only pool items between them.
    assert!(laptop.devices().is_empty());
    assert!(worker.devices().is_empty());
}

#[test]
fn a_device_outside_the_pool_can_submit_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let stranger = device(dir.path(), "stranger");
    let worker = device(dir.path(), "worker");
    let input = dir.path().join("input.txt");
    std::fs::write(&input, "x").unwrap();
    assert_eq!(
        block_on(stranger.work_submit(&id(&worker), "file.inspect", &input)),
        Err(PoolError::NoNetwork)
    );
    assert!(matches!(
        block_on(stranger.work_submit(&id(&worker), "shell.run", &input)),
        Err(PoolError::BadCapability(_))
    ));
    assert!(stranger.work_status().unwrap().is_empty());
}
