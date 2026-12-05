//! The compute pool on the network (first milestone, PR 1;
//! docs/relay-workshop-first-milestone.md): one-time invitations and
//! joining, records delivered to members through the outbox, and pool
//! contacts, which reach this device for pool items only.
//!
//! Joining: the authority's device makes a one-time code (four words) for
//! a name and roles, valid 15 minutes. The joining device sends
//! `PoolJoin { invite, proof }` over `relay/device/1`: `invite` is derived
//! from the code, so a guess can't even name an invitation, and `proof`
//! is a BLAKE3 keyed hash of the joining device's endpoint id under a key
//! derived from the code. iroh already proves which endpoint is
//! connecting, so the membership is signed for exactly that device. The
//! invitation is then used up. The code grants nothing: grants come
//! separately, from the authority.

use iroh::PublicKey;
use serde::{Deserialize, Serialize};

use crate::hex::{hex, unhex};
use crate::model::RelayError;
use crate::outbox::Payload;
use crate::pool::{
    self, load, meta, open, pin, save, set_meta, unix_ms, Kind, Pool, PoolError, Roles, Signed,
};
use crate::trust::SavedDevice;
use crate::RelayCore;

/// How long an invitation can be used.
pub const INVITE_LIFETIME_MS: i64 = 15 * 60 * 1000;
/// How many words an invitation code has.
const INVITE_WORDS: usize = 4;

const INVITES_KEY: &str = "pool_invites";
const AUTHORITY_DEVICE_KEY: &str = "pool_authority_device";

#[derive(Serialize, Deserialize, Clone, Debug)]
struct OpenInvite {
    id: String,
    key: String,
    name: String,
    roles: Roles,
    expires_ms: i64,
    used: bool,
}

/// An invitation as the authority's person sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invitation {
    /// The words to give the joining device's person.
    pub code: String,
    /// The authority's device: where to join.
    pub authority_device: String,
    pub expires_ms: i64,
}

fn invite_id(code: &str) -> [u8; 16] {
    blake3::derive_key("relay/pool/1 invite id", code.as_bytes())[..16]
        .try_into()
        .expect("16 bytes")
}

fn invite_key(code: &str) -> [u8; 32] {
    blake3::derive_key("relay/pool/1 invite key", code.as_bytes())
}

/// The joining device's proof: it knew the code, and it is `joiner`.
fn proof(code: &str, joiner: &[u8; 32]) -> [u8; 32] {
    *blake3::keyed_hash(&invite_key(code), joiner).as_bytes()
}

/// A code as typed: lower case, words joined by single dashes.
fn normal_code(code: &str) -> String {
    code.split(|c: char| c == '-' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join("-")
}

fn new_code() -> String {
    let words = &*crate::code::WORDS;
    let random = crate::hex::random();
    (0..INVITE_WORDS)
        .map(|i| {
            let n = u16::from_le_bytes([random[2 * i], random[2 * i + 1]]) as usize;
            words[n % words.len()]
        })
        .collect::<Vec<_>>()
        .join("-")
}

fn invites(c: &forge_storage::rusqlite::Connection) -> Result<Vec<OpenInvite>, PoolError> {
    Ok(meta(c, INVITES_KEY)?
        .map(|v| serde_json::from_str(&v).map_err(|_| PoolError::Malformed))
        .transpose()?
        .unwrap_or_default())
}

fn set_invites(
    c: &forge_storage::rusqlite::Connection,
    list: &[OpenInvite],
) -> Result<(), PoolError> {
    set_meta(
        c,
        INVITES_KEY,
        &serde_json::to_string(list).map_err(|e| PoolError::Storage(e.to_string()))?,
    )
}

fn decode_all(records: &[Vec<u8>]) -> Vec<Signed> {
    records
        .iter()
        .take(crate::device::MOST_POOL_RECORDS)
        .filter_map(|b| Signed::decode(b).ok())
        .collect()
}

/// Takes what verifies of `records` into `pool`: the newest policy first,
/// then memberships and grants. Returns how many were taken.
fn take(pool: &mut Pool, records: &[Signed], now: i64) -> usize {
    let mut taken = 0;
    let mut policies: Vec<&Signed> = records.iter().filter(|s| s.kind == Kind::Policy).collect();
    policies.sort_by_key(|s| open::<pool::Policy>(&pool.network, s).map_or(0, |p| p.version));
    for s in policies {
        if matches!(pool.accept_policy(s, now), Ok(true)) {
            taken += 1;
        }
    }
    for s in records.iter().filter(|s| s.kind == Kind::Membership) {
        taken += usize::from(pool.accept_membership(s, now).is_ok());
    }
    for s in records.iter().filter(|s| s.kind == Kind::Grant) {
        let fresh = open::<pool::Grant>(&pool.network, s)
            .is_ok_and(|g| !pool.grants.iter().any(|(h, _)| h.grant_id == g.grant_id));
        if fresh && pool.accept_grant(s, now).is_ok() {
            taken += 1;
        }
    }
    taken
}

/// What one member is sent: the policy, its membership and its grants.
fn bundle_for(pool: &Pool, member: &[u8; 32]) -> Vec<String> {
    let mut out: Vec<String> = pool.policy.iter().map(|(_, s)| hex(&s.encode())).collect();
    out.extend(
        pool.memberships
            .iter()
            .filter(|(m, _)| &m.member == member)
            .map(|(_, s)| hex(&s.encode())),
    );
    out.extend(
        pool.grants
            .iter()
            .filter(|(g, _)| &g.subject == member)
            .map(|(_, s)| hex(&s.encode())),
    );
    out
}

impl RelayCore {
    /// Where this device keeps authority keys, for answering joins while
    /// it listens (the CLI sets it; see `pool::key_path`).
    pub fn set_pool_keys(&self, dir: &std::path::Path) {
        *crate::node::lock(&self.pool_keys) = Some(dir.to_path_buf());
    }

    fn my_endpoint(&self) -> Option<String> {
        self.node.started().map(|n| n.id().to_string())
    }

    /// The authority makes a one-time invitation for a device to join as
    /// `name` with `roles`; usable for 15 minutes.
    pub async fn pool_invite(
        &self,
        keys: &std::path::Path,
        name: &str,
        roles: Roles,
    ) -> Result<Invitation, PoolError> {
        let authority_device = self
            .node()
            .await
            .map_err(|e| PoolError::Storage(e.to_string()))?
            .id()
            .to_string();
        let now = unix_ms();
        let code = new_code();
        let name = crate::device::clean_offered_name(name, "member");
        if name.chars().count() > pool::MAX_NAME_CHARS {
            return Err(PoolError::NameTooLong {
                max: pool::MAX_NAME_CHARS as u32,
            });
        }
        self.pool_write(|c| {
            // Only the authority invites.
            self.pool_authority(c, keys)?;
            let mut list = invites(c)?;
            list.retain(|i| !i.used && i.expires_ms > now);
            list.push(OpenInvite {
                id: hex(&invite_id(&code)),
                key: hex(&invite_key(&code)),
                name: name.clone(),
                roles,
                expires_ms: now + INVITE_LIFETIME_MS,
                used: false,
            });
            set_invites(c, &list)
        })?;
        Ok(Invitation {
            code,
            authority_device,
            expires_ms: now + INVITE_LIFETIME_MS,
        })
    }

    /// Whether an invitation is open here now: then a device that isn't
    /// otherwise known may connect, for `PoolJoin` only.
    fn invite_open(&self, now: i64) -> bool {
        self.peer_logs
            .store()
            .read(invites)
            .is_ok_and(|list| list.iter().any(|i| !i.used && i.expires_ms > now))
    }

    /// The authority's side of a join: checks the invitation and the
    /// proof, admits `from`, uses the invitation up, and returns the
    /// records the new member starts with.
    pub(crate) fn pool_answer_join(
        &self,
        from: &str,
        invite: [u8; 16],
        proof_given: [u8; 32],
    ) -> Result<Vec<Vec<u8>>, PoolError> {
        let keys = crate::node::lock(&self.pool_keys)
            .clone()
            .ok_or(PoolError::NotAuthority)?;
        let member = pool::device_bytes(from)?;
        let now = unix_ms();
        let records = self.pool_write(|c| {
            let (mut pool, authority) = self.pool_authority(c, &keys)?;
            let mut list = invites(c)?;
            let found = list
                .iter_mut()
                .find(|i| i.id == hex(&invite))
                .filter(|i| !i.used && i.expires_ms > now)
                .ok_or(PoolError::NoInvitation)?;
            let key: [u8; 32] = unhex(&found.key)
                .and_then(|k| k.try_into().ok())
                .ok_or(PoolError::Malformed)?;
            // blake3's Hash compares in constant time.
            if blake3::keyed_hash(&key, &member) != blake3::Hash::from(proof_given) {
                return Err(PoolError::NoInvitation);
            }
            found.used = true;
            let (name, roles) = (found.name.clone(), found.roles);
            set_invites(c, &list)?;
            pool.accept_membership(&authority.admit(member, &name, roles, now)?, now)?;
            save(c, &pool)?;
            Ok(bundle_for(&pool, &member))
        })?;
        Ok(records.iter().filter_map(|r| unhex(r)).collect())
    }

    /// Joins the pool whose authority's device is `authority_device`, with
    /// the code its person gave. `addresses` are where to reach it, when
    /// known (`host:port`); otherwise Relay looks as it does for any
    /// device. Returns the network id now pinned.
    pub async fn pool_join(
        &self,
        authority_device: &str,
        code: &str,
        addresses: Vec<String>,
    ) -> Result<String, PoolError> {
        let storage = |e: RelayError| PoolError::Storage(e.to_string());
        if self.peer_logs.store().read(load)?.is_some() {
            return Err(PoolError::AlreadyInPool);
        }
        pool::device_bytes(authority_device)?;
        let node = self.node().await.map_err(storage)?;
        let me = *node.id().as_bytes();
        let code = normal_code(code);
        let mut saved = crate::trust::Devices::default();
        saved.trust(authority_device, "pool authority", 0);
        let mut saved: SavedDevice = saved.list.pop().expect("one device");
        saved.addresses = addresses;
        let Some((addr, _)) = self.dial(&saved) else {
            return Err(PoolError::Storage(
                self.problem_of(authority_device)
                    .unwrap_or_else(|| "the authority's device wasn't found".into()),
            ));
        };
        let node_cell = std::sync::Arc::clone(&self.node);
        let my_name = self.identity().name;
        let (invite, proof) = (invite_id(&code), proof(&code, &me));
        let records = crate::code::TOKIO
            .spawn(async move {
                let node = node_cell.get().await?;
                crate::device::join_pool(&node, addr, my_name, invite, proof).await
            })
            .await
            .unwrap_or_else(|e| Err(crate::code::connection(e)))
            .map_err(|e| match e {
                RelayError::Declined { reason } => PoolError::Refused(reason),
                other => PoolError::Storage(other.to_string()),
            })?;
        let records = decode_all(&records);
        // The network is the policy's signer: the device the person named
        // vouches for it, and every record must verify under it.
        let network = records
            .iter()
            .filter(|s| s.kind == Kind::Policy)
            .find_map(|s| {
                let p: pool::Policy = ciborium::from_reader(&s.body[..]).ok()?;
                let key = PublicKey::from_bytes(&p.network).ok()?;
                open::<pool::Policy>(&key, s).ok().map(|_| key)
            })
            .ok_or(PoolError::Malformed)?;
        let now = unix_ms();
        let pool = self.pool_write(|c| {
            if load(c)?.is_some() {
                return Err(PoolError::AlreadyInPool);
            }
            pin(c, &network)?;
            let mut pool = Pool::pinned(network);
            take(&mut pool, &records, now);
            if pool.policy.is_none() || !pool.memberships.iter().any(|(m, _)| m.member == me) {
                return Err(PoolError::Malformed);
            }
            save(c, &pool)?;
            set_meta(c, AUTHORITY_DEVICE_KEY, authority_device)?;
            Ok(pool)
        })?;
        self.keep_policy(&pool)?;
        Ok(network.to_string())
    }

    /// Records arrived from `from`: taken when they verify for the pool
    /// this device pinned.
    pub(crate) fn pool_take_records(
        &self,
        from: &str,
        records: Vec<Vec<u8>>,
    ) -> Result<(), PoolError> {
        let _ = from;
        let records = decode_all(&records);
        let now = unix_ms();
        let keys = self.pool_keys();
        let pool = self.pool_write(|c| {
            let mut pool = load(c)?.ok_or(PoolError::NoNetwork)?;
            if let Some(keys) = &keys {
                pool::apply_mark(keys, &mut pool, now)?;
            }
            take(&mut pool, &records, now);
            save(c, &pool)?;
            Ok(pool)
        })?;
        self.keep_policy(&pool)
    }

    fn pool_keys(&self) -> Option<std::path::PathBuf> {
        crate::node::lock(&self.pool_keys).clone()
    }

    /// A member keeps the newest policy it has taken beside its key
    /// folder too, so an older copy of its database can't bring back a
    /// member the authority revoked (`pool::save_mark`).
    fn keep_policy(&self, pool: &Pool) -> Result<(), PoolError> {
        match self.pool_keys() {
            Some(keys) => pool::save_mark(&keys, pool),
            None => Ok(()),
        }
    }

    /// Whether `from`, not paired here, may reach this device for pool
    /// items: a member in standing with an unexpired grant, the pool's
    /// authority device, or anyone while an invitation is open (for
    /// `PoolJoin` only; everything else it sends is refused or fails its
    /// signature check).
    pub(crate) fn is_pool_contact(&self, from: &str) -> bool {
        let now = unix_ms();
        let Ok(member) = pool::device_bytes(from) else {
            return false;
        };
        let known = self.peer_logs.store().read(|c| -> Result<bool, PoolError> {
            if meta(c, AUTHORITY_DEVICE_KEY)?.as_deref() == Some(from) {
                return Ok(true);
            }
            Ok(load(c)?.is_some_and(|mut pool| pool.active(&member, now)))
        });
        known.unwrap_or(false) || self.invite_open(now)
    }

    /// Who a pool item for `to` goes to when `to` isn't paired here: a
    /// member of this device's pool (in any standing, so a suspension or
    /// revocation reaches it), or its authority's device.
    pub(crate) fn pool_recipient(&self, payload: &Payload, to: &str) -> Option<SavedDevice> {
        if !payload.is_pool() {
            return None;
        }
        let member = pool::device_bytes(to).ok()?;
        let name = self
            .peer_logs
            .store()
            .read(|c| -> Result<Option<String>, PoolError> {
                if meta(c, AUTHORITY_DEVICE_KEY)?.as_deref() == Some(to) {
                    return Ok(Some("pool authority".into()));
                }
                Ok(load(c)?.and_then(|pool| {
                    pool.memberships
                        .iter()
                        .find(|(m, _)| m.member == member)
                        .map(|(m, _)| m.display_name.clone())
                }))
            })
            .ok()
            .flatten()?;
        let mut fresh = crate::trust::Devices::default();
        fresh.trust(to, &name, 0);
        fresh.list.pop()
    }

    /// Sends each of `members` its records now (the policy, its
    /// membership and its grants), through the outbox. Never to this
    /// device itself.
    pub(crate) async fn pool_publish(&self, members: Vec<[u8; 32]>) -> Result<(), PoolError> {
        let me = self.my_endpoint();
        let pool = self
            .peer_logs
            .store()
            .read(load)?
            .ok_or(PoolError::NoNetwork)?;
        let mut sends = Vec::new();
        for member in members {
            let Ok(key) = PublicKey::from_bytes(&member) else {
                continue;
            };
            let to = key.to_string();
            if me.as_deref() == Some(to.as_str()) {
                continue;
            }
            sends.push((to, bundle_for(&pool, &member)));
        }
        let targets: Vec<String> = sends.iter().map(|(to, _)| to.clone()).collect();
        self.rt
            .command("pool-publish", move |state| {
                state.change(|r| {
                    let now = unix_ms();
                    for (to, records) in sends {
                        r.queue_message(
                            &crate::outbox::new_id(),
                            &to,
                            Payload::PoolRecords { records },
                            now,
                        );
                    }
                    Ok(())
                })
            })
            .await
            .map_err(|e| PoolError::Storage(e.to_string()))?;
        for to in targets {
            self.try_now(&to);
        }
        Ok(())
    }

    /// Sends every member its records again (after a change of policy, or
    /// by hand with `relay pool sync`).
    pub async fn pool_sync(&self) -> Result<usize, PoolError> {
        let pool = self
            .peer_logs
            .store()
            .read(load)?
            .ok_or(PoolError::NoNetwork)?;
        let members: Vec<[u8; 32]> = pool.memberships.iter().map(|(m, _)| m.member).collect();
        let n = members.len();
        self.pool_publish(members).await?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::{Side, Status};

    fn other(n: u8) -> String {
        iroh::SecretKey::from_bytes(&[n; 32]).public().to_string()
    }

    #[test]
    fn only_members_in_standing_with_a_grant_and_open_invitations_reach_this_device() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::RelayCore::with_default_servers(
            dir.path().join("laptop").to_string_lossy().into_owned(),
            "laptop".into(),
            crate::RelayServers::default(),
        )
        .unwrap();
        let keys = dir.path().join("keys");
        core.set_pool_keys(&keys);
        let (phone, stranger) = (other(1), other(2));
        assert!(!core.is_pool_contact(&phone), "no pool yet");
        core.pool_create(&keys).unwrap();
        let roles = Roles {
            request: true,
            donate: false,
        };
        core.pool_admit(&keys, &phone, "Phone", roles).unwrap();
        assert!(!core.is_pool_contact(&phone), "a member with no grant");
        core.pool_grant(&keys, &phone, "file.inspect", Side::Request, "files")
            .unwrap();
        assert!(core.is_pool_contact(&phone));
        assert!(!core.is_pool_contact(&stranger));
        core.pool_set_standing(&keys, &phone, Status::Suspended)
            .unwrap();
        assert!(!core.is_pool_contact(&phone), "suspended");

        // While an invitation is open anyone may connect (for PoolJoin
        // only); not once it has expired.
        crate::code::TOKIO
            .block_on(core.pool_invite(&keys, "Tablet", roles))
            .unwrap();
        assert!(core.is_pool_contact(&stranger));
        core.pool_write(|c| {
            let mut list = invites(c)?;
            for i in &mut list {
                i.expires_ms = unix_ms() - 1;
            }
            set_invites(c, &list)
        })
        .unwrap();
        assert!(!core.is_pool_contact(&stranger));
        assert_eq!(
            core.pool_answer_join(&stranger, [0; 16], [0; 32]),
            Err(PoolError::NoInvitation)
        );
    }

    fn laptop(dir: &std::path::Path) -> (std::sync::Arc<crate::RelayCore>, std::path::PathBuf) {
        let core = crate::RelayCore::with_default_servers(
            dir.join("laptop").to_string_lossy().into_owned(),
            "laptop".into(),
            crate::RelayServers::default(),
        )
        .unwrap();
        let keys = dir.join("keys");
        core.set_pool_keys(&keys);
        core.pool_create(&keys).unwrap();
        (core, keys)
    }

    const DONATE: Roles = Roles {
        request: false,
        donate: true,
    };

    /// What a joining device sends for `code`.
    fn join_of(code: &str, joiner: &str) -> ([u8; 16], [u8; 32]) {
        let code = normal_code(code);
        let me = pool::device_bytes(joiner).unwrap();
        (invite_id(&code), proof(&code, &me))
    }

    fn members(core: &crate::RelayCore) -> usize {
        core.peer_logs
            .store()
            .read(load)
            .unwrap()
            .unwrap()
            .memberships
            .len()
    }

    #[test]
    fn two_devices_racing_with_one_code_admit_one_and_a_replay_admits_none() {
        let dir = tempfile::tempdir().unwrap();
        let (core, keys) = laptop(dir.path());
        let code = crate::code::TOKIO
            .block_on(core.pool_invite(&keys, "Worker", DONATE))
            .unwrap()
            .code;
        let (first, second) = (other(1), other(2));
        let racers: Vec<_> = [first.clone(), second.clone()]
            .into_iter()
            .map(|who| {
                let (core, code) = (std::sync::Arc::clone(&core), code.clone());
                std::thread::spawn(move || {
                    let (invite, proof) = join_of(&code, &who);
                    (who.clone(), core.pool_answer_join(&who, invite, proof))
                })
            })
            .collect();
        let results: Vec<_> = racers.into_iter().map(|t| t.join().unwrap()).collect();
        let winners: Vec<_> = results.iter().filter(|(_, r)| r.is_ok()).collect();
        assert_eq!(winners.len(), 1, "exactly one device gets in");
        assert!(results
            .iter()
            .filter(|(_, r)| r.is_err())
            .all(|(_, r)| r == &Err(PoolError::NoInvitation)));
        assert_eq!(members(&core), 1);
        // The same answer again, by the device that got in: refused.
        let winner = &winners[0].0;
        let (invite, proof) = join_of(&code, winner);
        assert_eq!(
            core.pool_answer_join(winner, invite, proof),
            Err(PoolError::NoInvitation)
        );
        assert_eq!(members(&core), 1);
        // And a proof made for one device doesn't work for another.
        let late = crate::code::TOKIO
            .block_on(core.pool_invite(&keys, "Other", DONATE))
            .unwrap()
            .code;
        let (invite, proof) = join_of(&late, &first);
        assert_eq!(
            core.pool_answer_join(&other(3), invite, proof),
            Err(PoolError::NoInvitation)
        );
        assert_eq!(members(&core), 1);
    }

    #[test]
    fn an_invitation_that_expires_during_a_join_admits_nobody() {
        let dir = tempfile::tempdir().unwrap();
        let (core, keys) = laptop(dir.path());
        let code = crate::code::TOKIO
            .block_on(core.pool_invite(&keys, "Worker", DONATE))
            .unwrap()
            .code;
        // The device has the code and is on its way; the 15 minutes end
        // before its join is answered.
        let joiner = other(1);
        let (invite, proof) = join_of(&code, &joiner);
        core.pool_write(|c| {
            let mut list = invites(c)?;
            for i in &mut list {
                i.expires_ms = unix_ms() - 1;
            }
            set_invites(c, &list)
        })
        .unwrap();
        assert_eq!(
            core.pool_answer_join(&joiner, invite, proof),
            Err(PoolError::NoInvitation)
        );
        assert_eq!(members(&core), 0);
        assert!(!core.is_pool_contact(&joiner));
    }

    #[test]
    fn a_grant_that_expires_or_a_revocation_ends_the_contact() {
        let dir = tempfile::tempdir().unwrap();
        let (core, keys) = laptop(dir.path());
        let (phone, tablet) = (other(1), other(2));
        core.pool_admit(&keys, &phone, "Phone", DONATE).unwrap();
        core.pool_admit(&keys, &tablet, "Tablet", DONATE).unwrap();
        // A grant that ends in a second and a half (signed as if issued
        // just under seven days ago).
        let soon = unix_ms() - pool::GRANT_LIFETIME_MS + 1500;
        core.pool_write(|c| {
            let (mut pool, authority) = core.pool_authority(c, &keys)?;
            let scope = pool::Scope {
                side: Side::Donate,
                workload: "files".into(),
                max_input_bytes: None,
                max_seconds: None,
                resources: Vec::new(),
            };
            let member = pool::device_bytes(&phone)?;
            pool.accept_grant(
                &authority.grant(member, "file.inspect", scope, soon)?,
                unix_ms(),
            )?;
            save(c, &pool)
        })
        .unwrap();
        core.pool_grant(&keys, &tablet, "file.inspect", Side::Donate, "files")
            .unwrap();
        assert!(core.is_pool_contact(&phone));
        assert!(core.is_pool_contact(&tablet));
        std::thread::sleep(std::time::Duration::from_millis(2000));
        assert!(!core.is_pool_contact(&phone), "its only grant expired");
        core.pool_set_standing(&keys, &tablet, Status::Revoked)
            .unwrap();
        assert!(!core.is_pool_contact(&tablet), "revoked");
        // Revoked for good: a fresh grant is refused, and reinstating
        // can't undo it.
        assert!(core
            .pool_grant(&keys, &tablet, "file.inspect", Side::Donate, "files")
            .is_err());
        assert!(!core.is_pool_contact(&tablet));
    }

    /// A pool contact reaches pool items on `relay/device/1` and nothing
    /// else, on any route this device serves: not the site
    /// (`relay/web/1`), not the Workshop catalog (`forge-relay/work/1`),
    /// not files, notes, messages, asks, the device list or groups. Each
    /// route asks these same checks of the core, so they are tested here
    /// against the real one, with a site shared and a capability offered.
    #[test]
    fn a_pool_contact_reaches_no_other_route() {
        use crate::device::DeviceInbound;
        let dir = tempfile::tempdir().unwrap();
        let (core, keys) = laptop(dir.path());
        let phone = other(1);
        core.pool_admit(&keys, &phone, "Phone", DONATE).unwrap();
        core.pool_grant(&keys, &phone, "file.inspect", Side::Donate, "files")
            .unwrap();
        let site = dir.path().join("site");
        std::fs::create_dir_all(&site).unwrap();
        crate::code::TOKIO
            .block_on(core.share_site(crate::SiteSource::Folder {
                path: site.to_string_lossy().into_owned(),
            }))
            .unwrap();
        crate::code::TOKIO
            .block_on(core.set_work_offered("file.inspect".into(), true))
            .unwrap();
        let host = crate::CoreDevices {
            core: std::sync::Arc::downgrade(&core),
        };
        assert_eq!(host.rights(&phone), Some(crate::device::Rights::POOL_ONLY));
        assert!(host.site().is_some(), "a site is shared");
        assert!(
            !host.granted(&phone, crate::Capability::Sites),
            "relay/web/1"
        );
        assert!(host.work_offers(&phone).is_empty(), "forge-relay/work/1");
        assert!(!host.still_takes_from(&phone), "files and notes");
        assert!(!host.still_may_ask(&phone), "asks");
        assert!(!host.still_sees_devices(&phone), "the device list");
        assert!(!host.still_takes_group_file(&phone, "00"), "group files");
        assert!(core.devices().is_empty(), "not a device of this one");
        // Blobs (iroh-blobs) are served only for what a send to that
        // device offers: nothing is offered to a pool contact here.
        let node = crate::code::TOKIO.block_on(core.node()).unwrap();
        let id: iroh::EndpointId = phone.parse().unwrap();
        assert!(crate::node::lock(&node.device_allowed)
            .get(&id)
            .is_none_or(|h| h.is_empty()));
    }
}
