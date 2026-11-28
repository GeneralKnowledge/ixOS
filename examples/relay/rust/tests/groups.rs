//! Group chats (N7, docs/relay-groups.md): a group message goes once to
//! each member through Relay's outbox; only the admin changes the group; a
//! removed member gets nothing after; a member that is away gets what it
//! missed when it is back, once. Three Relay devices on one machine.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chat_core::MessageStatus;
use relay_core::chat::{ChatCore, ChatMessageStatus};
use relay_core::{CodeSend, NearbyDevice, RelayCore};

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    forge_runtime::block_on(future)
}

/// Opens a device, waiting while a closing one still holds its folder.
fn device(dir: &Path, name: &str) -> Arc<RelayCore> {
    let deadline = Instant::now() + Duration::from_secs(15);
    let core = loop {
        match RelayCore::with_default_servers(
            dir.join(name).to_string_lossy().into_owned(),
            name.into(),
            relay_core::RelayServers::default(),
        ) {
            Ok(core) => break core,
            Err(err) => {
                assert!(Instant::now() < deadline, "couldn't open {name}: {err}");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    };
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
    let deadline = Instant::now() + Duration::from_secs(30);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `core` sees `others` nearby (the whole list: it replaces the last).
fn sees(core: &RelayCore, others: &[&RelayCore]) {
    let nearby = others
        .iter()
        .map(|other| {
            let service = block_on(other.device_service()).unwrap();
            NearbyDevice {
                endpoint_id: service.endpoint_id,
                addresses: vec![format!("127.0.0.1:{}", service.port)],
            }
        })
        .collect();
    core.devices_nearby(nearby);
}

fn id_of(core: &RelayCore) -> String {
    block_on(core.device_service()).unwrap().endpoint_id
}

/// `a` and `b` make one code transfer and trust each other.
fn pair(dir: &Path, a: &RelayCore, b: &RelayCore) {
    let file = dir.join("hello.txt");
    std::fs::write(&file, b"hello").unwrap();
    b.send_with_code(file.to_string_lossy().into_owned())
        .unwrap();
    eventually("a code", || {
        matches!(b.code_send_status(), CodeSend::Waiting { .. })
    });
    let CodeSend::Waiting {
        code,
        port,
        endpoint_id,
        ..
    } = b.code_send_status()
    else {
        unreachable!()
    };
    block_on(a.receive_with_code(code, vec![format!("127.0.0.1:{port}")], endpoint_id)).unwrap();
    eventually("b's trust offer", || b.trust_offer().is_some());
    let on_a = a.trust_offer().unwrap();
    let on_b = b.trust_offer().unwrap();
    block_on(a.trust_device(on_a.endpoint_id)).unwrap();
    block_on(b.trust_device(on_b.endpoint_id)).unwrap();
}

/// Three devices, each trusting the other two.
fn three(dir: &Path) -> (Arc<RelayCore>, Arc<RelayCore>, Arc<RelayCore>) {
    let phone = device(dir, "phone");
    let laptop = device(dir, "laptop");
    let tablet = device(dir, "tablet");
    pair(dir, &phone, &laptop);
    pair(dir, &phone, &tablet);
    pair(dir, &laptop, &tablet);
    sees(&phone, &[&laptop, &tablet]);
    sees(&laptop, &[&phone, &tablet]);
    sees(&tablet, &[&phone, &laptop]);
    (phone, laptop, tablet)
}

/// What members wrote in the group, without its event lines.
fn bodies(core: &RelayCore, group: &str) -> Vec<String> {
    core.group_messages(group)
        .unwrap()
        .into_iter()
        .filter(|m| !m.is_event())
        .map(|m| m.body)
        .collect()
}

/// The group's event lines ("phone added tablet"), oldest first.
fn events(core: &RelayCore, group: &str) -> Vec<String> {
    core.group_messages(group)
        .unwrap()
        .into_iter()
        .filter(|m| m.is_event())
        .map(|m| m.body)
        .collect()
}

fn in_group(core: &RelayCore, group: &str) -> bool {
    block_on(core.groups())
        .unwrap()
        .iter()
        .any(|g| g.id == group && !g.left)
}

#[test]
fn a_group_message_reaches_every_member_and_only_the_admin_changes_the_group() {
    let dir = tempfile::tempdir().unwrap();
    let (phone, laptop, tablet) = three(dir.path());
    let (laptop_id, tablet_id) = (id_of(&laptop), id_of(&tablet));

    let group =
        block_on(phone.create_group("Family".into(), vec![laptop_id.clone(), tablet_id.clone()]))
            .unwrap();
    assert!(group.is_admin);
    assert_eq!(group.members.len(), 3);
    let id = group.id.clone();
    eventually("the group on the laptop and tablet", || {
        in_group(&laptop, &id) && in_group(&tablet, &id)
    });
    let on_tablet = block_on(tablet.group(id.clone())).unwrap();
    assert_eq!(on_tablet.name, "Family");
    assert!(!on_tablet.is_admin);

    // The admin's message reaches both.
    let sent = block_on(phone.send_group_message(&id, "dinner at seven".into())).unwrap();
    assert_eq!(sent.status, MessageStatus::Sent);
    let d = phone.group_delivery(id.clone(), sent.id.clone()).unwrap();
    assert_eq!((d.delivered, d.of), (2, 2));
    assert_eq!(bodies(&laptop, &id), ["dinner at seven"]);
    assert_eq!(bodies(&tablet, &id), ["dinner at seven"]);

    // A member's message reaches the admin and the other member, by name.
    block_on(tablet.send_group_message(&id, "I'll bring bread".into())).unwrap();
    eventually("the tablet's message everywhere", || {
        bodies(&phone, &id).len() == 2 && bodies(&laptop, &id).len() == 2
    });
    let on_laptop = laptop.group_messages(&id).unwrap();
    assert_eq!(on_laptop[1].author, "tablet");
    assert_eq!(on_laptop[1].author_id, tablet_id);

    // Only the admin changes it.
    assert!(block_on(laptop.rename_group(id.clone(), "Mine".into())).is_err());
    block_on(phone.rename_group(id.clone(), "Family dinners".into())).unwrap();
    eventually("the new name on the tablet", || {
        block_on(tablet.group(id.clone())).unwrap().name == "Family dinners"
    });

    // Two changes at once: neither is lost. One made from a version
    // that changed meanwhile is refused.
    let (one, two) = block_on(async {
        tokio::join!(
            phone.rename_group(id.clone(), "One".into()),
            phone.rename_group(id.clone(), "Two".into())
        )
    });
    let worked = [&one, &two].iter().filter(|r| r.is_ok()).count() as u64;
    assert!(worked >= 1);
    let version = |core: &RelayCore| block_on(core.groups()).unwrap()[0].clone();
    let before = version(&phone);
    eventually("the same name on the tablet", || {
        block_on(tablet.group(id.clone())).unwrap().name == before.name
    });

    // Removed: the tablet learns it's out, and gets nothing after.
    block_on(phone.remove_group_member(id.clone(), tablet_id.clone())).unwrap();
    eventually("the tablet out", || !in_group(&tablet, &id));
    assert!(block_on(tablet.send_group_message(&id, "still here?".into())).is_err());
    let after = block_on(phone.send_group_message(&id, "just us".into())).unwrap();
    let d = phone.group_delivery(id.clone(), after.id.clone()).unwrap();
    assert_eq!((d.delivered, d.of), (1, 1));
    eventually("the laptop has it", || bodies(&laptop, &id).len() == 3);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(bodies(&tablet, &id).len(), 2, "nothing after the removal");
}

/// A message and a file queued for a member that is then removed are
/// never sent to it: it hears only that it's out, and the others' copies
/// still end.
#[test]
fn what_was_queued_for_a_removed_member_isnt_sent_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let (phone, laptop, tablet) = three(dir.path());
    let (laptop_id, tablet_id) = (id_of(&laptop), id_of(&tablet));
    let id = block_on(phone.create_group("Trip".into(), vec![laptop_id, tablet_id.clone()]))
        .unwrap()
        .id;
    eventually("the group on the laptop and tablet", || {
        in_group(&laptop, &id) && in_group(&tablet, &id)
    });

    // The tablet is away while a message and a photo wait for it, and
    // then it's removed.
    drop(tablet);
    std::thread::sleep(Duration::from_millis(500));
    let message = block_on(phone.send_group_message(&id, "only for now".into())).unwrap();
    let photo = dir.path().join("plan.txt");
    std::fs::write(&photo, b"the plan").unwrap();
    let file = block_on(phone.send_group_file(&id, photo.to_string_lossy().into_owned())).unwrap();
    block_on(phone.remove_group_member(id.clone(), tablet_id)).unwrap();

    // Back: it hears it's out, and nothing queued before.
    let tablet = device(dir.path(), "tablet");
    sees(&phone, &[&laptop, &tablet]);
    sees(&tablet, &[&phone, &laptop]);
    sees(&laptop, &[&phone, &tablet]);
    eventually("the tablet out", || !in_group(&tablet, &id));
    std::thread::sleep(Duration::from_millis(300));
    assert!(bodies(&tablet, &id).is_empty(), "nothing after it went");
    // Each is sent: the laptop has it, and nothing waits for the tablet.
    for sent in [&message, &file] {
        eventually("sent to the laptop", || {
            phone
                .group_messages(&id)
                .unwrap()
                .iter()
                .any(|m| m.id == sent.id && m.status == MessageStatus::Sent)
        });
        let d = phone.group_delivery(id.clone(), sent.id.clone()).unwrap();
        assert_eq!(d.delivered, 1);
    }
}

#[test]
fn members_the_admin_introduced_talk_in_the_group_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let phone = device(dir.path(), "phone");
    let laptop = device(dir.path(), "laptop");
    let tablet = device(dir.path(), "tablet");
    // The laptop and the tablet each paired with the phone, never with
    // each other.
    pair(dir.path(), &phone, &laptop);
    pair(dir.path(), &phone, &tablet);
    sees(&phone, &[&laptop, &tablet]);
    sees(&laptop, &[&phone, &tablet]);
    sees(&tablet, &[&phone, &laptop]);
    let (laptop_id, tablet_id) = (id_of(&laptop), id_of(&tablet));

    let group =
        block_on(phone.create_group("Trip".into(), vec![laptop_id.clone(), tablet_id.clone()]))
            .unwrap();
    let id = group.id.clone();
    eventually("the group on the laptop and tablet", || {
        in_group(&laptop, &id) && in_group(&tablet, &id)
    });
    let on_laptop = block_on(laptop.group(id.clone())).unwrap();
    let tablet_there = on_laptop
        .members
        .iter()
        .find(|m| m.endpoint_id == tablet_id)
        .unwrap();
    assert!(!tablet_there.trusted, "introduced, not paired");

    // The laptop's message reaches the tablet it never paired with.
    let sent = block_on(laptop.send_group_message(&id, "boarding now".into())).unwrap();
    eventually("the laptop's message on the tablet", || {
        bodies(&tablet, &id) == ["boarding now"]
    });
    eventually("both copies delivered", || {
        let d = laptop.group_delivery(id.clone(), sent.id.clone()).unwrap();
        (d.delivered, d.of) == (2, 2)
    });
    assert_eq!(tablet.group_messages(&id).unwrap()[0].author, "laptop");

    // And back.
    block_on(tablet.send_group_message(&id, "save me a seat".into())).unwrap();
    eventually("the tablet's message on the laptop", || {
        bodies(&laptop, &id).len() == 2
    });

    // Only group items: the two aren't trusted devices of each other.
    assert!(tablet.devices().iter().all(|d| d.endpoint_id != laptop_id));

    // Removed by the admin: the laptop no longer sends to the tablet.
    block_on(phone.remove_group_member(id.clone(), tablet_id.clone())).unwrap();
    eventually("the tablet out", || !in_group(&tablet, &id));
    eventually("the laptop has the removal", || {
        block_on(laptop.group(id.clone())).unwrap().members.len() == 2
    });
    let after = block_on(laptop.send_group_message(&id, "just us".into())).unwrap();
    let d = laptop.group_delivery(id.clone(), after.id.clone()).unwrap();
    assert_eq!(d.of, 1);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(bodies(&tablet, &id).len(), 2, "nothing after the removal");
}

#[test]
fn a_member_that_was_away_gets_the_message_once_and_a_member_can_leave() {
    let dir = tempfile::tempdir().unwrap();
    let (phone, laptop, tablet) = three(dir.path());
    let (laptop_id, tablet_id) = (id_of(&laptop), id_of(&tablet));
    let id =
        block_on(phone.create_group("Walk".into(), vec![laptop_id.clone(), tablet_id.clone()]))
            .unwrap()
            .id;
    eventually("the group on the laptop and tablet", || {
        in_group(&laptop, &id) && in_group(&tablet, &id)
    });

    // The tablet goes away; the message reaches the laptop, and waits
    // for the tablet.
    drop(tablet);
    std::thread::sleep(Duration::from_millis(500));
    let sent = block_on(phone.send_group_message(&id, "meet at the gate".into())).unwrap();
    assert_eq!(sent.status, MessageStatus::Queued, "one copy still waits");
    let d = phone.group_delivery(id.clone(), sent.id.clone()).unwrap();
    assert_eq!((d.delivered, d.of), (1, 2));

    // Back: it arrives once, and the message is sent.
    let tablet = device(dir.path(), "tablet");
    phone.lose_next_answers(1);
    sees(&phone, &[&laptop, &tablet]);
    sees(&tablet, &[&phone, &laptop]);
    sees(&laptop, &[&phone, &tablet]);
    eventually("the tablet has it", || {
        bodies(&tablet, &id) == ["meet at the gate"]
    });
    eventually("sent to everyone", || {
        phone.group_messages(&id).unwrap()[0].status == MessageStatus::Sent
    });
    let d = phone.group_delivery(id.clone(), sent.id.clone()).unwrap();
    assert_eq!((d.delivered, d.of), (2, 2));
    assert_eq!(
        bodies(&tablet, &id).len(),
        1,
        "once, though an answer was lost"
    );

    // The laptop leaves: the others stop sending to it.
    block_on(laptop.leave_group(id.clone())).unwrap();
    eventually("the laptop gone on the phone", || {
        block_on(phone.group(id.clone())).unwrap().members.len() == 2
    });
    eventually("the laptop gone on the tablet", || {
        block_on(tablet.group(id.clone())).unwrap().members.len() == 2
    });
    let last = block_on(tablet.send_group_message(&id, "bye".into())).unwrap();
    let d = tablet.group_delivery(id.clone(), last.id.clone()).unwrap();
    assert_eq!((d.delivered, d.of), (1, 1));
}

#[test]
fn a_group_is_a_conversation_in_chats() {
    let dir = tempfile::tempdir().unwrap();
    let (phone, laptop, tablet) = three(dir.path());
    let id = block_on(phone.create_group("Team".into(), vec![id_of(&laptop), id_of(&tablet)]))
        .unwrap()
        .id;
    eventually("the group on the laptop", || in_group(&laptop, &id));

    let folder = dir
        .path()
        .join("laptop-chat")
        .to_string_lossy()
        .into_owned();
    let laptop_chat = ChatCore::with_memory_credentials(folder).unwrap();
    Arc::clone(&laptop_chat).use_relay(Arc::clone(&laptop));
    let list = block_on(laptop_chat.list_conversations()).unwrap();
    let conversation = list
        .iter()
        .find(|c| c.title == "Team")
        .expect("the group is listed")
        .id
        .clone();
    assert_eq!(conversation, format!("group:{id}"));

    // Sent from Chats, it reaches both other members.
    block_on(laptop_chat.send_message(conversation.clone(), "standup in 5".into())).unwrap();
    eventually("on the phone and tablet", || {
        bodies(&phone, &id) == ["standup in 5"] && bodies(&tablet, &id) == ["standup in 5"]
    });
    eventually("sent in Chats", || {
        block_on(laptop_chat.sync_messages(conversation.clone()))
            .unwrap()
            .iter()
            .all(|m| m.status == ChatMessageStatus::Sent)
    });

    // What the others send shows in Chats, with who sent it.
    block_on(phone.send_group_message(&id, "on my way".into())).unwrap();
    eventually("the phone's message in Chats", || {
        block_on(laptop_chat.sync_messages(conversation.clone()))
            .unwrap()
            .iter()
            .any(|m| m.body == "on my way" && m.author == "phone" && !m.is_mine)
    });
}

/// A chat server on its own runtime; dropping it stops it.
struct Server {
    runtime: Option<tokio::runtime::Runtime>,
    url: String,
}

impl Server {
    fn start() -> Self {
        std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
        std::env::set_var("no_proxy", "127.0.0.1,localhost");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = chat_server::AppState::new(Duration::from_millis(100));
        runtime.spawn(async move { axum::serve(listener, chat_server::router(state)).await });
        Self {
            runtime: Some(runtime),
            url,
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(1));
        }
    }
}

#[test]
fn a_group_made_while_chats_is_open_is_listed() {
    let dir = tempfile::tempdir().unwrap();
    let (phone, laptop, tablet) = three(dir.path());
    let folder = dir.path().join("phone-chat").to_string_lossy().into_owned();
    let chat = ChatCore::with_memory_credentials(folder).unwrap();
    // Signed in to a chat server, as on the phone.
    let server = Server::start();
    block_on(chat.sign_up(server.url.clone(), "Phone".into())).unwrap();
    Arc::clone(&chat).use_relay(Arc::clone(&phone));
    // Chats lists before any group exists, as the app does on launch.
    let before = block_on(chat.list_conversations()).unwrap();
    assert!(before.iter().all(|c| c.title != "Family"));

    let group = block_on(phone.create_group("Family".into(), vec![id_of(&laptop), id_of(&tablet)]))
        .unwrap();
    let listed = |list: &[relay_core::chat::ChatConversation]| {
        list.iter()
            .any(|c| c.id == group.conversation_id && c.title == "Family")
    };
    assert!(listed(&block_on(chat.list_conversations()).unwrap()));

    // The server goes away: the list fails, but the group is still there
    // to show from what was kept.
    drop(server);
    let second = block_on(phone.create_group("Walk".into(), vec![id_of(&laptop)])).unwrap();
    assert!(block_on(chat.list_conversations()).is_err());
    let cached = chat.cached_conversations();
    assert!(listed(&cached));
    assert!(cached.iter().any(|c| c.id == second.conversation_id));
}

#[test]
fn the_admin_leaving_hands_the_group_to_the_next_member() {
    let dir = tempfile::tempdir().unwrap();
    let (phone, laptop, tablet) = three(dir.path());
    let (laptop_id, tablet_id) = (id_of(&laptop), id_of(&tablet));
    let id =
        block_on(phone.create_group("Trip".into(), vec![laptop_id.clone(), tablet_id.clone()]))
            .unwrap()
            .id;
    eventually("the group on the laptop and tablet", || {
        in_group(&laptop, &id) && in_group(&tablet, &id)
    });

    // The admin leaves: the laptop, next in the list, is admin everywhere.
    block_on(phone.leave_group(id.clone())).unwrap();
    assert!(!in_group(&phone, &id));
    eventually("the laptop is admin", || {
        block_on(laptop.group(id.clone())).unwrap().is_admin
    });
    eventually("the tablet knows", || {
        let g = block_on(tablet.group(id.clone())).unwrap();
        g.admin == laptop_id && g.members.len() == 2
    });

    // The new admin changes the group; the old one can't any more.
    assert!(block_on(phone.rename_group(id.clone(), "Mine".into())).is_err());
    block_on(laptop.rename_group(id.clone(), "Weekend".into())).unwrap();
    eventually("the rename on the tablet", || {
        block_on(tablet.group(id.clone())).unwrap().name == "Weekend"
    });

    // And the two left still talk, without the phone.
    let sent = block_on(tablet.send_group_message(&id, "still on?".into())).unwrap();
    eventually("the laptop has it", || {
        bodies(&laptop, &id) == ["still on?"]
    });
    let d = tablet.group_delivery(id.clone(), sent.id).unwrap();
    assert_eq!(d.of, 1);
    assert!(bodies(&phone, &id).is_empty());
}

/// A photo picked in Chats for a group goes to every member, the way one
/// goes to a trusted device: a message with one attachment, verified by
/// its BLAKE3 hash, then its caption. Here to a member the sender never
/// paired with (the admin introduced it), who still can't send it a file
/// outside the group.
#[test]
fn a_photo_sent_from_chats_reaches_every_member_of_the_group() {
    let dir = tempfile::tempdir().unwrap();
    let phone = device(dir.path(), "phone");
    let laptop = device(dir.path(), "laptop");
    let tablet = device(dir.path(), "tablet");
    pair(dir.path(), &phone, &laptop);
    pair(dir.path(), &phone, &tablet);
    sees(&phone, &[&laptop, &tablet]);
    sees(&laptop, &[&phone, &tablet]);
    sees(&tablet, &[&phone, &laptop]);
    let (laptop_id, tablet_id) = (id_of(&laptop), id_of(&tablet));
    let group =
        block_on(phone.create_group("Beach".into(), vec![laptop_id.clone(), tablet_id.clone()]))
            .unwrap();
    let id = group.id.clone();
    eventually("the group on the laptop and tablet", || {
        in_group(&laptop, &id) && in_group(&tablet, &id)
    });

    let folder = dir
        .path()
        .join("laptop-chat")
        .to_string_lossy()
        .into_owned();
    let laptop_chat = ChatCore::with_memory_credentials(folder).unwrap();
    Arc::clone(&laptop_chat).use_relay(Arc::clone(&laptop));
    // A picked photo waits under a temporary name.
    let staged = dir.path().join("3F2A-staged.jpg");
    std::fs::write(&staged, b"not really a photo").unwrap();
    let sent = block_on(laptop_chat.send_files(
        group.conversation_id.clone(),
        "the harbour".into(),
        None,
        vec![relay_core::chat::ChatOutgoingFile {
            path: staged.to_string_lossy().into_owned(),
            name: "harbour.jpg".into(),
            mime: "image/jpeg".into(),
        }],
    ))
    .unwrap();
    assert_eq!(sent.body, "the harbour", "the caption comes last");

    for (core, name) in [(&phone, "phone"), (&tablet, "tablet")] {
        eventually(&format!("the photo and its caption on the {name}"), || {
            core.group_messages(&id).unwrap().len() == 2
        });
        let got = core.group_messages(&id).unwrap();
        assert_eq!(got[0].author, "laptop");
        let photo = &got[0].attachments[0];
        assert_eq!(photo.name, "harbour.jpg");
        let saved = core.device_attachment(&photo.id).unwrap();
        assert_eq!(std::fs::read(&saved).unwrap(), b"not really a photo");
        assert_eq!(got[1].body, "the harbour");
    }
    let mine = laptop.group_messages(&id).unwrap();
    let photo = &mine[0];
    assert_eq!(photo.attachments.len(), 1);
    eventually("the photo delivered to both", || {
        let d = laptop.group_delivery(id.clone(), photo.id.clone()).unwrap();
        (d.delivered, d.of) == (2, 2)
    });
    // It opens on the sender too.
    assert!(laptop.device_attachment(&photo.attachments[0].id).is_some());

    // The tablet and the laptop aren't trusted devices of each other: no
    // file outside the group.
    let file = dir.path().join("private.txt");
    std::fs::write(&file, b"just for you").unwrap();
    assert!(block_on(
        tablet.send_to_device(laptop_id.clone(), vec![file.to_string_lossy().into_owned()])
    )
    .is_err());

    // A file from the command line's way reaches everyone too.
    let notes = dir.path().join("notes.txt");
    std::fs::write(&notes, b"pack sunscreen").unwrap();
    let m = block_on(tablet.send_group_file(&id, notes.to_string_lossy().into_owned())).unwrap();
    assert_eq!(m.attachments[0].name, "notes.txt");
    eventually("the tablet's file on the laptop and phone", || {
        laptop.group_messages(&id).unwrap().len() == 3
            && phone.group_messages(&id).unwrap().len() == 3
    });
    let on_laptop = laptop.group_messages(&id).unwrap();
    let saved = laptop
        .device_attachment(&on_laptop[2].attachments[0].id)
        .unwrap();
    assert_eq!(std::fs::read(saved).unwrap(), b"pack sunscreen");
}

#[test]
fn a_group_left_can_be_deleted_and_a_later_rename_doesnt_bring_it_back() {
    let dir = tempfile::tempdir().unwrap();
    let (phone, laptop, tablet) = three(dir.path());
    let id = block_on(phone.create_group("Trip".into(), vec![id_of(&laptop), id_of(&tablet)]))
        .unwrap()
        .id;
    eventually("the group on the laptop", || in_group(&laptop, &id));
    block_on(phone.send_group_message(&id, "packing list".into())).unwrap();
    eventually("the message on the laptop", || {
        bodies(&laptop, &id) == ["packing list"]
    });
    // A file sent one to one first, then the same in the group (which may
    // reuse the laptop's saved file), and a photo only the group has.
    let (laptop_id, phone_id) = (id_of(&laptop), id_of(&phone));
    let dunes = dir.path().join("dunes.jpg");
    std::fs::write(&dunes, b"also one to one").unwrap();
    let dunes = dunes.to_string_lossy().into_owned();
    block_on(phone.send_to_device(laptop_id.clone(), vec![dunes.clone()])).unwrap();
    eventually("the one-to-one file on the laptop", || {
        laptop
            .device_messages(&phone_id)
            .unwrap()
            .iter()
            .any(|m| !m.attachments.is_empty())
    });
    let beach = dir.path().join("beach.jpg");
    std::fs::write(&beach, b"only in the group").unwrap();
    let photo = block_on(phone.send_group_file(&id, beach.to_string_lossy().into_owned())).unwrap();
    let again = block_on(phone.send_group_file(&id, dunes)).unwrap();
    eventually("the photos on the laptop", || {
        laptop.group_messages(&id).unwrap().len() == 3
    });
    let one_to_one = laptop
        .device_messages(&phone_id)
        .unwrap()
        .into_iter()
        .find_map(|m| m.attachments.first().cloned())
        .unwrap();
    assert_eq!(one_to_one.id, again.attachments[0].id, "the same content");
    let one_to_one_path = laptop.device_attachment(&one_to_one.id).unwrap();
    let photo_path = laptop.device_attachment(&photo.attachments[0].id).unwrap();
    assert!(std::path::Path::new(&photo_path).exists());

    let folder = dir
        .path()
        .join("laptop-chat")
        .to_string_lossy()
        .into_owned();
    let laptop_chat = ChatCore::with_memory_credentials(folder).unwrap();
    Arc::clone(&laptop_chat).use_relay(Arc::clone(&laptop));
    let conversation = format!("group:{id}");
    let listed = |chat: &ChatCore| {
        block_on(chat.list_conversations())
            .unwrap()
            .iter()
            .any(|c| c.id == conversation)
    };
    assert!(listed(&laptop_chat));

    // Still in it: refused.
    let err = block_on(laptop.delete_group(id.clone())).unwrap_err();
    assert!(err.to_string().contains("Leave the group first"), "{err}");

    // The admin is away when the laptop leaves, so it hasn't heard.
    drop(phone);
    std::thread::sleep(Duration::from_millis(500));
    block_on(laptop.leave_group(id.clone())).unwrap();
    // Left, then deleted: gone from Chats with its messages.
    block_on(laptop.delete_group(id.clone())).unwrap();
    assert!(block_on(laptop.group(id.clone())).is_err());
    assert!(block_on(laptop.groups()).unwrap().is_empty());
    assert!(laptop.group_messages(&id).unwrap().is_empty());
    assert!(!listed(&laptop_chat));
    assert!(laptop_chat
        .cached_conversations()
        .iter()
        .all(|c| c.id != conversation));
    assert!(laptop_chat.cached_messages(conversation.clone()).is_empty());
    // The group's photo goes; the file the one-to-one conversation uses
    // stays, and still opens there.
    assert!(!std::path::Path::new(&photo_path).exists(), "{photo_path}");
    assert!(std::path::Path::new(&one_to_one_path).exists());
    assert_eq!(
        laptop.device_attachment(&one_to_one.id).as_deref(),
        Some(one_to_one_path.as_str())
    );

    // Back, the admin renames the group before the laptop's leave reaches
    // it, so the update still lists the laptop: taken there and dropped,
    // and the group doesn't come back.
    let phone = device(dir.path(), "phone");
    block_on(phone.rename_group(id.clone(), "Trip 2".into())).unwrap();
    sees(&phone, &[&laptop, &tablet]);
    sees(&laptop, &[&phone, &tablet]);
    sees(&tablet, &[&phone, &laptop]);
    eventually("the tablet has the rename", || {
        block_on(tablet.group(id.clone())).unwrap().name == "Trip 2"
    });
    eventually("the laptop's leave on the phone", || {
        block_on(phone.group(id.clone())).unwrap().members.len() == 2
    });
    std::thread::sleep(Duration::from_millis(500));
    assert!(block_on(laptop.groups()).unwrap().is_empty());
    assert!(laptop.group_messages(&id).unwrap().is_empty());
    assert!(!listed(&laptop_chat));
}

#[test]
fn what_changes_in_a_group_shows_as_lines_and_never_as_unread() {
    let dir = tempfile::tempdir().unwrap();
    let (phone, laptop, tablet) = three(dir.path());
    let (laptop_id, tablet_id) = (id_of(&laptop), id_of(&tablet));
    let id = block_on(phone.create_group("Trip".into(), vec![laptop_id.clone()]))
        .unwrap()
        .id;
    eventually("the group on the laptop", || in_group(&laptop, &id));
    let folder = dir
        .path()
        .join("laptop-chat")
        .to_string_lossy()
        .into_owned();
    let laptop_chat = ChatCore::with_memory_credentials(folder).unwrap();
    Arc::clone(&laptop_chat).use_relay(Arc::clone(&laptop));
    block_on(laptop_chat.list_conversations()).unwrap();

    // Added: the tablet says something while it is in.
    block_on(phone.add_group_members(id.clone(), vec![tablet_id.clone()])).unwrap();
    eventually("the tablet in", || in_group(&tablet, &id));
    block_on(tablet.send_group_message(&id, "hi all".into())).unwrap();
    eventually("the tablet's message on the laptop", || {
        bodies(&laptop, &id) == ["hi all"]
    });
    // Removed, then the admin leaves.
    block_on(phone.remove_group_member(id.clone(), tablet_id.clone())).unwrap();
    eventually("the tablet out", || !in_group(&tablet, &id));
    block_on(phone.leave_group(id.clone())).unwrap();
    let lines = [
        "phone added tablet",
        "phone removed tablet",
        "phone left. You're now the admin",
    ];
    eventually("the lines on the laptop", || events(&laptop, &id) == lines);
    assert_eq!(
        events(&phone, &id),
        [
            "You added tablet",
            "You removed tablet",
            "You left. laptop is now the admin"
        ]
    );
    assert_eq!(events(&tablet, &id), ["You were removed"]);

    // In Chats they are lines, not messages: only the tablet's message
    // is unread.
    let conversation = format!("group:{id}");
    eventually("the last line in Chats", || {
        block_on(laptop_chat.list_conversations())
            .unwrap()
            .iter()
            .find(|c| c.id == conversation)
            .and_then(|c| c.last_message.as_ref())
            .is_some_and(|m| m.is_event && m.body == lines[2])
    });
    let listed = block_on(laptop_chat.list_conversations()).unwrap();
    let listed = listed.iter().find(|c| c.id == conversation).unwrap();
    assert_eq!(listed.unread_count, 1);
    let shown = block_on(laptop_chat.sync_messages(conversation.clone())).unwrap();
    let kinds: Vec<(bool, bool)> = shown.iter().map(|m| (m.is_event, m.is_mine)).collect();
    assert_eq!(
        kinds,
        [(true, false), (false, false), (true, false), (true, false)]
    );
}

/// A photo whose copies all ended unsent (both members were revoked while
/// away) is "Not Delivered" in the group; trusted again, Try Again sends
/// it from Relay's store to the members that don't have it, and each gets
/// it once. Before, chat-core looked for it in its own store and failed it
/// again.
#[test]
fn a_failed_group_photo_is_sent_again_by_try_again_and_arrives_once() {
    let dir = tempfile::tempdir().unwrap();
    let (phone, laptop, tablet) = three(dir.path());
    let (laptop_id, tablet_id) = (id_of(&laptop), id_of(&tablet));
    let group =
        block_on(phone.create_group("Pier".into(), vec![laptop_id.clone(), tablet_id.clone()]))
            .unwrap();
    let id = group.id.clone();
    eventually("the group on the laptop and tablet", || {
        in_group(&laptop, &id) && in_group(&tablet, &id)
    });
    let folder = dir.path().join("phone-chat").to_string_lossy().into_owned();
    let phone_chat = ChatCore::with_memory_credentials(folder).unwrap();
    Arc::clone(&phone_chat).use_relay(Arc::clone(&phone));
    // Chats lists its conversations, as the app does on launch.
    let listed = block_on(phone_chat.list_conversations()).unwrap();
    assert!(listed.iter().any(|c| c.id == group.conversation_id));
    drop(laptop);
    drop(tablet);
    std::thread::sleep(Duration::from_millis(500));

    let staged = dir.path().join("3F2A-staged.jpg");
    std::fs::write(&staged, b"not really a photo").unwrap();
    let sent = block_on(phone_chat.send_files(
        group.conversation_id.clone(),
        String::new(),
        None,
        vec![relay_core::chat::ChatOutgoingFile {
            path: staged.to_string_lossy().into_owned(),
            name: "pier.jpg".into(),
            mime: "image/jpeg".into(),
        }],
    ))
    .unwrap();
    assert_eq!(sent.status, ChatMessageStatus::Sending, "both copies wait");
    block_on(phone.revoke_device(laptop_id.clone())).unwrap();
    block_on(phone.revoke_device(tablet_id.clone())).unwrap();
    let status = || {
        block_on(phone_chat.sync_messages(group.conversation_id.clone()))
            .unwrap()
            .iter()
            .find(|m| m.id == sent.id)
            .map(|m| m.status)
    };
    eventually("the photo failed", || {
        status() == Some(ChatMessageStatus::Failed)
    });
    std::fs::remove_file(&staged).unwrap();

    block_on(phone.trust_device(laptop_id.clone())).unwrap();
    block_on(phone.trust_device(tablet_id.clone())).unwrap();
    let again = block_on(phone_chat.retry_message(sent.id.clone())).unwrap();
    assert_eq!(again.id, sent.id);
    assert_eq!(again.status, ChatMessageStatus::Sending, "queued again");
    let laptop = device(dir.path(), "laptop");
    let tablet = device(dir.path(), "tablet");
    sees(&phone, &[&laptop, &tablet]);
    sees(&laptop, &[&phone, &tablet]);
    sees(&tablet, &[&phone, &laptop]);
    for (core, name) in [(&laptop, "laptop"), (&tablet, "tablet")] {
        eventually(&format!("the photo on the {name}"), || {
            core.group_messages(&id).unwrap().len() == 1
        });
        let got = core.group_messages(&id).unwrap();
        assert_eq!(got[0].id, sent.id);
        let saved = core.device_attachment(&got[0].attachments[0].id).unwrap();
        assert_eq!(std::fs::read(&saved).unwrap(), b"not really a photo");
    }
    eventually("delivered to both", || {
        let d = phone.group_delivery(id.clone(), sent.id.clone()).unwrap();
        (d.delivered, d.of) == (2, 2)
    });
    eventually("sent in Chats", || {
        status() == Some(ChatMessageStatus::Sent)
    });
    // Sent now: another Try Again sends nothing more.
    block_on(phone_chat.retry_message(sent.id.clone())).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    for core in [&laptop, &tablet] {
        assert_eq!(core.group_messages(&id).unwrap().len(), 1, "once");
    }
}
