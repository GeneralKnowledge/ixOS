//! Workshop W1 (docs/relay-workshop.md): a device sees the Workshop
//! capabilities another of the person's devices offers it, and only those
//! it was granted. Two Relay devices on one machine, over localhost.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use relay_core::workshop::Approval;
use relay_core::{CodeSend, NearbyDevice, RelayCore, RelayError, WorkLevel};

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
    core.receive_into(
        dir.join(name)
            .join("Received")
            .to_string_lossy()
            .into_owned(),
    )
    .unwrap();
    core
}

fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn id(core: &RelayCore) -> String {
    block_on(core.device_service()).unwrap().endpoint_id
}

/// `a` and `b` make one code transfer and trust each other.
fn pair(dir: &Path, a: &RelayCore, b: &RelayCore) {
    let file = dir.join("hello.txt");
    std::fs::write(&file, b"hello").unwrap();
    a.send_with_code(file.to_string_lossy().into_owned())
        .unwrap();
    eventually("a code", || {
        matches!(a.code_send_status(), CodeSend::Waiting { .. })
    });
    let CodeSend::Waiting {
        code,
        port,
        endpoint_id,
        ..
    } = a.code_send_status()
    else {
        unreachable!()
    };
    block_on(b.receive_with_code(code, vec![format!("127.0.0.1:{port}")], endpoint_id)).unwrap();
    eventually("both offers", || {
        a.trust_offer().is_some() && b.trust_offer().is_some()
    });
    for core in [a, b] {
        let offer = core.trust_offer().unwrap();
        block_on(core.trust_device(offer.endpoint_id)).unwrap();
    }
}

/// Tells `core` where `other` is, as Bonjour would.
fn sees(core: &RelayCore, other: &RelayCore) {
    let service = block_on(other.device_service()).unwrap();
    core.devices_nearby(vec![NearbyDevice {
        endpoint_id: service.endpoint_id,
        addresses: vec![format!("127.0.0.1:{}", service.port)],
    }]);
}

fn offers_work(asker: &RelayCore, other: &str) -> bool {
    block_on(asker.device_status(other.to_string()))
        .unwrap()
        .offers
        .iter()
        .any(|o| o == "work")
}

fn declined(asker: &RelayCore, other: &str) -> bool {
    match block_on(asker.work_catalog(other.to_string())) {
        Err(RelayError::Declined { .. }) => true,
        other => panic!("declined, but got {other:?}"),
    }
}

#[test]
fn a_device_sees_only_the_work_it_was_granted() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = device(dir.path(), "laptop");
    let phone = device(dir.path(), "phone");
    pair(dir.path(), &laptop, &phone);
    sees(&phone, &laptop);
    sees(&laptop, &phone);
    let (laptop_id, phone_id) = (id(&laptop), id(&phone));
    let inspect = "file.inspect".to_string();

    // Trusted, nothing offered, nothing granted: nothing to see.
    assert!(declined(&phone, &laptop_id));
    assert!(!offers_work(&phone, &laptop_id));

    // Offered, but not granted: still nothing; and granted but not
    // offered is nothing either.
    block_on(laptop.set_work_offered(inspect.clone(), true)).unwrap();
    assert!(declined(&phone, &laptop_id));
    block_on(laptop.set_work_offered(inspect.clone(), false)).unwrap();
    // Trusted isn't enough to be granted work: the phone must be marked
    // as one of the person's own.
    assert!(matches!(
        block_on(laptop.set_work_grant(phone_id.clone(), inspect.clone(), WorkLevel::EachTask)),
        Err(relay_core::workshop::WorkError::NotMine { .. })
    ));
    block_on(laptop.set_mine(phone_id.clone(), true)).unwrap();
    block_on(phone.set_mine(laptop_id.clone(), true)).unwrap();
    block_on(laptop.set_work_grant(phone_id.clone(), inspect.clone(), WorkLevel::EachTask))
        .unwrap();
    assert!(declined(&phone, &laptop_id));
    assert!(!offers_work(&phone, &laptop_id));

    // Offered and granted: seen, with how its tasks are approved.
    block_on(laptop.set_work_offered(inspect.clone(), true)).unwrap();
    assert!(offers_work(&phone, &laptop_id));
    let catalog = block_on(phone.work_catalog(laptop_id.clone())).unwrap();
    assert_eq!(catalog.entries.len(), 1);
    assert_eq!(catalog.entries[0].descriptor.name, "file.inspect");
    assert_eq!(catalog.entries[0].descriptor.version, 1);
    assert_eq!(catalog.entries[0].approval, Approval::EachTask);
    assert!(catalog.hardware.cpus >= 1);
    assert!(catalog.is_fresh(catalog.asked_ms));
    assert!(
        !catalog.is_fresh(catalog.asked_ms + 61_000),
        "a catalog is a lease, not a promise"
    );
    assert_eq!(phone.last_work_catalog(&laptop_id), Some(catalog));

    block_on(laptop.set_work_grant(phone_id.clone(), inspect.clone(), WorkLevel::Automatic))
        .unwrap();
    let catalog = block_on(phone.work_catalog(laptop_id.clone())).unwrap();
    assert_eq!(catalog.entries[0].approval, Approval::Automatic);

    // The grant is the laptop's to give: the phone granting the laptop
    // something changes nothing on the laptop.
    block_on(laptop.set_work_grant(phone_id.clone(), inspect.clone(), WorkLevel::Off)).unwrap();
    block_on(phone.set_work_offered(inspect.clone(), true)).unwrap();
    block_on(phone.set_work_grant(laptop_id.clone(), inspect.clone(), WorkLevel::EachTask))
        .unwrap();
    assert!(declined(&phone, &laptop_id));
    assert!(!offers_work(&phone, &laptop_id));
    assert_eq!(
        phone.last_work_catalog(&laptop_id),
        None,
        "a refusal forgets what it said before"
    );
    // ...though the laptop now sees the phone's.
    assert_eq!(
        block_on(laptop.work_catalog(phone_id.clone()))
            .unwrap()
            .entries
            .len(),
        1
    );

    // Never a person's device.
    block_on(laptop.set_person(phone_id.clone(), Some("Sam".into()))).unwrap();
    assert_eq!(
        block_on(laptop.set_work_grant(phone_id.clone(), inspect.clone(), WorkLevel::EachTask)),
        Err(relay_core::workshop::WorkError::PersonsDevice)
    );
    block_on(laptop.set_person(phone_id.clone(), None)).unwrap();

    // Revoked: refused, and trusting again brings nothing back.
    block_on(laptop.set_work_grant(phone_id.clone(), inspect.clone(), WorkLevel::EachTask))
        .unwrap();
    assert_eq!(
        block_on(phone.work_catalog(laptop_id.clone()))
            .unwrap()
            .entries
            .len(),
        1
    );
    block_on(laptop.revoke_device(phone_id.clone())).unwrap();
    assert!(matches!(
        block_on(phone.work_catalog(laptop_id.clone())),
        Err(RelayError::Declined { .. } | RelayError::Refused)
    ));
    assert!(laptop.work_grants(&phone_id).is_empty());
}
