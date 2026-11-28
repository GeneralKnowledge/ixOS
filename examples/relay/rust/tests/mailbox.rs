//! The mailbox (N3 step 3, examples/relay/docs/relay-mailbox.md): a note
//! for a device that is closed is left, sealed, in its mailbox; when the
//! device opens it collects the note, saves it once and leaves a receipt,
//! and the sender's delivery ends Done without the two ever meeting again.
//! A relay, a lookup server and a mailbox server run in process.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chat_core::MessageStatus;
use relay_core::mailbox_server::{start, ServeOptions};
use relay_core::{
    CodeSend, Direction, Item, NearbyDevice, RelayCore, RelayServers, TransferStatus,
};

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    forge_runtime::block_on(future)
}

/// Opens a device, waiting while a closing one still holds its folder.
fn device(dir: &Path, name: &str) -> Arc<RelayCore> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match RelayCore::with_default_servers(
            dir.join(name).to_string_lossy().into_owned(),
            name.into(),
            RelayServers::default(),
        ) {
            Ok(core) => return core,
            Err(err) => {
                assert!(Instant::now() < deadline, "couldn't open {name}: {err}");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn close(core: Arc<RelayCore>) {
    core.shutdown();
    let closing = Arc::downgrade(&core);
    drop(core);
    let deadline = Instant::now() + Duration::from_secs(45);
    while closing.strong_count() > 0 {
        assert!(Instant::now() < deadline, "Relay didn't close");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn sees(core: &RelayCore, other: &RelayCore) {
    let service = block_on(other.device_service()).unwrap();
    core.devices_nearby(vec![NearbyDevice {
        endpoint_id: service.endpoint_id,
        addresses: vec![format!("127.0.0.1:{}", service.port)],
    }]);
}

fn trust_each_other(dir: &Path, phone: &RelayCore, laptop: &RelayCore) {
    let file = dir.join("hello.txt");
    std::fs::write(&file, b"hello").unwrap();
    laptop
        .send_with_code(file.to_string_lossy().into_owned())
        .unwrap();
    eventually("a code", || {
        matches!(laptop.code_send_status(), CodeSend::Waiting { .. })
    });
    let CodeSend::Waiting {
        code,
        port,
        endpoint_id,
        ..
    } = laptop.code_send_status()
    else {
        unreachable!()
    };
    block_on(phone.receive_with_code(code, vec![format!("127.0.0.1:{port}")], endpoint_id))
        .unwrap();
    eventually("the laptop's trust offer", || {
        laptop.trust_offer().is_some()
    });
    let on_phone = phone.trust_offer().unwrap();
    let on_laptop = laptop.trust_offer().unwrap();
    block_on(phone.trust_device(on_phone.endpoint_id)).unwrap();
    block_on(laptop.trust_device(on_laptop.endpoint_id)).unwrap();
}

/// What `core` has from the device called `from`, oldest first.
fn notes_from(core: &RelayCore, from: &str) -> Vec<String> {
    let Some(device) = core.devices().into_iter().find(|d| d.name == from) else {
        return Vec::new();
    };
    core.device_messages(&device.endpoint_id)
        .unwrap()
        .into_iter()
        .filter(|m| m.author_id == device.endpoint_id && m.attachments.is_empty())
        .map(|m| m.body)
        .collect()
}

#[test]
fn a_note_for_a_closed_device_goes_through_the_mailbox_once_with_a_receipt() {
    // They meet once directly: each Hello tells the other its mailbox.
    through_the_mailbox(|phone, laptop, laptop_id| {
        block_on(phone.send_note_as_older_build(laptop_id.into(), "hello".into())).unwrap();
        eventually("the first note", || {
            notes_from(laptop, "phone") == ["hello"]
        });
        vec!["hello".to_string()]
    });
}

/// Asking a device anything (here, how it is) says Hello too: the asker
/// learns its mailbox without sending it an item first.
#[test]
fn asking_a_device_how_it_is_is_enough_to_learn_its_mailbox() {
    through_the_mailbox(|phone, _, laptop_id| {
        block_on(phone.device_status(laptop_id.into())).unwrap();
        vec![]
    });
}

/// The phone and the laptop meet (`meet` returns the notes the laptop got
/// from it); then a note for the closed laptop goes through the mailbox.
fn through_the_mailbox(meet: impl Fn(&RelayCore, &RelayCore, &str) -> Vec<String>) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let lookup_url = rt.block_on(pkarr_relay());
    let mut relay = iroh_relay::server::RelayConfig::new((std::net::Ipv4Addr::LOCALHOST, 0));
    relay.tls = None;
    let mut config = iroh_relay::server::ServerConfig::default();
    config.relay = Some(relay);
    let relay_server = rt
        .block_on(iroh_relay::server::Server::spawn(config))
        .unwrap();
    let relay_url = format!("http://{}", relay_server.http_addr().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let mailbox = rt
        .block_on(start(&ServeOptions {
            dir: dir.path().join("mailbox"),
            port: 0,
            relay: Some(relay_url.parse().unwrap()),
            lookup: Some(lookup_url.parse().unwrap()),
        }))
        .unwrap();
    // It publishes its record (naming its relay) once it has connected
    // to the relay: devices find it by key through that.
    let record = format!("{lookup_url}/{}", z32(&mailbox.id()));
    eventually("the mailbox's record", || {
        rt.block_on(async { http_ok(&record).await })
    });
    let servers = RelayServers {
        relay_url: Some(relay_url),
        lookup_url: Some(lookup_url.clone()),
        mailbox: Some(mailbox.id().to_string()),
    };

    let phone = device(dir.path(), "phone");
    let laptop = device(dir.path(), "laptop");
    for core in [&phone, &laptop] {
        block_on(core.device_service()).unwrap();
        block_on(core.set_servers(servers.clone())).unwrap();
    }
    trust_each_other(dir.path(), &phone, &laptop);
    let laptop_id = phone
        .devices()
        .into_iter()
        .find(|d| d.name == "laptop")
        .unwrap()
        .endpoint_id;

    sees(&phone, &laptop);
    let mut expected = meet(&phone, &laptop, &laptop_id);
    // Having told the phone its pass, the laptop registers it, and the
    // phone the laptop's.
    eventually("both passes registered", || {
        mailbox.store.passes_of(&id_bytes(&laptop_id)) == 1
            && mailbox.store.passes_of(&id_bytes(&phone_id(&laptop))) == 1
    });

    // A group of the two, while both are open.
    let group = block_on(phone.create_group("Us".into(), vec![laptop_id.clone()]))
        .unwrap()
        .id;
    eventually("the group on the laptop", || {
        block_on(laptop.groups())
            .unwrap()
            .iter()
            .any(|g| g.id == group)
    });

    // The laptop closes. A note for it is left in its mailbox.
    close(laptop);
    let away =
        block_on(phone.send_note_as_older_build(laptop_id.clone(), "while away".into())).unwrap();
    assert!(
        matches!(
            away.status,
            TransferStatus::Waiting | TransferStatus::InMailbox
        ),
        "{:?}",
        away.status
    );
    eventually("the note in the mailbox", || {
        mailbox_has(&mailbox, &laptop_id)
    });
    let status = |phone: &RelayCore, id: u64| {
        phone
            .transfers()
            .into_iter()
            .find(|t| t.id == id)
            .map(|t| t.status)
    };
    eventually("its row says In the Mailbox", || {
        status(&phone, away.id) == Some(TransferStatus::InMailbox)
    });
    // Sealed in the mailbox, it is out of the phone's hands: the mailbox
    // has no withdraw, so Cancel Sending must not call it Cancelled.
    phone.cancel_transfer(away.id);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        status(&phone, away.id),
        Some(TransferStatus::InMailbox),
        "a note in the mailbox can't be cancelled"
    );
    // Removing its row only takes the row away; it still arrives.
    let removed = block_on(
        phone.send_note_as_older_build(laptop_id.clone(), "removed but still sent".into()),
    )
    .unwrap();
    eventually("the second note in the mailbox", || {
        status(&phone, removed.id) == Some(TransferStatus::InMailbox)
    });
    block_on(phone.remove_transfer(removed.id)).unwrap();
    assert_eq!(status(&phone, removed.id), None);
    // A message too: its bubble says it is in the mailbox.
    let message =
        block_on(phone.send_device_message(&laptop_id, "a message while away".into())).unwrap();
    let mine = |phone: &RelayCore| {
        phone
            .device_messages(&laptop_id)
            .unwrap()
            .into_iter()
            .find(|m| m.id == message.id)
            .unwrap()
    };
    eventually("the message in the mailbox", || mine(&phone).in_mailbox);
    assert_eq!(mine(&phone).status, MessageStatus::Queued);
    // A photo and a folder: their blobs go into the mailbox too.
    let photo = dir.path().join("photo.jpg");
    std::fs::write(&photo, b"a photo while away").unwrap();
    let folder = dir.path().join("trip");
    std::fs::create_dir_all(folder.join("day 1")).unwrap();
    std::fs::write(folder.join("plan.txt"), b"the plan").unwrap();
    std::fs::write(folder.join("day 1").join("map.txt"), b"a map").unwrap();
    let mut files = Vec::new();
    for path in [&photo, &folder] {
        let sent = block_on(
            phone.send_to_device(laptop_id.clone(), vec![path.to_string_lossy().into_owned()]),
        )
        .unwrap();
        // Waiting, or already In the Mailbox if the outbox left it there
        // before the send returned.
        assert!(
            matches!(
                sent.status,
                TransferStatus::Waiting | TransferStatus::InMailbox
            ),
            "{:?}",
            sent.status
        );
        files.push(sent.id);
    }
    // And a photo in the group: its blobs go the same way.
    let beach = dir.path().join("beach.jpg");
    std::fs::write(&beach, b"a group photo while away").unwrap();
    let in_group =
        block_on(phone.send_group_file(&group, beach.to_string_lossy().into_owned())).unwrap();
    // Two notes, the message, the photo, the folder and the group photo.
    eventually("the files in the mailbox", || {
        mailbox.store.waiting_for(&id_bytes(&laptop_id)) == 6
    });

    // The laptop opens again and collects it: once, with a receipt.
    let laptop = device(dir.path(), "laptop");
    block_on(laptop.device_service()).unwrap();
    expected.push("while away".into());
    expected.push("removed but still sent".into());
    expected.push("a message while away".into());
    eventually("the note from the mailbox", || {
        notes_from(&laptop, "phone") == expected
    });
    // The laptop left a receipt in the phone's mailbox. The phone only
    // collects here (it never tries the laptop directly), so Done comes
    // from the receipt; its own collector may get there first.
    let phone_key = phone_id(&laptop);
    eventually("the receipt", || {
        phone.collect_mailbox();
        phone
            .transfers()
            .iter()
            .find(|t| t.id == away.id)
            .is_some_and(|t| t.status == TransferStatus::Done)
    });
    // The files are saved once, whole, in the laptop's received folder.
    eventually("the files from the mailbox", || {
        received_files(&laptop).len() == 2
    });
    let got = received_files(&laptop);
    assert_eq!(std::fs::read(&got[0]).unwrap(), b"a photo while away");
    assert_eq!(std::fs::read(got[1].join("plan.txt")).unwrap(), b"the plan");
    assert_eq!(
        std::fs::read(got[1].join("day 1").join("map.txt")).unwrap(),
        b"a map"
    );
    eventually("the files' receipts", || {
        phone.collect_mailbox();
        let transfers = phone.transfers();
        files.iter().all(|id| {
            transfers
                .iter()
                .any(|t| t.id == *id && t.status == TransferStatus::Done)
        })
    });
    eventually("the message's receipt", || {
        phone.collect_mailbox();
        mine(&phone).status == MessageStatus::Sent
    });
    // The group photo is in the laptop's group, and the phone has the
    // receipt for it.
    let photo = || {
        laptop
            .group_messages(&group)
            .unwrap()
            .into_iter()
            .find(|m| m.id == in_group.id)
    };
    eventually("the group photo from the mailbox", || photo().is_some());
    let photo = photo().unwrap();
    let saved = laptop.device_attachment(&photo.attachments[0].id).unwrap();
    assert_eq!(std::fs::read(saved).unwrap(), b"a group photo while away");
    eventually("the group photo's receipt", || {
        phone.collect_mailbox();
        phone
            .group_delivery(group.clone(), in_group.id.clone())
            .unwrap()
            .delivered
            == 1
    });
    assert!(
        !mine(&phone).in_mailbox,
        "delivered, so no longer in the mailbox"
    );
    // Nothing more arrives, and the mailbox is empty.
    laptop.deliver_waiting();
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(notes_from(&laptop, "phone"), expected);
    assert!(!mailbox_has(&mailbox, &laptop_id));
    assert!(!mailbox_has(&mailbox, &phone_key));
    close(laptop);
    close(phone);
}

/// Where `core` saved the files it received, oldest first.
fn received_files(core: &RelayCore) -> Vec<std::path::PathBuf> {
    let mut got: Vec<_> = core
        .transfers()
        .into_iter()
        .filter(|t| t.direction == Direction::Received && t.status == TransferStatus::Done)
        .filter_map(|t| match t.item {
            Item::File {
                path: Some(path), ..
            } => Some((t.id, std::path::PathBuf::from(path))),
            _ => None,
        })
        .collect();
    got.sort_by_key(|(id, _)| *id);
    got.into_iter().map(|(_, path)| path).collect()
}

fn phone_id(laptop: &RelayCore) -> String {
    laptop
        .devices()
        .into_iter()
        .find(|d| d.name == "phone")
        .unwrap()
        .endpoint_id
}

fn id_bytes(id: &str) -> [u8; 32] {
    *id.parse::<iroh::PublicKey>().unwrap().as_bytes()
}

fn mailbox_has(mailbox: &relay_core::mailbox_server::Running, id: &str) -> bool {
    mailbox.store.waiting_for(&id_bytes(id)) > 0
}

/// A pkarr relay as Relay's lookup server runs one: signed records put
/// and got by key, in memory. (iroh's test server only takes them.)
async fn pkarr_relay() -> String {
    use axum::body::Bytes;
    use axum::extract::{Path as UrlPath, State};
    use axum::http::StatusCode;
    use std::collections::HashMap;
    use std::sync::Mutex;
    type Records = Arc<Mutex<HashMap<String, Bytes>>>;
    async fn put(
        State(records): State<Records>,
        UrlPath(key): UrlPath<String>,
        body: Bytes,
    ) -> StatusCode {
        records.lock().unwrap().insert(key, body);
        StatusCode::NO_CONTENT
    }
    async fn get(
        State(records): State<Records>,
        UrlPath(key): UrlPath<String>,
    ) -> Result<Bytes, StatusCode> {
        records
            .lock()
            .unwrap()
            .get(&key)
            .cloned()
            .ok_or(StatusCode::NOT_FOUND)
    }
    let app = axum::Router::new()
        .route("/pkarr/{key}", axum::routing::put(put).get(get))
        .with_state(Records::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/pkarr")
}

/// An endpoint id as pkarr names it: z-base-32.
fn z32(id: &iroh::EndpointId) -> String {
    const ALPHABET: &[u8] = b"ybndrfg8ejkmcpqxot1uwisza345h769";
    let mut out = String::new();
    let (mut buffer, mut bits) = (0u32, 0);
    for byte in id.as_bytes() {
        buffer = (buffer << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// Whether `url` answers 200.
async fn http_ok(url: &str) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let url: url::Url = url.parse().unwrap();
    let Ok(mut stream) =
        tokio::net::TcpStream::connect((url.host_str().unwrap(), url.port().unwrap())).await
    else {
        return false;
    };
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        url.path()
    );
    if stream.write_all(request.as_bytes()).await.is_err() {
        return false;
    }
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer).await;
    answer.starts_with(b"HTTP/1.1 200")
}
