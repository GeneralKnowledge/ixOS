//! The compute pool, P1 (docs/relay-workshop-pool.md): the authority's
//! identity, membership, signed grants, policy versions and revocation.
//!
//! - **The authority** is an Ed25519 key of its own, never a device's
//!   endpoint key. Its public key is the **network id**, which every member
//!   pins; nothing signed by another key is accepted for that network.
//! - **Records** (a membership, a grant, a policy) are CBOR, signed by the
//!   authority over their exact bytes with a domain prefix per kind, so a
//!   signature for one kind can't pass for another.
//! - **Two permissions.** A grant here is the network permission only. The
//!   donor's own offer (P2) is the machine permission; neither stands in
//!   for the other, and neither comes from Relay trust.
//! - **One expiry system.** A membership doesn't expire: a member is active
//!   while it holds an unexpired grant (7 days, renewed by the authority).
//! - **Standing.** Suspending, reinstating and revoking a member are policy
//!   changes: each raises the policy version and records the version it
//!   took effect at. A grant or membership signed before that version is
//!   refused, so a reinstated member's old grants stay dead.
//! - **Clock rollback.** Each device keeps the latest time it trusted. A
//!   clock that reads earlier than that (beyond a few minutes' slack) fails
//!   every time-dependent check closed, so an expired grant never comes
//!   back because a clock moved.
//!
//! Pure rules and their rows. Delivering records to members, joining by an
//! invitation, the key's encrypted backup and the pool-contact allowlist
//! are P1's second part.

use forge_storage::rusqlite::{params, Connection, OptionalExtension};
use iroh::{PublicKey, SecretKey, Signature};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::hex::{hex, unhex};
use crate::model::RelayError;

/// How long a grant holds once signed.
pub const GRANT_LIFETIME_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// How far behind the latest trusted time a clock may read, and how far
/// ahead a record may say it was issued, before time isn't trusted: the
/// skew two honest clocks may have.
pub const CLOCK_SLACK_MS: i64 = 5 * 60 * 1000;
/// The longest member name the authority signs.
pub const MAX_NAME_CHARS: usize = 64;
/// What every signature here starts with.
const SIGNED_AS: &[u8] = b"relay/pool/1 ";

/// Which record a signed envelope holds.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Membership,
    Grant,
    Policy,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::Membership => "membership",
            Kind::Grant => "grant",
            Kind::Policy => "policy",
        }
    }
}

/// What a member may do in the network.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Roles {
    pub request: bool,
    pub donate: bool,
}

/// One device admitted to the network. It has no expiry of its own.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Membership {
    pub network: [u8; 32],
    /// The member device's endpoint id.
    pub member: [u8; 32],
    /// For people; never used for a decision.
    pub display_name: String,
    pub roles: Roles,
    pub issued_ms: i64,
    pub policy_version: u64,
}

/// Which side of a task a grant is for.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// May ask donors for the capability.
    Request,
    /// May offer its capacity for the capability.
    Donate,
}

/// What a grant covers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub side: Side,
    /// The workload class, one the policy approves.
    pub workload: String,
    /// The largest input a task under it may send (request).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_input_bytes: Option<u64>,
    /// The longest a task under it may run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_seconds: Option<u32>,
    /// The resource types it may offer (donate): "cpu", "memory", "gpu".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<String>,
}

/// The network permission for one capability, for one device.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub grant_id: [u8; 16],
    pub network: [u8; 32],
    pub subject: [u8; 32],
    /// A Workshop capability name, such as `file.inspect`.
    pub capability: String,
    pub scope: Scope,
    pub issued_ms: i64,
    pub expires_ms: i64,
    pub policy_version: u64,
}

/// A kind of work the network approves, with its limits.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct WorkloadClass {
    pub name: String,
    pub max_seconds: u32,
    pub max_input_bytes: u64,
}

/// Where a member stands, when that changed from admitted.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Suspended,
    /// Admitted again after a suspension: only what is signed since counts.
    Reinstated,
    /// For good.
    Revoked,
}

/// One member's standing, and the policy version it took effect at.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Standing {
    pub member: [u8; 32],
    pub status: Status,
    pub since: u64,
}

/// The network's current rules. Each change raises `version` by one.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub network: [u8; 32],
    pub version: u64,
    /// Members whose standing changed, newest change each.
    pub standing: Vec<Standing>,
    pub workload_classes: Vec<WorkloadClass>,
    pub issued_ms: i64,
}

/// A record as it travels and is kept: its exact bytes and the
/// authority's signature over them.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    pub kind: Kind,
    #[serde(with = "serde_bytes")]
    pub body: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub signature: Vec<u8>,
}

impl Signed {
    pub fn encode(&self) -> Vec<u8> {
        cbor(self)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, PoolError> {
        ciborium::from_reader(bytes).map_err(|_| PoolError::Malformed)
    }
}

/// A record the authority signs.
pub trait PoolRecord: Serialize + DeserializeOwned {
    const KIND: Kind;
    fn network(&self) -> &[u8; 32];
    fn issued_ms(&self) -> i64;
}

impl PoolRecord for Membership {
    const KIND: Kind = Kind::Membership;
    fn network(&self) -> &[u8; 32] {
        &self.network
    }
    fn issued_ms(&self) -> i64 {
        self.issued_ms
    }
}

impl PoolRecord for Grant {
    const KIND: Kind = Kind::Grant;
    fn network(&self) -> &[u8; 32] {
        &self.network
    }
    fn issued_ms(&self) -> i64 {
        self.issued_ms
    }
}

impl PoolRecord for Policy {
    const KIND: Kind = Kind::Policy;
    fn network(&self) -> &[u8; 32] {
        &self.network
    }
    fn issued_ms(&self) -> i64 {
        self.issued_ms
    }
}

/// Why a record or a request wasn't accepted: each names the check that
/// failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PoolError {
    #[error("the record is unreadable")]
    Malformed,
    #[error("the record isn't the kind expected")]
    WrongKind,
    #[error("the record is for another network")]
    WrongNetwork,
    #[error("the record isn't signed by this network's authority")]
    BadSignature,
    #[error("the record says it was issued in the future")]
    FromTheFuture,
    #[error("the record isn't for this device")]
    NotForThisDevice,
    #[error("the grant has expired")]
    Expired,
    #[error("the record was signed under policy {signed}, before the change at policy {since}")]
    StalePolicy { signed: u64, since: u64 },
    #[error("that member is revoked")]
    Revoked,
    #[error("that member is suspended")]
    Suspended,
    #[error("a policy older than the one held (version {held})")]
    OlderPolicy { held: u64 },
    #[error(
        "this device's clock reads earlier than a time it already trusted; \
         nothing time-dependent is accepted until it catches up"
    )]
    ClockRolledBack,
    #[error("this device isn't in a pool")]
    NoNetwork,
    #[error("that device isn't a member of the pool")]
    NotMember,
    #[error("that member's role doesn't allow it")]
    NoRole,
    #[error("no unexpired {side:?} grant for {capability}")]
    NotGranted { capability: String, side: Side },
    #[error("the network approves no workload class {0}")]
    UnknownWorkload(String),
    #[error("{0} isn't a capability name")]
    BadCapability(String),
    #[error("this device isn't the network's authority")]
    NotAuthority,
    #[error("a member's name is at most {max} characters")]
    NameTooLong { max: u32 },
    #[error("a backup passphrase needs at least {min} characters")]
    WeakPassphrase { min: u32 },
    #[error("the passphrase is wrong, or the backup was changed")]
    BadPassphrase,
    #[error(
        "this device's saved pool clock is missing or unreadable; \
         nothing time-dependent is trusted until the pool is restored"
    )]
    ClockStateLost,
    #[error("no open invitation matches that code (each works once, for 15 minutes)")]
    NoInvitation,
    #[error("refused: {0}")]
    Refused(String),
    #[error("this device is already in a pool")]
    AlreadyInPool,
    #[error("{0} isn't a device id")]
    BadDevice(String),
    #[error("no task {0} here")]
    NoTask(String),
    #[error("{0}")]
    Task(String),
    #[error("{0}")]
    BadInput(String),
    #[error(
        "the pool policy kept beside the authority key is damaged; \
         nothing is decided until it is restored (relay pool restore)"
    )]
    PolicyMarkDamaged,
    #[error("{0}")]
    Storage(String),
}

impl From<RelayError> for PoolError {
    fn from(err: RelayError) -> Self {
        PoolError::Storage(err.to_string())
    }
}

impl From<forge_storage::rusqlite::Error> for PoolError {
    fn from(err: forge_storage::rusqlite::Error) -> Self {
        PoolError::Storage(err.to_string())
    }
}

fn cbor<T: Serialize>(value: &T) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(value, &mut out).expect("CBOR into a Vec");
    out
}

fn signed_bytes(kind: Kind, body: &[u8]) -> Vec<u8> {
    let mut out = SIGNED_AS.to_vec();
    out.extend_from_slice(kind.word().as_bytes());
    out.push(0);
    out.extend_from_slice(body);
    out
}

/// Signs `record` with the authority's key.
pub fn sign<T: PoolRecord>(key: &SecretKey, record: &T) -> Signed {
    let body = cbor(record);
    let signature = key.sign(&signed_bytes(T::KIND, &body));
    Signed {
        kind: T::KIND,
        body,
        signature: signature.to_bytes().to_vec(),
    }
}

/// The record in `signed`, if it is a `T` signed by `network`'s authority
/// and names that network. Says nothing yet about time or standing.
pub fn open<T: PoolRecord>(network: &PublicKey, signed: &Signed) -> Result<T, PoolError> {
    if signed.kind != T::KIND {
        return Err(PoolError::WrongKind);
    }
    let bytes: &[u8; Signature::LENGTH] = signed
        .signature
        .as_slice()
        .try_into()
        .map_err(|_| PoolError::Malformed)?;
    network
        .verify(
            &signed_bytes(signed.kind, &signed.body),
            &Signature::from_bytes(bytes),
        )
        .map_err(|_| PoolError::BadSignature)?;
    let record: T =
        ciborium::from_reader(signed.body.as_slice()).map_err(|_| PoolError::Malformed)?;
    if record.network() != network.as_bytes() {
        return Err(PoolError::WrongNetwork);
    }
    Ok(record)
}

/// The latest time this device has trusted, so a clock moved back can't
/// make an expired grant valid again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clock {
    pub latest_ms: i64,
}

impl Clock {
    /// `now_ms`, if the clock can be trusted: not earlier than the latest
    /// trusted time (less the slack). Moves the latest time on.
    pub fn now(&mut self, now_ms: i64) -> Result<i64, PoolError> {
        if now_ms + CLOCK_SLACK_MS < self.latest_ms {
            return Err(PoolError::ClockRolledBack);
        }
        self.latest_ms = self.latest_ms.max(now_ms);
        Ok(now_ms)
    }

    /// A record issued at `issued_ms` was accepted at `now_ms`: its time is
    /// trusted too. One from further ahead than the slack is refused.
    fn saw(&mut self, issued_ms: i64, now_ms: i64) -> Result<(), PoolError> {
        if issued_ms > now_ms + CLOCK_SLACK_MS {
            return Err(PoolError::FromTheFuture);
        }
        self.latest_ms = self.latest_ms.max(issued_ms);
        Ok(())
    }
}

/// One network as this device holds it: the pinned authority, the newest
/// policy, and the memberships and grants it has accepted.
#[derive(Clone, Debug)]
pub struct Pool {
    pub network: PublicKey,
    pub policy: Option<(Policy, Signed)>,
    pub memberships: Vec<(Membership, Signed)>,
    pub grants: Vec<(Grant, Signed)>,
    pub clock: Clock,
}

impl Pool {
    /// A network pinned by its authority's public key, holding nothing yet.
    pub fn pinned(network: PublicKey) -> Self {
        Self {
            network,
            policy: None,
            memberships: Vec::new(),
            grants: Vec::new(),
            clock: Clock::default(),
        }
    }

    pub fn version(&self) -> u64 {
        self.policy.as_ref().map_or(0, |(p, _)| p.version)
    }

    fn standing(&self, member: &[u8; 32]) -> Option<Standing> {
        self.policy
            .as_ref()
            .and_then(|(p, _)| p.standing.iter().find(|s| &s.member == member).copied())
    }

    /// Whether a record about `member`, signed under `signed_version`,
    /// still counts: the member isn't suspended or revoked, and the record
    /// is at least as new as the last change to its standing.
    fn in_standing(&self, member: &[u8; 32], signed_version: u64) -> Result<(), PoolError> {
        let Some(s) = self.standing(member) else {
            return Ok(());
        };
        match s.status {
            Status::Revoked => Err(PoolError::Revoked),
            Status::Suspended => Err(PoolError::Suspended),
            Status::Reinstated if signed_version < s.since => Err(PoolError::StalePolicy {
                signed: signed_version,
                since: s.since,
            }),
            Status::Reinstated => Ok(()),
        }
    }

    /// Takes a newer policy. The same version again is a no-op; an older
    /// one is refused.
    pub fn accept_policy(&mut self, signed: &Signed, now_ms: i64) -> Result<bool, PoolError> {
        let now = self.clock.now(now_ms)?;
        let policy: Policy = open(&self.network, signed)?;
        let held = self.version();
        if policy.version < held {
            return Err(PoolError::OlderPolicy { held });
        }
        if policy.version == held && held > 0 {
            return Ok(false);
        }
        self.clock.saw(policy.issued_ms, now)?;
        self.policy = Some((policy, signed.clone()));
        Ok(true)
    }

    /// Takes a membership, replacing an older one for the same member.
    pub fn accept_membership(&mut self, signed: &Signed, now_ms: i64) -> Result<(), PoolError> {
        let now = self.clock.now(now_ms)?;
        let m: Membership = open(&self.network, signed)?;
        self.in_standing(&m.member, m.policy_version)?;
        self.clock.saw(m.issued_ms, now)?;
        self.memberships.retain(|(old, _)| old.member != m.member);
        self.memberships.push((m, signed.clone()));
        Ok(())
    }

    /// Takes a grant. An expired one, or one for a member not in good
    /// standing, is refused.
    pub fn accept_grant(&mut self, signed: &Signed, now_ms: i64) -> Result<(), PoolError> {
        let now = self.clock.now(now_ms)?;
        let g: Grant = open(&self.network, signed)?;
        self.clock.saw(g.issued_ms, now)?;
        self.valid(&g, now)?;
        self.grants.retain(|(old, _)| old.grant_id != g.grant_id);
        self.grants.push((g, signed.clone()));
        Ok(())
    }

    /// Whether `g` holds at `now`: unexpired, and its subject in standing
    /// for the version it was signed under.
    fn valid(&self, g: &Grant, now: i64) -> Result<(), PoolError> {
        if now >= g.expires_ms {
            return Err(PoolError::Expired);
        }
        self.in_standing(&g.subject, g.policy_version)
    }

    /// The membership of `member`, if it is admitted and in standing.
    pub fn member(&self, member: &[u8; 32]) -> Result<&Membership, PoolError> {
        let (m, _) = self
            .memberships
            .iter()
            .find(|(m, _)| &m.member == member)
            .ok_or(PoolError::NotMember)?;
        self.in_standing(member, m.policy_version)?;
        Ok(m)
    }

    /// The network permission check: `subject` is a member in standing
    /// with the role for `side`, holding an unexpired grant for
    /// `capability` on that side (and for `workload`, when given). Returns
    /// the grant it would run under. Every time-dependent part fails
    /// closed on a clock moved back.
    pub fn authorised(
        &mut self,
        subject: &[u8; 32],
        capability: &str,
        side: Side,
        workload: Option<&str>,
        now_ms: i64,
    ) -> Result<Grant, PoolError> {
        let now = self.clock.now(now_ms)?;
        let m = self.member(subject)?;
        let role = match side {
            Side::Request => m.roles.request,
            Side::Donate => m.roles.donate,
        };
        if !role {
            return Err(PoolError::NoRole);
        }
        let mut last_err = PoolError::NotGranted {
            capability: capability.to_string(),
            side,
        };
        for (g, _) in &self.grants {
            if &g.subject != subject
                || g.capability != capability
                || g.scope.side != side
                || workload.is_some_and(|w| w != g.scope.workload)
            {
                continue;
            }
            match self.valid(g, now) {
                Ok(()) => return Ok(g.clone()),
                Err(err) => last_err = err,
            }
        }
        Err(last_err)
    }

    /// Whether `member` is active: in standing, with any unexpired grant.
    pub fn active(&mut self, member: &[u8; 32], now_ms: i64) -> bool {
        let Ok(now) = self.clock.now(now_ms) else {
            return false;
        };
        self.member(member).is_ok()
            && self
                .grants
                .iter()
                .any(|(g, _)| &g.subject == member && self.valid(g, now).is_ok())
    }
}

/// The authority, on the one device that holds its key.
pub struct Authority {
    key: SecretKey,
    pub policy: Policy,
}

impl std::fmt::Debug for Authority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Authority")
            .field("network", &self.network())
            .field("policy", &self.policy)
            .finish()
    }
}

/// The workload class a new network approves: Workshop's built-in file
/// work, at `file.inspect`'s limits.
pub fn first_workload_class() -> WorkloadClass {
    WorkloadClass {
        name: "files".into(),
        max_seconds: 300,
        max_input_bytes: crate::model::MAX_FILE_BYTES,
    }
}

impl Authority {
    /// A new network: a new key, and its first policy.
    pub fn create(now_ms: i64) -> (Self, Signed) {
        let key = SecretKey::from_bytes(&crate::hex::random());
        let policy = Policy {
            network: *key.public().as_bytes(),
            version: 1,
            standing: Vec::new(),
            workload_classes: vec![first_workload_class()],
            issued_ms: now_ms,
        };
        let me = Self { key, policy };
        let signed = me.signed_policy();
        (me, signed)
    }

    /// The authority for `key`, with the policy it last signed.
    pub fn restore(key: SecretKey, policy: Policy) -> Result<Self, PoolError> {
        if &policy.network != key.public().as_bytes() {
            return Err(PoolError::WrongNetwork);
        }
        Ok(Self { key, policy })
    }

    pub fn network(&self) -> PublicKey {
        self.key.public()
    }

    pub(crate) fn secret(&self) -> &SecretKey {
        &self.key
    }

    pub fn signed_policy(&self) -> Signed {
        sign(&self.key, &self.policy)
    }

    /// Admits `member` with `roles`.
    pub fn admit(
        &self,
        member: [u8; 32],
        display_name: &str,
        roles: Roles,
        now_ms: i64,
    ) -> Result<Signed, PoolError> {
        self.usable(&member)?;
        let display_name = crate::device::clean_offered_name(display_name, "member");
        if display_name.chars().count() > MAX_NAME_CHARS {
            return Err(PoolError::NameTooLong {
                max: MAX_NAME_CHARS as u32,
            });
        }
        Ok(sign(
            &self.key,
            &Membership {
                network: *self.network().as_bytes(),
                member,
                display_name,
                roles,
                issued_ms: now_ms,
                policy_version: self.policy.version,
            },
        ))
    }

    /// A 7-day grant for `subject`. The capability must be a Workshop
    /// capability name and the workload a class the policy approves; the
    /// grant's limits are the class's, or less.
    pub fn grant(
        &self,
        subject: [u8; 32],
        capability: &str,
        mut scope: Scope,
        now_ms: i64,
    ) -> Result<Signed, PoolError> {
        self.usable(&subject)?;
        if !crate::workshop::valid_name(capability) {
            return Err(PoolError::BadCapability(capability.into()));
        }
        let class = self
            .policy
            .workload_classes
            .iter()
            .find(|c| c.name == scope.workload)
            .ok_or_else(|| PoolError::UnknownWorkload(scope.workload.clone()))?;
        scope.max_seconds = Some(
            scope
                .max_seconds
                .map_or(class.max_seconds, |s| s.min(class.max_seconds)),
        );
        scope.max_input_bytes = Some(
            scope
                .max_input_bytes
                .map_or(class.max_input_bytes, |b| b.min(class.max_input_bytes)),
        );
        let grant_id: [u8; 16] = crate::hex::random()[..16].try_into().expect("16 bytes");
        Ok(sign(
            &self.key,
            &Grant {
                grant_id,
                network: *self.network().as_bytes(),
                subject,
                capability: capability.to_string(),
                scope,
                issued_ms: now_ms,
                expires_ms: now_ms + GRANT_LIFETIME_MS,
                policy_version: self.policy.version,
            },
        ))
    }

    fn usable(&self, member: &[u8; 32]) -> Result<(), PoolError> {
        match self
            .policy
            .standing
            .iter()
            .find(|s| &s.member == member)
            .map(|s| s.status)
        {
            Some(Status::Revoked) => Err(PoolError::Revoked),
            Some(Status::Suspended) => Err(PoolError::Suspended),
            _ => Ok(()),
        }
    }

    /// Changes `member`'s standing: a new policy version. A revoked member
    /// stays revoked.
    pub fn set_standing(
        &mut self,
        member: [u8; 32],
        status: Status,
        now_ms: i64,
    ) -> Result<Signed, PoolError> {
        if self
            .policy
            .standing
            .iter()
            .any(|s| s.member == member && s.status == Status::Revoked)
        {
            return Err(PoolError::Revoked);
        }
        self.policy.version += 1;
        self.policy.issued_ms = now_ms;
        let since = self.policy.version;
        self.policy.standing.retain(|s| s.member != member);
        self.policy.standing.push(Standing {
            member,
            status,
            since,
        });
        Ok(self.signed_policy())
    }
}

// The rows.

const NETWORK_KEY: &str = "pool_network";
const CLOCK_KEY: &str = "pool_clock_ms";

pub(crate) fn meta(c: &Connection, key: &str) -> Result<Option<String>, PoolError> {
    Ok(
        c.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
            r.get(0)
        })
        .optional()?,
    )
}

pub(crate) fn set_meta(c: &Connection, key: &str, value: &str) -> Result<(), PoolError> {
    c.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![key, value],
    )?;
    Ok(())
}

/// The pool this device is in, as saved, every record checked again on
/// the way in (one that no longer passes is left out, not trusted).
pub(crate) fn load(c: &Connection) -> Result<Option<Pool>, PoolError> {
    let Some(network) = meta(c, NETWORK_KEY)? else {
        return Ok(None);
    };
    let bytes: [u8; 32] = unhex(&network)
        .and_then(|b| b.try_into().ok())
        .ok_or(PoolError::Malformed)?;
    let network = PublicKey::from_bytes(&bytes).map_err(|_| PoolError::Malformed)?;
    let mut pool = Pool::pinned(network);
    // Saved with the pin, so a pool without a readable clock is damaged:
    // starting again from zero would undo the rollback guard.
    pool.clock.latest_ms = meta(c, CLOCK_KEY)?
        .and_then(|v| v.parse().ok())
        .ok_or(PoolError::ClockStateLost)?;
    let mut stmt = c.prepare(
        "SELECT kind, signed FROM pool_records WHERE network = ?1 ORDER BY kind DESC, version",
    )?;
    let rows: Vec<(String, String)> = stmt
        .query_map(params![hex(network.as_bytes())], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    // Policy first, so memberships and grants are checked against it.
    for (_, signed) in rows.iter().filter(|(k, _)| k == "policy") {
        if let Some(s) = unhex(signed).and_then(|b| Signed::decode(&b).ok()) {
            if let Ok(policy) = open::<Policy>(&pool.network, &s) {
                if policy.version >= pool.version() {
                    pool.policy = Some((policy, s));
                }
            }
        }
    }
    for (kind, signed) in rows.iter().filter(|(k, _)| k != "policy") {
        let Some(s) = unhex(signed).and_then(|b| Signed::decode(&b).ok()) else {
            continue;
        };
        match kind.as_str() {
            "membership" => {
                if let Ok(m) = open::<Membership>(&pool.network, &s) {
                    pool.memberships.retain(|(o, _)| o.member != m.member);
                    pool.memberships.push((m, s));
                }
            }
            "grant" => {
                if let Ok(g) = open::<Grant>(&pool.network, &s) {
                    pool.grants.push((g, s));
                }
            }
            _ => {}
        }
    }
    Ok(Some(pool))
}

/// Pins `network`: from now on this device takes records only from its
/// authority. A device is in one pool at a time.
pub(crate) fn pin(c: &Connection, network: &PublicKey) -> Result<(), PoolError> {
    if let Some(held) = meta(c, NETWORK_KEY)? {
        if held != hex(network.as_bytes()) {
            return Err(PoolError::WrongNetwork);
        }
        return Ok(());
    }
    set_meta(c, NETWORK_KEY, &hex(network.as_bytes()))?;
    set_meta(c, CLOCK_KEY, "0")
}

/// Saves `pool`'s clock and every record it holds, replacing what was
/// saved: run it in the transaction that accepted them.
pub(crate) fn save(c: &Connection, pool: &Pool) -> Result<(), PoolError> {
    let network = hex(pool.network.as_bytes());
    set_meta(c, CLOCK_KEY, &pool.clock.latest_ms.to_string())?;
    c.execute(
        "DELETE FROM pool_records WHERE network = ?1",
        params![network],
    )?;
    let put =
        |kind: Kind,
         id: String,
         subject: String,
         version: u64,
         expires: Option<i64>,
         s: &Signed| {
            c.execute(
            "INSERT INTO pool_records (network, kind, id, subject, version, expires_ms, signed) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![network, kind.word(), id, subject, version as i64, expires, hex(&s.encode())],
        )
        };
    if let Some((p, s)) = &pool.policy {
        put(
            Kind::Policy,
            p.version.to_string(),
            String::new(),
            p.version,
            None,
            s,
        )?;
    }
    for (m, s) in &pool.memberships {
        put(
            Kind::Membership,
            hex(&m.member),
            hex(&m.member),
            m.policy_version,
            None,
            s,
        )?;
    }
    for (g, s) in &pool.grants {
        put(
            Kind::Grant,
            hex(&g.grant_id),
            hex(&g.subject),
            g.policy_version,
            Some(g.expires_ms),
            s,
        )?;
    }
    Ok(())
}

/// Where the authority's secret key for `network` is kept: its own file,
/// readable only by the user Relay runs as, in a folder the caller names
/// that is **outside** Relay's data folder, so the data folder can be
/// backed up, synced or copied without carrying it (W0.5, The authority
/// key). Named by the network, so keys never collide.
pub(crate) fn key_path(dir: &std::path::Path, network: &PublicKey) -> std::path::PathBuf {
    dir.join(format!("{network}.key"))
}

/// Saves the authority's key, mode 0600, refusing to replace one.
pub(crate) fn save_key(path: &std::path::Path, key: &SecretKey) -> Result<(), PoolError> {
    use std::io::Write;
    let storage = |e: std::io::Error| PoolError::Storage(e.to_string());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(storage)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                .map_err(storage)?;
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(storage)?;
    file.write_all(&key.to_bytes()).map_err(storage)?;
    file.sync_all().map_err(storage)
}

/// The authority's key, if this device holds one.
pub(crate) fn load_key(path: &std::path::Path) -> Result<Option<SecretKey>, PoolError> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let bytes: [u8; 32] = bytes.try_into().map_err(|_| PoolError::Malformed)?;
            Ok(Some(SecretKey::from_bytes(&bytes)))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(PoolError::Storage(e.to_string())),
    }
}

/// Where this device keeps the newest policy it has trusted, beside the
/// authority's key and outside Relay's data folder: a database put back
/// from an older copy can't bring back a revoked or suspended member,
/// because the policy that changed its standing is still here, signed,
/// and is taken again (Reuben's review of #514). It only ever moves
/// forward. Lose both the database and this folder and the authority
/// signs from its backup, as before.
pub(crate) fn mark_path(dir: &std::path::Path, network: &PublicKey) -> std::path::PathBuf {
    dir.join(format!("{network}.policy"))
}

/// The newest policy kept beside the key, if any. One that is unreadable
/// or doesn't verify fails closed: nothing is decided on a database that
/// may be older than what this device has seen.
fn read_mark(
    dir: &std::path::Path,
    network: &PublicKey,
) -> Result<Option<(Policy, Signed)>, PoolError> {
    let bytes = match std::fs::read(mark_path(dir, network)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(PoolError::Storage(e.to_string())),
    };
    let damaged = || PoolError::PolicyMarkDamaged;
    let signed = Signed::decode(&bytes).map_err(|_| damaged())?;
    let policy = open::<Policy>(network, &signed).map_err(|_| damaged())?;
    Ok(Some((policy, signed)))
}

/// Keeps `pool`'s policy beside the key when it is newer than the one
/// kept there: written whole to a new file, synced, then renamed over the
/// old, so a crash leaves one or the other.
pub(crate) fn save_mark(dir: &std::path::Path, pool: &Pool) -> Result<(), PoolError> {
    use std::io::Write;
    let Some((policy, signed)) = &pool.policy else {
        return Ok(());
    };
    if read_mark(dir, &pool.network)?.is_some_and(|(held, _)| held.version >= policy.version) {
        return Ok(());
    }
    let storage = |e: std::io::Error| PoolError::Storage(e.to_string());
    std::fs::create_dir_all(dir).map_err(storage)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(storage)?;
    }
    let path = mark_path(dir, &pool.network);
    let partial = path.with_extension("policy.partial");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&partial).map_err(storage)?;
    file.write_all(&signed.encode()).map_err(storage)?;
    file.sync_all().map_err(storage)?;
    std::fs::rename(&partial, &path).map_err(storage)?;
    if let Ok(folder) = std::fs::File::open(dir) {
        let _ = folder.sync_all();
    }
    Ok(())
}

/// Takes the policy kept beside the key into `pool` when it is newer than
/// the database's. Returns whether it was.
pub(crate) fn apply_mark(
    dir: &std::path::Path,
    pool: &mut Pool,
    now_ms: i64,
) -> Result<bool, PoolError> {
    let Some((policy, signed)) = read_mark(dir, &pool.network)? else {
        return Ok(false);
    };
    if policy.version <= pool.version() {
        return Ok(false);
    }
    pool.accept_policy(&signed, now_ms)
}

// The authority's side, on the device that holds the key (the laptop).

/// A member as the authority's device sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberView {
    pub member: String,
    pub display_name: String,
    pub roles: Roles,
    pub status: Option<Status>,
    pub grants: Vec<GrantView>,
}

/// One grant, for `relay pool show`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantView {
    pub capability: String,
    pub side: Side,
    pub workload: String,
    pub expires_ms: i64,
    /// Why it no longer authorises anything, if it doesn't.
    pub ended: Option<PoolError>,
}

/// The pool this device is in, for `relay pool show`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolView {
    pub network: String,
    pub authority: bool,
    pub policy_version: u64,
    pub workload_classes: Vec<WorkloadClass>,
    pub members: Vec<MemberView>,
}

pub(crate) fn device_bytes(endpoint_id: &str) -> Result<[u8; 32], PoolError> {
    endpoint_id
        .parse::<PublicKey>()
        .map(|k| *k.as_bytes())
        .map_err(|_| PoolError::BadDevice(endpoint_id.to_string()))
}

pub(crate) fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

impl crate::RelayCore {
    /// Runs `work` in one transaction: an error rolls everything back.
    pub(crate) fn pool_write<T>(
        &self,
        work: impl FnOnce(&Connection) -> Result<T, PoolError>,
    ) -> Result<T, PoolError> {
        let mut failed = None;
        let done = self.peer_logs.store().write(|c| {
            work(c).map_err(|err| {
                let reason = err.to_string();
                failed = Some(err);
                RelayError::Storage { reason }
            })
        });
        match (done, failed) {
            (Ok(v), _) => Ok(v),
            (Err(_), Some(err)) => Err(err),
            (Err(err), None) => Err(err.into()),
        }
    }

    /// The saved pool and this device's authority over it.
    pub(crate) fn pool_authority(
        &self,
        c: &Connection,
        keys: &std::path::Path,
    ) -> Result<(Pool, Authority), PoolError> {
        let mut pool = load(c)?.ok_or(PoolError::NoNetwork)?;
        let key = load_key(&key_path(keys, &pool.network))?.ok_or(PoolError::NotAuthority)?;
        if key.public() != pool.network {
            return Err(PoolError::NotAuthority);
        }
        // A database older than the last policy signed here signs on from
        // that policy, never from its own.
        apply_mark(keys, &mut pool, unix_ms())?;
        let policy = pool
            .policy
            .as_ref()
            .map(|(p, _)| p.clone())
            .ok_or(PoolError::NoNetwork)?;
        Ok((pool, Authority::restore(key, policy)?))
    }

    /// Makes a new pool with this device as its authority: a new key, kept
    /// in its own 0600 file in `keys` (outside Relay's data folder), and
    /// the first policy. Returns the network id members pin.
    ///
    /// The key file is written first and removed again if the database
    /// change fails, so a failure leaves neither. A crash between the two
    /// leaves only a file named for a network nothing pinned, which blocks
    /// nothing.
    pub fn pool_create(&self, keys: &std::path::Path) -> Result<String, PoolError> {
        let now = unix_ms();
        if self.peer_logs.store().read(load)?.is_some() {
            return Err(PoolError::AlreadyInPool);
        }
        let (authority, policy) = Authority::create(now);
        let path = key_path(keys, &authority.network());
        save_key(&path, authority.secret())?;
        let made = self.pool_write(|c| {
            if load(c)?.is_some() {
                return Err(PoolError::AlreadyInPool);
            }
            pin(c, &authority.network())?;
            let mut pool = Pool::pinned(authority.network());
            pool.accept_policy(&policy, now)?;
            save(c, &pool)?;
            Ok((authority.network().to_string(), pool))
        });
        let (network, pool) = match made {
            Ok(made) => made,
            Err(err) => {
                let _ = std::fs::remove_file(&path);
                return Err(err);
            }
        };
        save_mark(keys, &pool)?;
        Ok(network)
    }

    /// An authority change in one transaction, then its policy kept
    /// beside the key once the database has it.
    fn authority_write<T>(
        &self,
        keys: &std::path::Path,
        work: impl FnOnce(&mut Pool, &mut Authority) -> Result<T, PoolError>,
    ) -> Result<T, PoolError> {
        let (value, pool) = self.pool_write(|c| {
            let (mut pool, mut authority) = self.pool_authority(c, keys)?;
            let value = work(&mut pool, &mut authority)?;
            save(c, &pool)?;
            Ok((value, pool))
        })?;
        save_mark(keys, &pool)?;
        Ok(value)
    }

    /// Brings the saved pool up to the newest policy kept in `keys`, when
    /// the database is older (put back from a copy). Run when Relay opens.
    pub fn pool_catch_up(&self, keys: &std::path::Path) -> Result<bool, PoolError> {
        if self.peer_logs.store().read(load)?.is_none() {
            return Ok(false);
        }
        self.pool_write(|c| {
            let Some(mut pool) = load(c)? else {
                return Ok(false);
            };
            let newer = apply_mark(keys, &mut pool, unix_ms())?;
            if newer {
                save(c, &pool)?;
            }
            Ok(newer)
        })
    }

    /// Admits a device to the pool with `roles`.
    pub fn pool_admit(
        &self,
        keys: &std::path::Path,
        endpoint_id: &str,
        display_name: &str,
        roles: Roles,
    ) -> Result<(), PoolError> {
        let member = device_bytes(endpoint_id)?;
        let now = unix_ms();
        self.authority_write(keys, |pool, authority| {
            pool.accept_membership(&authority.admit(member, display_name, roles, now)?, now)
        })
    }

    /// A 7-day grant for a member, on one side, for one workload class.
    pub fn pool_grant(
        &self,
        keys: &std::path::Path,
        endpoint_id: &str,
        capability: &str,
        side: Side,
        workload: &str,
    ) -> Result<i64, PoolError> {
        let subject = device_bytes(endpoint_id)?;
        let now = unix_ms();
        self.authority_write(keys, |pool, authority| {
            let m = pool.member(&subject)?;
            let role = match side {
                Side::Request => m.roles.request,
                Side::Donate => m.roles.donate,
            };
            if !role {
                return Err(PoolError::NoRole);
            }
            let scope = Scope {
                side,
                workload: workload.to_string(),
                max_input_bytes: None,
                max_seconds: None,
                resources: Vec::new(),
            };
            let signed = authority.grant(subject, capability, scope, now)?;
            pool.accept_grant(&signed, now)?;
            Ok(now + GRANT_LIFETIME_MS)
        })
    }

    /// Suspends, reinstates or revokes a member: a new policy version.
    pub fn pool_set_standing(
        &self,
        keys: &std::path::Path,
        endpoint_id: &str,
        status: Status,
    ) -> Result<u64, PoolError> {
        let member = device_bytes(endpoint_id)?;
        let now = unix_ms();
        self.authority_write(keys, |pool, authority| {
            // Admitted, whatever its standing: reinstating a suspended
            // member is the point.
            if !pool.memberships.iter().any(|(m, _)| m.member == member) {
                return Err(PoolError::NotMember);
            }
            let signed = authority.set_standing(member, status, now)?;
            pool.accept_policy(&signed, now)?;
            if status == Status::Reinstated {
                // Records signed before a standing change are stale, so
                // the member gets a fresh membership; its old grants stay
                // dead, and it is granted again as needed.
                let (old, _) = pool
                    .memberships
                    .iter()
                    .find(|(m, _)| m.member == member)
                    .cloned()
                    .ok_or(PoolError::NotMember)?;
                let fresh = authority.admit(member, &old.display_name, old.roles, now)?;
                pool.accept_membership(&fresh, now)?;
            }
            Ok(pool.version())
        })
    }

    /// The pool this device is in, if any.
    pub fn pool_show(&self, keys: &std::path::Path) -> Result<Option<PoolView>, PoolError> {
        let pool = self.peer_logs.store().read(load)?;
        let Some(mut pool) = pool else {
            return Ok(None);
        };
        apply_mark(keys, &mut pool, unix_ms())?;
        let authority = load_key(&key_path(keys, &pool.network))?;
        // A clock that went back reports every grant as ended.
        let now = {
            let mut clock = pool.clock;
            clock.now(unix_ms())
        }
        .unwrap_or(i64::MAX);
        let policy = pool.policy.as_ref().map(|(p, _)| p);
        let members = pool
            .memberships
            .iter()
            .map(|(m, _)| MemberView {
                member: PublicKey::from_bytes(&m.member)
                    .map_or_else(|_| hex(&m.member), |k| k.to_string()),
                display_name: m.display_name.clone(),
                roles: m.roles,
                status: policy
                    .and_then(|p| p.standing.iter().find(|s| s.member == m.member))
                    .map(|s| s.status),
                grants: pool
                    .grants
                    .iter()
                    .filter(|(g, _)| g.subject == m.member)
                    .map(|(g, _)| GrantView {
                        capability: g.capability.clone(),
                        side: g.scope.side,
                        workload: g.scope.workload.clone(),
                        expires_ms: g.expires_ms,
                        ended: pool.valid(g, now).err(),
                    })
                    .collect(),
            })
            .collect();
        Ok(Some(PoolView {
            network: pool.network.to_string(),
            authority: authority.is_some_and(|k| k.public() == pool.network),
            policy_version: pool.version(),
            workload_classes: policy
                .map(|p| p.workload_classes.clone())
                .unwrap_or_default(),
            members,
        }))
    }
}

// The authority's offline backup (docs/relay-workshop-pool.md, The
// authority key): its key and every record it signed, sealed with a key
// stretched from a passphrase. Losing the key and this backup means a new
// network; the backup never goes into Relay's own backups.

const BACKUP_FORMAT: &str = "relay/pool/backup/1";
/// The shortest passphrase a backup takes.
pub const MIN_PASSPHRASE_CHARS: usize = 12;
/// Argon2id's cost: 64 MiB, three passes, one lane (OWASP's minimum is
/// 19 MiB and two passes; this is comfortably above it on a laptop).
const BACKUP_MEMORY_KIB: u32 = 64 * 1024;
const BACKUP_PASSES: u32 = 3;

#[derive(Serialize, Deserialize)]
struct Backup {
    format: String,
    memory_kib: u32,
    passes: u32,
    #[serde(with = "serde_bytes")]
    salt: Vec<u8>,
    #[serde(with = "serde_bytes")]
    nonce: Vec<u8>,
    #[serde(with = "serde_bytes")]
    sealed: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct BackupContents {
    #[serde(with = "serde_bytes")]
    key: Vec<u8>,
    records: Vec<Signed>,
}

fn stretch(
    passphrase: &str,
    salt: &[u8],
    memory_kib: u32,
    passes: u32,
) -> Result<[u8; 32], PoolError> {
    // A backup can't ask for more than this device would ever spend.
    if memory_kib > 4 * BACKUP_MEMORY_KIB || passes > 4 * BACKUP_PASSES {
        return Err(PoolError::Malformed);
    }
    let params =
        argon2::Params::new(memory_kib, passes, 1, Some(32)).map_err(|_| PoolError::Malformed)?;
    let mut out = [0u8; 32];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), salt, &mut out)
        .map_err(|_| PoolError::Malformed)?;
    Ok(out)
}

/// What the cipher authenticates beside the sealed bytes: everything
/// else in the file, so changing a cost or the salt is detected too.
fn backup_aad(b: &Backup) -> Vec<u8> {
    cbor(&(
        &b.format,
        b.memory_kib,
        b.passes,
        serde_bytes::Bytes::new(&b.salt),
    ))
}

/// Seals `key` and `records` with `passphrase`.
pub fn seal_backup(
    key: &SecretKey,
    records: Vec<Signed>,
    passphrase: &str,
) -> Result<Vec<u8>, PoolError> {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    if passphrase.chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(PoolError::WeakPassphrase {
            min: MIN_PASSPHRASE_CHARS as u32,
        });
    }
    let random = crate::hex::random();
    let mut backup = Backup {
        format: BACKUP_FORMAT.into(),
        memory_kib: BACKUP_MEMORY_KIB,
        passes: BACKUP_PASSES,
        salt: random[..16].to_vec(),
        nonce: random[16..28].to_vec(),
        sealed: Vec::new(),
    };
    let stretched = stretch(passphrase, &backup.salt, backup.memory_kib, backup.passes)?;
    let cipher = chacha20poly1305::ChaCha20Poly1305::new(&stretched.into());
    let nonce: [u8; 12] = backup.nonce.clone().try_into().expect("12 bytes");
    let contents = cbor(&BackupContents {
        key: key.to_bytes().to_vec(),
        records,
    });
    let aad = backup_aad(&backup);
    backup.sealed = cipher
        .encrypt(
            &nonce.into(),
            Payload {
                msg: &contents,
                aad: &aad,
            },
        )
        .map_err(|_| PoolError::Malformed)?;
    Ok(cbor(&backup))
}

/// Opens a backup: the key, and the records it signed.
pub fn open_backup(bytes: &[u8], passphrase: &str) -> Result<(SecretKey, Vec<Signed>), PoolError> {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    let backup: Backup = ciborium::from_reader(bytes).map_err(|_| PoolError::Malformed)?;
    if backup.format != BACKUP_FORMAT || backup.salt.len() != 16 {
        return Err(PoolError::Malformed);
    }
    let nonce: [u8; 12] = backup
        .nonce
        .clone()
        .try_into()
        .map_err(|_| PoolError::Malformed)?;
    let stretched = stretch(passphrase, &backup.salt, backup.memory_kib, backup.passes)?;
    let cipher = chacha20poly1305::ChaCha20Poly1305::new(&stretched.into());
    let aad = backup_aad(&backup);
    let contents = cipher
        .decrypt(
            &nonce.into(),
            Payload {
                msg: &backup.sealed,
                aad: &aad,
            },
        )
        .map_err(|_| PoolError::BadPassphrase)?;
    let contents: BackupContents =
        ciborium::from_reader(&contents[..]).map_err(|_| PoolError::Malformed)?;
    let key: [u8; 32] = contents.key.try_into().map_err(|_| PoolError::Malformed)?;
    Ok((SecretKey::from_bytes(&key), contents.records))
}

impl crate::RelayCore {
    /// The authority's backup: its key and every record it holds, sealed
    /// with `passphrase`.
    pub fn pool_backup(
        &self,
        keys: &std::path::Path,
        passphrase: &str,
    ) -> Result<Vec<u8>, PoolError> {
        let (pool, authority) = self
            .peer_logs
            .store()
            .read(|c| self.pool_authority(c, keys))?;
        let mut records: Vec<Signed> = pool.policy.iter().map(|(_, s)| s.clone()).collect();
        records.extend(pool.memberships.iter().map(|(_, s)| s.clone()));
        records.extend(pool.grants.iter().map(|(_, s)| s.clone()));
        seal_backup(authority.secret(), records, passphrase)
    }

    /// Makes this device the authority again from a backup: on a new
    /// device, or on the authority's own device after its key was lost.
    /// A device in another pool refuses it. Returns the network id.
    pub fn pool_restore(
        &self,
        keys: &std::path::Path,
        backup: &[u8],
        passphrase: &str,
    ) -> Result<String, PoolError> {
        let (key, records) = open_backup(backup, passphrase)?;
        let network = key.public();
        let now = unix_ms();
        let path = key_path(keys, &network);
        if load_key(&path)?.is_some() {
            return Err(PoolError::AlreadyInPool);
        }
        // As in create: the key first, removed again if the records fail.
        save_key(&path, &key)?;
        let restored = self.pool_write(|c| {
            pin(c, &network)?;
            let mut pool = load(c)?.unwrap_or_else(|| Pool::pinned(network));
            // The newest policy first, then what was signed under it; a
            // record that no longer passes is left out, as on any load.
            let mut policies: Vec<&Signed> =
                records.iter().filter(|s| s.kind == Kind::Policy).collect();
            policies.sort_by_key(|s| open::<Policy>(&network, s).map_or(0, |p| p.version));
            for s in policies {
                match pool.accept_policy(s, now) {
                    // This device already holds a newer one.
                    Err(PoolError::OlderPolicy { .. }) => {}
                    other => {
                        other?;
                    }
                }
            }
            // A policy newer than the backup's, kept beside the key on
            // this device, wins: a backup can't bring back a revoked
            // member either.
            apply_mark(keys, &mut pool, now)?;
            if pool.policy.is_none() {
                return Err(PoolError::Malformed);
            }
            for s in records.iter().filter(|s| s.kind == Kind::Membership) {
                let _ = pool.accept_membership(s, now);
            }
            for s in records.iter().filter(|s| s.kind == Kind::Grant) {
                let _ = pool.accept_grant(s, now);
            }
            save(c, &pool)?;
            Ok(pool)
        });
        let pool = match restored {
            Ok(pool) => pool,
            Err(err) => {
                let _ = std::fs::remove_file(&path);
                return Err(err);
            }
        };
        save_mark(keys, &pool)?;
        Ok(network.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    const NOW: i64 = 1_800_000_000_000;
    const DAY: i64 = 24 * 60 * 60 * 1000;

    fn device(n: u8) -> [u8; 32] {
        *SecretKey::from_bytes(&[n; 32]).public().as_bytes()
    }

    fn scope(side: Side) -> Scope {
        Scope {
            side,
            workload: "files".into(),
            max_input_bytes: None,
            max_seconds: None,
            resources: Vec::new(),
        }
    }

    const BOTH: Roles = Roles {
        request: true,
        donate: true,
    };

    /// An authority, and a member device holding its policy, a membership
    /// and a request grant for `subject`.
    fn network(subject: [u8; 32]) -> (Authority, Pool) {
        let (authority, policy) = Authority::create(NOW);
        let mut pool = Pool::pinned(authority.network());
        pool.accept_policy(&policy, NOW).unwrap();
        pool.accept_membership(&authority.admit(subject, "Phone", BOTH, NOW).unwrap(), NOW)
            .unwrap();
        pool.accept_grant(
            &authority
                .grant(subject, "file.inspect", scope(Side::Request), NOW)
                .unwrap(),
            NOW,
        )
        .unwrap();
        (authority, pool)
    }

    #[test]
    fn a_signed_record_round_trips_and_only_the_authority_signs() {
        let (authority, policy) = Authority::create(NOW);
        let back: Policy = open(
            &authority.network(),
            &Signed::decode(&policy.encode()).unwrap(),
        )
        .unwrap();
        assert_eq!(back, authority.policy);
        // Another key's record, even naming this network.
        let (other, _) = Authority::create(NOW);
        let mut forged = authority.policy.clone();
        forged.version = 9;
        let forged = sign(other.secret(), &forged);
        assert_eq!(
            open::<Policy>(&authority.network(), &forged),
            Err(PoolError::BadSignature)
        );
        // The other network's own record, signed properly, is the wrong network.
        assert_eq!(
            open::<Policy>(&authority.network(), &other.signed_policy()),
            Err(PoolError::BadSignature)
        );
        // A flipped byte.
        let mut flipped = policy.clone();
        let last = flipped.body.len() - 1;
        flipped.body[last] ^= 1;
        assert_eq!(
            open::<Policy>(&authority.network(), &flipped),
            Err(PoolError::BadSignature)
        );
        // One kind can't pass for another.
        let grant = authority
            .grant(device(1), "file.inspect", scope(Side::Request), NOW)
            .unwrap();
        let mut relabelled = grant.clone();
        relabelled.kind = Kind::Membership;
        assert_eq!(
            open::<Membership>(&authority.network(), &relabelled),
            Err(PoolError::BadSignature)
        );
        assert_eq!(
            open::<Membership>(&authority.network(), &grant),
            Err(PoolError::WrongKind)
        );
    }

    #[test]
    fn being_a_member_with_a_grant_is_what_authorises() {
        let phone = device(1);
        let (authority, mut pool) = network(phone);
        let g = pool
            .authorised(&phone, "file.inspect", Side::Request, Some("files"), NOW)
            .unwrap();
        assert_eq!(g.subject, phone);
        assert_eq!(g.scope.max_seconds, Some(300), "the class's limit");
        // No donate grant, another capability, another workload, a stranger.
        assert!(matches!(
            pool.authorised(&phone, "file.inspect", Side::Donate, None, NOW),
            Err(PoolError::NotGranted { .. })
        ));
        assert!(matches!(
            pool.authorised(&phone, "ai.inference", Side::Request, None, NOW),
            Err(PoolError::NotGranted { .. })
        ));
        assert!(matches!(
            pool.authorised(&phone, "file.inspect", Side::Request, Some("gpu"), NOW),
            Err(PoolError::NotGranted { .. })
        ));
        assert_eq!(
            pool.authorised(&device(9), "file.inspect", Side::Request, None, NOW),
            Err(PoolError::NotMember)
        );
        // A grant alone, without a membership, authorises nothing.
        let laptop = device(2);
        pool.accept_grant(
            &authority
                .grant(laptop, "file.inspect", scope(Side::Donate), NOW)
                .unwrap(),
            NOW,
        )
        .unwrap();
        assert_eq!(
            pool.authorised(&laptop, "file.inspect", Side::Donate, None, NOW),
            Err(PoolError::NotMember)
        );
        // A role the membership doesn't give.
        pool.accept_membership(
            &authority
                .admit(
                    laptop,
                    "Laptop",
                    Roles {
                        request: true,
                        donate: false,
                    },
                    NOW,
                )
                .unwrap(),
            NOW,
        )
        .unwrap();
        assert_eq!(
            pool.authorised(&laptop, "file.inspect", Side::Donate, None, NOW),
            Err(PoolError::NoRole)
        );
    }

    #[test]
    fn grants_last_seven_days_and_membership_lives_by_them() {
        let phone = device(1);
        let (authority, mut pool) = network(phone);
        assert!(pool.active(&phone, NOW + 6 * DAY));
        assert_eq!(
            pool.authorised(&phone, "file.inspect", Side::Request, None, NOW + 7 * DAY),
            Err(PoolError::Expired)
        );
        assert!(!pool.active(&phone, NOW + 7 * DAY), "no grant, not active");
        // Renewed: active again.
        let later = NOW + 7 * DAY;
        pool.accept_grant(
            &authority
                .grant(phone, "file.inspect", scope(Side::Request), later)
                .unwrap(),
            later,
        )
        .unwrap();
        assert!(pool.active(&phone, later + DAY));
        // An expired grant isn't taken at all.
        let old = authority
            .grant(phone, "file.inspect", scope(Side::Request), NOW)
            .unwrap();
        assert_eq!(
            pool.accept_grant(&old, NOW + 8 * DAY),
            Err(PoolError::Expired)
        );
    }

    #[test]
    fn revoking_and_suspending_are_policy_versions() {
        let phone = device(1);
        let (mut authority, mut pool) = network(phone);
        let v2 = authority
            .set_standing(phone, Status::Suspended, NOW + 1)
            .unwrap();
        assert!(pool.accept_policy(&v2, NOW + 1).unwrap());
        assert_eq!(
            pool.authorised(&phone, "file.inspect", Side::Request, None, NOW + 2),
            Err(PoolError::Suspended)
        );
        // A suspended member gets nothing new from the authority.
        assert_eq!(
            authority
                .grant(phone, "file.inspect", scope(Side::Request), NOW + 2)
                .err(),
            Some(PoolError::Suspended)
        );
        // Reinstated: grants signed before count no longer; new ones do.
        let v3 = authority
            .set_standing(phone, Status::Reinstated, NOW + 3)
            .unwrap();
        pool.accept_policy(&v3, NOW + 3).unwrap();
        assert_eq!(
            pool.authorised(&phone, "file.inspect", Side::Request, None, NOW + 4),
            Err(PoolError::StalePolicy {
                signed: 1,
                since: 3
            })
        );
        pool.accept_membership(
            &authority.admit(phone, "Phone", BOTH, NOW + 4).unwrap(),
            NOW + 4,
        )
        .unwrap();
        pool.accept_grant(
            &authority
                .grant(phone, "file.inspect", scope(Side::Request), NOW + 4)
                .unwrap(),
            NOW + 4,
        )
        .unwrap();
        assert!(pool
            .authorised(&phone, "file.inspect", Side::Request, None, NOW + 5)
            .is_ok());
        // Revoked for good: refused, and the authority can't undo it.
        let v4 = authority
            .set_standing(phone, Status::Revoked, NOW + 6)
            .unwrap();
        pool.accept_policy(&v4, NOW + 6).unwrap();
        assert_eq!(
            pool.authorised(&phone, "file.inspect", Side::Request, None, NOW + 7),
            Err(PoolError::Revoked)
        );
        assert_eq!(
            authority
                .set_standing(phone, Status::Reinstated, NOW + 8)
                .err(),
            Some(PoolError::Revoked)
        );
        assert!(authority.admit(phone, "Phone", BOTH, NOW + 8).is_err());
        // An older policy can't undo the revocation.
        assert_eq!(
            pool.accept_policy(&v3, NOW + 9),
            Err(PoolError::OlderPolicy { held: 4 })
        );
        assert_eq!(
            pool.accept_policy(&v4, NOW + 9),
            Ok(false),
            "the same again"
        );
    }

    #[test]
    fn a_clock_moved_back_fails_closed() {
        let phone = device(1);
        let (_, mut pool) = network(phone);
        // Seen at day 6: fine.
        assert!(pool
            .authorised(&phone, "file.inspect", Side::Request, None, NOW + 6 * DAY)
            .is_ok());
        // At day 8 the grant has expired.
        assert_eq!(
            pool.authorised(&phone, "file.inspect", Side::Request, None, NOW + 8 * DAY),
            Err(PoolError::Expired)
        );
        // The clock is put back to day 1: still not valid, and nothing
        // time-dependent is accepted.
        assert_eq!(
            pool.authorised(&phone, "file.inspect", Side::Request, None, NOW + DAY),
            Err(PoolError::ClockRolledBack)
        );
        assert!(!pool.active(&phone, NOW + DAY));
        // A little skew is tolerated.
        assert!(pool.clock.now(NOW + 8 * DAY - CLOCK_SLACK_MS + 1).is_ok());
    }

    #[test]
    fn a_record_from_the_future_is_refused() {
        let phone = device(1);
        let (authority, mut pool) = network(phone);
        let ahead = authority
            .grant(phone, "file.inspect", scope(Side::Request), NOW + DAY)
            .unwrap();
        assert_eq!(
            pool.accept_grant(&ahead, NOW),
            Err(PoolError::FromTheFuture)
        );
        // Within the slack it is taken, and moves the trusted time on.
        let near = authority
            .grant(phone, "file.inspect", scope(Side::Request), NOW + 60_000)
            .unwrap();
        pool.accept_grant(&near, NOW).unwrap();
        assert_eq!(pool.clock.latest_ms, NOW + 60_000);
    }

    #[test]
    fn grants_name_a_capability_and_an_approved_workload() {
        let (authority, _) = Authority::create(NOW);
        assert_eq!(
            authority
                .grant(device(1), "../shell", scope(Side::Request), NOW)
                .err(),
            Some(PoolError::BadCapability("../shell".into()))
        );
        let mut gpu = scope(Side::Donate);
        gpu.workload = "gpu".into();
        assert_eq!(
            authority.grant(device(1), "ai.inference", gpu, NOW).err(),
            Some(PoolError::UnknownWorkload("gpu".into()))
        );
        // Asking for more than the class allows gets the class's limit.
        let mut big = scope(Side::Request);
        big.max_seconds = Some(10_000);
        big.max_input_bytes = Some(10);
        let g: Grant = open(
            &authority.network(),
            &authority
                .grant(device(1), "file.inspect", big, NOW)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(g.scope.max_seconds, Some(300));
        assert_eq!(g.scope.max_input_bytes, Some(10));
        assert_eq!(g.expires_ms - g.issued_ms, GRANT_LIFETIME_MS);
    }

    #[test]
    fn the_pool_is_saved_and_checked_again_on_load() {
        let store = Store::in_memory();
        let phone = device(1);
        let (mut authority, mut pool) = network(phone);
        pool.clock.now(NOW + DAY).unwrap();
        store
            .write(|c| {
                pin(c, &pool.network).map_err(|e| RelayError::Storage {
                    reason: e.to_string(),
                })?;
                save(c, &pool).map_err(|e| RelayError::Storage {
                    reason: e.to_string(),
                })
            })
            .unwrap();
        let mut back = store.read(load).unwrap().unwrap();
        assert_eq!(back.clock.latest_ms, NOW + DAY, "the trusted time survives");
        assert_eq!(back.version(), 1);
        assert!(back
            .authorised(&phone, "file.inspect", Side::Request, None, NOW + DAY)
            .is_ok());
        // Another network can't be pinned over it.
        let (other, _) = Authority::create(NOW);
        assert_eq!(
            store.read(|c| pin(c, &other.network())),
            Err(PoolError::WrongNetwork)
        );
        // A newer policy saved replaces the old one on load.
        let v2 = authority
            .set_standing(phone, Status::Revoked, NOW + DAY)
            .unwrap();
        back.accept_policy(&v2, NOW + DAY).unwrap();
        store
            .write(|c| {
                save(c, &back).map_err(|e| RelayError::Storage {
                    reason: e.to_string(),
                })
            })
            .unwrap();
        let mut again = store.read(load).unwrap().unwrap();
        assert_eq!(again.version(), 2);
        assert_eq!(
            again.authorised(&phone, "file.inspect", Side::Request, None, NOW + DAY),
            Err(PoolError::Revoked)
        );
    }

    #[test]
    fn a_lost_or_unreadable_clock_fails_closed() {
        fn put(store: &Store, pool: &Pool) {
            store
                .write(|c| {
                    pin(c, &pool.network)
                        .and_then(|()| save(c, pool))
                        .map_err(|e| RelayError::Storage {
                            reason: e.to_string(),
                        })
                })
                .unwrap();
        }
        let (_, pool) = network(device(1));
        let store = Store::in_memory();
        put(&store, &pool);
        assert!(store.read(load).unwrap().is_some());
        for damage in [
            "DELETE FROM meta WHERE key = 'pool_clock_ms'",
            "UPDATE meta SET value = 'yesterday' WHERE key = 'pool_clock_ms'",
        ] {
            store
                .write(|c| {
                    c.execute_batch(damage).unwrap();
                    Ok(())
                })
                .unwrap();
            assert_eq!(
                store.read(load).err(),
                Some(PoolError::ClockStateLost),
                "{damage}"
            );
            put(&store, &pool);
        }
    }

    #[test]
    fn the_authority_key_is_its_own_file_readable_only_by_its_user() {
        let dir = tempfile::tempdir().unwrap();
        let (authority, _) = Authority::create(NOW);
        let path = key_path(&dir.path().join("keys"), &authority.network());
        assert!(load_key(&path).unwrap().is_none());
        save_key(&path, authority.secret()).unwrap();
        assert_eq!(
            load_key(&path).unwrap().map(|k| k.public()),
            Some(authority.network())
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Never replaced.
        let (other, _) = Authority::create(NOW);
        assert!(save_key(&path, other.secret()).is_err());
        assert_eq!(
            load_key(&path).unwrap().map(|k| k.public()),
            Some(authority.network())
        );
        // Restoring checks the policy is this key's.
        assert_eq!(
            Authority::restore(other.secret().clone(), authority.policy.clone()).err(),
            Some(PoolError::WrongNetwork)
        );
    }
}
