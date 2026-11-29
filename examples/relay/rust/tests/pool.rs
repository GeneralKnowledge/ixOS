//! Compute pool P1 (docs/relay-workshop-pool.md): the authority's device
//! makes a network, admits members, grants them for seven days and
//! changes their standing; everything it holds is signed and checked again
//! when it is read back.

use std::path::Path;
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
    assert_eq!(laptop.pool_show().unwrap(), None);

    let network = laptop.pool_create().unwrap();
    assert_eq!(laptop.pool_create(), Err(PoolError::AlreadyInPool));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let key = dir.path().join("laptop/pool/authority.key");
        let mode = std::fs::metadata(&key).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "only Relay's user reads the key");
    }

    let phone = other(1);
    // Not a member yet: nothing to grant to.
    assert_eq!(
        laptop.pool_grant(&phone, "file.inspect", Side::Request, "files"),
        Err(PoolError::NotMember)
    );
    // A name too long is refused, not cut.
    assert_eq!(
        laptop.pool_admit(&phone, &"x".repeat(65), REQUEST),
        Err(PoolError::NameTooLong { max: 64 })
    );
    laptop.pool_admit(&phone, "Phone", REQUEST).unwrap();
    laptop
        .pool_grant(&phone, "file.inspect", Side::Request, "files")
        .unwrap();
    // No donate role, an unknown workload class, a made-up capability.
    assert_eq!(
        laptop.pool_grant(&phone, "file.inspect", Side::Donate, "files"),
        Err(PoolError::NoRole)
    );
    assert_eq!(
        laptop.pool_grant(&phone, "file.inspect", Side::Request, "gpu"),
        Err(PoolError::UnknownWorkload("gpu".into()))
    );
    assert!(matches!(
        laptop.pool_grant(&phone, "not a name!", Side::Request, "files"),
        Err(PoolError::BadCapability(_))
    ));

    // Suspended: no new grants until reinstated; each change is a new
    // policy version.
    assert_eq!(laptop.pool_set_standing(&phone, Status::Suspended), Ok(2));
    assert_eq!(
        laptop.pool_grant(&phone, "file.inspect", Side::Request, "files"),
        Err(PoolError::Suspended)
    );
    assert_eq!(laptop.pool_set_standing(&phone, Status::Reinstated), Ok(3));
    laptop
        .pool_grant(&phone, "file.inspect", Side::Request, "files")
        .unwrap();
    // Revoked is final.
    assert_eq!(laptop.pool_set_standing(&phone, Status::Revoked), Ok(4));
    assert_eq!(
        laptop.pool_set_standing(&phone, Status::Reinstated),
        Err(PoolError::Revoked)
    );
    assert_eq!(
        laptop.pool_admit(&phone, "Phone again", REQUEST),
        Err(PoolError::Revoked)
    );

    // Read back after a restart: every record verified again.
    let before = laptop.pool_show().unwrap().unwrap();
    drop(laptop);
    let laptop = device(dir.path(), "laptop");
    let after = laptop.pool_show().unwrap().unwrap();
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
        phone.pool_admit(&other(2), "Laptop", REQUEST),
        Err(PoolError::NoNetwork)
    );
    assert!(matches!(
        phone.pool_admit("not a device", "Laptop", REQUEST),
        Err(PoolError::BadDevice(_))
    ));

    // The key gone (the device's data copied without it, say): the pool
    // is still there, but this device can sign nothing for it.
    let laptop = device(dir.path(), "laptop");
    laptop.pool_create().unwrap();
    std::fs::remove_file(dir.path().join("laptop/pool/authority.key")).unwrap();
    assert_eq!(
        laptop.pool_admit(&other(2), "Phone", REQUEST),
        Err(PoolError::NotAuthority)
    );
    assert!(!laptop.pool_show().unwrap().unwrap().authority);
}

#[test]
fn a_backup_brings_the_authority_back_and_nothing_else_opens_it() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = device(dir.path(), "laptop");
    let network = laptop.pool_create().unwrap();
    let phone = other(1);
    laptop.pool_admit(&phone, "Phone", REQUEST).unwrap();
    laptop
        .pool_grant(&phone, "file.inspect", Side::Request, "files")
        .unwrap();
    assert_eq!(
        laptop.pool_backup("short"),
        Err(PoolError::WeakPassphrase { min: 12 })
    );
    let passphrase = "correct horse battery staple";
    let backup = laptop.pool_backup(passphrase).unwrap();
    let before = laptop.pool_show().unwrap().unwrap();

    // A new device: the wrong passphrase or a changed byte opens nothing.
    let spare = device(dir.path(), "spare");
    assert_eq!(
        spare.pool_restore(&backup, "not the passphrase"),
        Err(PoolError::BadPassphrase)
    );
    let mut changed = backup.clone();
    let last = changed.len() - 1;
    changed[last] ^= 1;
    assert_eq!(
        spare.pool_restore(&changed, passphrase),
        Err(PoolError::BadPassphrase)
    );
    assert_eq!(spare.pool_show().unwrap(), None, "nothing half-restored");

    // The right one: the same network, members and grants, and it signs.
    assert_eq!(spare.pool_restore(&backup, passphrase), Ok(network.clone()));
    let after = spare.pool_show().unwrap().unwrap();
    assert_eq!(after, before);
    spare.pool_admit(&other(2), "Tablet", REQUEST).unwrap();
    // Restoring twice, or over a key it already holds, is refused.
    assert_eq!(
        spare.pool_restore(&backup, passphrase),
        Err(PoolError::AlreadyInPool)
    );

    // The authority's own device after losing its key file.
    std::fs::remove_file(dir.path().join("laptop/pool/authority.key")).unwrap();
    assert!(!laptop.pool_show().unwrap().unwrap().authority);
    laptop.pool_restore(&backup, passphrase).unwrap();
    assert!(laptop.pool_show().unwrap().unwrap().authority);

    // Another network's device refuses it.
    let other_net = device(dir.path(), "other");
    other_net.pool_create().unwrap();
    std::fs::remove_file(dir.path().join("other/pool/authority.key")).unwrap();
    assert_eq!(
        other_net.pool_restore(&backup, passphrase),
        Err(PoolError::WrongNetwork)
    );
}
