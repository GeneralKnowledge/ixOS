//! Compute pool P1 (docs/relay-workshop-pool.md): the authority's device
//! makes a network, admits members, grants them for seven days and
//! changes their standing; everything it holds is signed and checked again
//! when it is read back.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use relay_core::pool::{PoolError, Roles, Side, Status};
use relay_core::RelayCore;

fn device(dir: &Path, name: &str) -> Arc<RelayCore> {
    RelayCore::with_default_servers(
        dir.join(name).to_string_lossy().into_owned(),
        name.into(),
        relay_core::RelayServers::default(),
    )
    .unwrap()
}

/// Where a device's authority keys go: beside its data folder, never in it.
fn keys(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}-authority"))
}

/// The one key file in a device's key folder.
fn key_file(dir: &Path, name: &str) -> PathBuf {
    let mut found: Vec<PathBuf> = std::fs::read_dir(keys(dir, name))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "key"))
        .collect();
    assert_eq!(found.len(), 1);
    found.pop().unwrap()
}

fn has_key_file(dir: &Path) -> bool {
    std::fs::read_dir(dir).unwrap().any(|e| {
        let path = e.unwrap().path();
        if path.is_dir() {
            has_key_file(&path)
        } else {
            path.extension().is_some_and(|x| x == "key")
                && path.file_name() != Some("device.key".as_ref())
        }
    })
}

fn other(n: u8) -> String {
    iroh::SecretKey::from_bytes(&[n; 32]).public().to_string()
}

const REQUEST: Roles = Roles {
    request: true,
    donate: false,
};

#[test]
fn the_authority_admits_grants_and_changes_standing() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = device(dir.path(), "laptop");
    assert_eq!(laptop.pool_show(&keys(dir.path(), "laptop")).unwrap(), None);

    let network = laptop.pool_create(&keys(dir.path(), "laptop")).unwrap();
    assert_eq!(
        laptop.pool_create(&keys(dir.path(), "laptop")),
        Err(PoolError::AlreadyInPool)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let key = key_file(dir.path(), "laptop");
        let mode = std::fs::metadata(&key).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "only Relay's user reads the key");
    }
    // The second create left no stray key, and Relay's data folder holds
    // none at all: it can be backed up or copied without carrying the key.
    let _ = key_file(dir.path(), "laptop");
    assert!(!has_key_file(&dir.path().join("laptop")));

    let phone = other(1);
    // Not a member yet: nothing to grant to.
    assert_eq!(
        laptop.pool_grant(
            &keys(dir.path(), "laptop"),
            &phone,
            "file.inspect",
            Side::Request,
            "files"
        ),
        Err(PoolError::NotMember)
    );
    // A name too long is refused, not cut.
    assert_eq!(
        laptop.pool_admit(
            &keys(dir.path(), "laptop"),
            &phone,
            &"x".repeat(65),
            REQUEST
        ),
        Err(PoolError::NameTooLong { max: 64 })
    );
    laptop
        .pool_admit(&keys(dir.path(), "laptop"), &phone, "Phone", REQUEST)
        .unwrap();
    laptop
        .pool_grant(
            &keys(dir.path(), "laptop"),
            &phone,
            "file.inspect",
            Side::Request,
            "files",
        )
        .unwrap();
    // No donate role, an unknown workload class, a made-up capability.
    assert_eq!(
        laptop.pool_grant(
            &keys(dir.path(), "laptop"),
            &phone,
            "file.inspect",
            Side::Donate,
            "files"
        ),
        Err(PoolError::NoRole)
    );
    assert_eq!(
        laptop.pool_grant(
            &keys(dir.path(), "laptop"),
            &phone,
            "file.inspect",
            Side::Request,
            "gpu"
        ),
        Err(PoolError::UnknownWorkload("gpu".into()))
    );
    assert!(matches!(
        laptop.pool_grant(
            &keys(dir.path(), "laptop"),
            &phone,
            "not a name!",
            Side::Request,
            "files"
        ),
        Err(PoolError::BadCapability(_))
    ));

    // Suspended: no new grants until reinstated; each change is a new
    // policy version.
    assert_eq!(
        laptop.pool_set_standing(&keys(dir.path(), "laptop"), &phone, Status::Suspended),
        Ok(2)
    );
    assert_eq!(
        laptop.pool_grant(
            &keys(dir.path(), "laptop"),
            &phone,
            "file.inspect",
            Side::Request,
            "files"
        ),
        Err(PoolError::Suspended)
    );
    assert_eq!(
        laptop.pool_set_standing(&keys(dir.path(), "laptop"), &phone, Status::Reinstated),
        Ok(3)
    );
    laptop
        .pool_grant(
            &keys(dir.path(), "laptop"),
            &phone,
            "file.inspect",
            Side::Request,
            "files",
        )
        .unwrap();
    // Revoked is final.
    assert_eq!(
        laptop.pool_set_standing(&keys(dir.path(), "laptop"), &phone, Status::Revoked),
        Ok(4)
    );
    assert_eq!(
        laptop.pool_set_standing(&keys(dir.path(), "laptop"), &phone, Status::Reinstated),
        Err(PoolError::Revoked)
    );
    assert_eq!(
        laptop.pool_admit(&keys(dir.path(), "laptop"), &phone, "Phone again", REQUEST),
        Err(PoolError::Revoked)
    );

    // Read back after a restart: every record verified again.
    let before = laptop
        .pool_show(&keys(dir.path(), "laptop"))
        .unwrap()
        .unwrap();
    drop(laptop);
    let laptop = device(dir.path(), "laptop");
    let after = laptop
        .pool_show(&keys(dir.path(), "laptop"))
        .unwrap()
        .unwrap();
    assert_eq!(after, before);
    assert_eq!(after.network, network);
    assert!(after.authority);
    assert_eq!(after.policy_version, 4);
    assert_eq!(after.members.len(), 1);
    assert_eq!(after.members[0].status, Some(Status::Revoked));
    // The grant from before the suspension and the one after; both dead
    // now that the member is revoked.
    assert_eq!(after.members[0].grants.len(), 2);
    assert!(after.members[0]
        .grants
        .iter()
        .all(|g| g.ended == Some(PoolError::Revoked)));
}

#[test]
fn a_device_without_the_key_is_not_the_authority() {
    let dir = tempfile::tempdir().unwrap();
    let phone = device(dir.path(), "phone");
    assert_eq!(
        phone.pool_admit(&keys(dir.path(), "phone"), &other(2), "Laptop", REQUEST),
        Err(PoolError::NoNetwork)
    );
    assert!(matches!(
        phone.pool_admit(
            &keys(dir.path(), "phone"),
            "not a device",
            "Laptop",
            REQUEST
        ),
        Err(PoolError::BadDevice(_))
    ));

    // The key gone (the device's data copied without it, say): the pool
    // is still there, but this device can sign nothing for it.
    let laptop = device(dir.path(), "laptop");
    laptop.pool_create(&keys(dir.path(), "laptop")).unwrap();
    std::fs::remove_file(key_file(dir.path(), "laptop")).unwrap();
    assert_eq!(
        laptop.pool_admit(&keys(dir.path(), "laptop"), &other(2), "Phone", REQUEST),
        Err(PoolError::NotAuthority)
    );
    assert!(
        !laptop
            .pool_show(&keys(dir.path(), "laptop"))
            .unwrap()
            .unwrap()
            .authority
    );
}

#[test]
fn a_backup_brings_the_authority_back_and_nothing_else_opens_it() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = device(dir.path(), "laptop");
    let network = laptop.pool_create(&keys(dir.path(), "laptop")).unwrap();
    let phone = other(1);
    laptop
        .pool_admit(&keys(dir.path(), "laptop"), &phone, "Phone", REQUEST)
        .unwrap();
    laptop
        .pool_grant(
            &keys(dir.path(), "laptop"),
            &phone,
            "file.inspect",
            Side::Request,
            "files",
        )
        .unwrap();
    assert_eq!(
        laptop.pool_backup(&keys(dir.path(), "laptop"), "short"),
        Err(PoolError::WeakPassphrase { min: 12 })
    );
    let passphrase = "correct horse battery staple";
    let backup = laptop
        .pool_backup(&keys(dir.path(), "laptop"), passphrase)
        .unwrap();
    let before = laptop
        .pool_show(&keys(dir.path(), "laptop"))
        .unwrap()
        .unwrap();

    // A new device: the wrong passphrase or a changed byte opens nothing.
    let spare = device(dir.path(), "spare");
    assert_eq!(
        spare.pool_restore(&keys(dir.path(), "spare"), &backup, "not the passphrase"),
        Err(PoolError::BadPassphrase)
    );
    let mut changed = backup.clone();
    let last = changed.len() - 1;
    changed[last] ^= 1;
    assert_eq!(
        spare.pool_restore(&keys(dir.path(), "spare"), &changed, passphrase),
        Err(PoolError::BadPassphrase)
    );
    assert_eq!(
        spare.pool_show(&keys(dir.path(), "spare")).unwrap(),
        None,
        "nothing half-restored"
    );

    // The right one: the same network, members and grants, and it signs.
    assert_eq!(
        spare.pool_restore(&keys(dir.path(), "spare"), &backup, passphrase),
        Ok(network.clone())
    );
    let after = spare
        .pool_show(&keys(dir.path(), "spare"))
        .unwrap()
        .unwrap();
    assert_eq!(after, before);
    spare
        .pool_admit(&keys(dir.path(), "spare"), &other(2), "Tablet", REQUEST)
        .unwrap();
    // Restoring twice, or over a key it already holds, is refused.
    assert_eq!(
        spare.pool_restore(&keys(dir.path(), "spare"), &backup, passphrase),
        Err(PoolError::AlreadyInPool)
    );

    // The authority's own device after losing its key file.
    std::fs::remove_file(key_file(dir.path(), "laptop")).unwrap();
    assert!(
        !laptop
            .pool_show(&keys(dir.path(), "laptop"))
            .unwrap()
            .unwrap()
            .authority
    );
    laptop
        .pool_restore(&keys(dir.path(), "laptop"), &backup, passphrase)
        .unwrap();
    assert!(
        laptop
            .pool_show(&keys(dir.path(), "laptop"))
            .unwrap()
            .unwrap()
            .authority
    );

    // Another network's device refuses it.
    let other_net = device(dir.path(), "other");
    other_net
        .pool_create(&keys(dir.path(), "other_net"))
        .unwrap();
    std::fs::remove_file(key_file(dir.path(), "other_net")).unwrap();
    assert_eq!(
        other_net.pool_restore(&keys(dir.path(), "other_net"), &backup, passphrase),
        Err(PoolError::WrongNetwork)
    );
}

/// Stops `core`, so its folder can be copied or replaced.
fn stop(core: Arc<RelayCore>) {
    core.shutdown();
    let closing = Arc::downgrade(&core);
    drop(core);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while closing.strong_count() > 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the core didn't close"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let target = to.join(e.file_name());
        if e.path().is_dir() {
            copy_folder(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), target).unwrap();
        }
    }
}

/// Reuben's review of #514: putting back an older copy of the database,
/// or restoring an older backup, never brings a revoked member back. The
/// newest policy is kept, signed, beside the authority's key, outside
/// Relay's data folder, and taken again.
#[test]
fn an_older_database_or_backup_never_brings_back_a_revoked_member() {
    let dir = tempfile::tempdir().unwrap();
    let keys = keys(dir.path(), "laptop");
    let laptop = device(dir.path(), "laptop");
    laptop.pool_create(&keys).unwrap();
    let phone = other(1);
    laptop.pool_admit(&keys, &phone, "Phone", REQUEST).unwrap();
    laptop
        .pool_grant(&keys, &phone, "file.inspect", Side::Request, "files")
        .unwrap();
    let passphrase = "correct horse battery staple";
    let old_backup = laptop.pool_backup(&keys, passphrase).unwrap();
    // A copy of the data folder from before the revocation.
    stop(laptop);
    let old_copy = dir.path().join("laptop-copy");
    copy_folder(&dir.path().join("laptop"), &old_copy);
    let laptop = device(dir.path(), "laptop");
    laptop
        .pool_set_standing(&keys, &phone, Status::Revoked)
        .unwrap();

    let revoked = |core: &RelayCore| {
        let pool = core.pool_show(&keys).unwrap().unwrap();
        let m = pool.members.iter().find(|m| m.member == phone).unwrap();
        m.status == Some(Status::Revoked) && m.grants.iter().all(|g| g.ended.is_some())
    };
    assert!(revoked(&laptop));

    // The old database put back.
    stop(laptop);
    std::fs::remove_dir_all(dir.path().join("laptop")).unwrap();
    copy_folder(&old_copy, &dir.path().join("laptop"));
    let laptop = device(dir.path(), "laptop");
    assert!(revoked(&laptop), "shown revoked from the kept policy");
    assert_eq!(laptop.pool_catch_up(&keys), Ok(true));
    assert_eq!(laptop.pool_catch_up(&keys), Ok(false), "once is enough");
    assert!(revoked(&laptop));
    assert_eq!(
        laptop.pool_grant(&keys, &phone, "file.inspect", Side::Request, "files"),
        Err(PoolError::Revoked),
        "nothing is signed for it again"
    );
    assert_eq!(
        laptop.pool_set_standing(&keys, &phone, Status::Reinstated),
        Err(PoolError::Revoked)
    );

    // The older backup, after the key file was lost: still revoked.
    std::fs::remove_file(key_file(dir.path(), "laptop")).unwrap();
    laptop.pool_restore(&keys, &old_backup, passphrase).unwrap();
    assert!(revoked(&laptop));

    // A damaged kept policy fails closed rather than trusting the database.
    let mark = std::fs::read_dir(&keys)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "policy"))
        .unwrap();
    std::fs::write(&mark, b"not a policy").unwrap();
    assert_eq!(
        laptop.pool_grant(&keys, &other(2), "file.inspect", Side::Request, "files"),
        Err(PoolError::PolicyMarkDamaged)
    );
}
