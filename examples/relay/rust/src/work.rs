//! `relay/work/1`: Workshop's live protocol (W1, docs/relay-workshop.md,
//! "Delivery"). In W1 it does one thing: a device asks another which
//! Workshop capabilities it may use there, and gets the **catalog**.
//!
//! - **Who.** Only a trusted device, one of the person's own, granted at
//!   least one capability the other device offers. Any other is refused at
//!   the connection (403) before a byte is read, so it can't tell that the
//!   device offers work at all (N5 rules 4 and 5).
//! - **What.** The catalog lists only the capabilities this asker may use,
//!   each with how its tasks are approved, and the device's own claims
//!   about its hardware and how busy it is.
//! - **For how long.** A catalog is a lease (`fresh_for_s`): once it runs
//!   out the asker shows it as stale and asks again before relying on it.
//!   Nothing is assumed available because it was once advertised.
//! - Messages are CBOR, pinned by golden fixtures below; an unknown one is
//!   refused, never guessed at.
//!
//! Tasks don't travel here: they go through the outbox (W2).

use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::protocol::{AcceptError, ProtocolHandler};
use iroh::EndpointAddr;
use serde::{Deserialize, Serialize};

use crate::code::{connection, get_within, put, STEP};
use crate::device::{clean_label, DeviceInbound};
use crate::model::RelayError;
use crate::node::Node;
use crate::workshop::{valid_name, Descriptor};

pub(crate) const WORK_ALPN: &[u8] = b"forge-relay/work/1";
/// The protocol's version inside `relay/work/1`.
const VERSION: u16 = 1;
/// The close code for a device that may use no work here.
const NOT_ALLOWED: u32 = 403;
/// How long a catalog holds.
pub(crate) const LEASE_SECONDS: u32 = 60;
/// The longest lease an asker believes, whatever the other device says.
const MOST_LEASE_SECONDS: u32 = 600;
/// The most capabilities read from one catalog.
const MOST_ENTRIES: usize = 32;

/// Everything said on `relay/work/1`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) enum WorkMsg {
    /// First from each side.
    Hello {
        version: u16,
        name: String,
    },
    /// "What may I use here?"
    CatalogAsk,
    Catalog(Catalog),
    /// Won't answer, and why, in words for the asker.
    Refused {
        reason: String,
    },
}

impl WorkMsg {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        ciborium::into_writer(self, &mut out).expect("CBOR into a Vec");
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, RelayError> {
        ciborium::from_reader(bytes).map_err(|e| connection(format!("bad message: {e}")))
    }
}

/// What one device offers another: only what the asker may use.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Catalog {
    pub entries: Vec<CatalogEntry>,
    pub hardware: Hardware,
    pub load: Load,
    /// How long this holds, in seconds.
    pub fresh_for_s: u32,
}

/// One capability, and how the asker's tasks for it are approved.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CatalogEntry {
    pub descriptor: Descriptor,
    pub approval: Approval,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Approval {
    /// Each task waits until the other device's person approves it.
    EachTask,
    /// Tasks run once accepted.
    Automatic,
}

/// What the device says it has: its own claim, never checked.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Hardware {
    pub os: String,
    pub arch: String,
    pub cpus: u32,
    pub memory_mb: Option<u64>,
}

impl Hardware {
    /// This machine, as well as it can tell.
    pub fn here() -> Self {
        Self {
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            cpus: std::thread::available_parallelism()
                .map(|n| n.get() as u32)
                .unwrap_or(1),
            memory_mb: memory_mb(),
        }
    }
}

/// Total memory from `/proc/meminfo`, on Linux.
fn memory_mb() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = info.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024)
}

/// How willing the device is to take work now.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Load {
    Ready,
    Busy { queued: u32 },
    Paused,
}

/// The listening side of `relay/work/1`.
#[derive(Clone)]
pub(crate) struct WorkHandler {
    pub host: std::sync::Arc<dyn DeviceInbound>,
}

impl std::fmt::Debug for WorkHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WorkHandler")
    }
}

impl ProtocolHandler for WorkHandler {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let them = conn.remote_id().to_string();
        if self.catalog_for(&them).await.is_none() {
            log::info!("work: refused a device that may use no work here");
            conn.close(NOT_ALLOWED.into(), b"not allowed");
            return Ok(());
        }
        if let Err(err) = self.answer(&conn, &them).await {
            log::info!("work: a connection ended: {err}");
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), conn.closed()).await;
        conn.close(0u32.into(), b"bye");
        Ok(())
    }
}

impl WorkHandler {
    /// The catalog for `asker` now, or `None` when it may use nothing.
    async fn catalog_for(&self, asker: &str) -> Option<Catalog> {
        let host = std::sync::Arc::clone(&self.host);
        let asker = asker.to_string();
        tokio::task::spawn_blocking(move || {
            let entries = host.work_offers(&asker);
            (!entries.is_empty()).then(|| Catalog {
                entries,
                hardware: Hardware::here(),
                load: Load::Ready,
                fresh_for_s: LEASE_SECONDS,
            })
        })
        .await
        .ok()
        .flatten()
    }

    async fn answer(&self, conn: &Connection, them: &str) -> Result<(), RelayError> {
        let (mut send, mut recv) = conn.accept_bi().await.map_err(connection)?;
        match hear(&mut recv, STEP).await? {
            WorkMsg::Hello { version, .. } if version == VERSION => {}
            WorkMsg::Hello { .. } => {
                let reason = "This version of Relay speaks another version of Workshop".into();
                say(&mut send, &WorkMsg::Refused { reason }).await?;
                send.finish().ok();
                return Ok(());
            }
            _ => return Err(connection("no hello")),
        }
        let name = self.host.my_name();
        say(
            &mut send,
            &WorkMsg::Hello {
                version: VERSION,
                name,
            },
        )
        .await?;
        let answer = match hear(&mut recv, STEP).await? {
            // Asked again now: the grant may have gone since the
            // connection opened.
            WorkMsg::CatalogAsk => match self.catalog_for(them).await {
                Some(catalog) => WorkMsg::Catalog(catalog),
                None => WorkMsg::Refused {
                    reason: "This device offers you no work".into(),
                },
            },
            _ => WorkMsg::Refused {
                reason: "This device doesn't know that request".into(),
            },
        };
        say(&mut send, &answer).await?;
        send.finish().ok();
        Ok(())
    }
}

async fn say(send: &mut SendStream, msg: &WorkMsg) -> Result<(), RelayError> {
    put(send, &msg.encode()).await
}

async fn hear(recv: &mut RecvStream, within: Duration) -> Result<WorkMsg, RelayError> {
    WorkMsg::decode(&get_within(recv, within).await?)
}

/// Asks a trusted device at `to` what work this device may use there.
pub(crate) async fn ask_catalog(
    node: &Node,
    to: EndpointAddr,
    my_name: String,
) -> Result<Catalog, RelayError> {
    let conn = tokio::time::timeout(STEP, node.endpoint.connect(to, WORK_ALPN))
        .await
        .map_err(|_| RelayError::Unreachable {
            reason: "the other device didn't answer".into(),
        })?
        .map_err(|e| RelayError::Unreachable {
            reason: e.to_string(),
        })?;
    let result = async {
        let (mut send, mut recv) = conn.open_bi().await.map_err(connection)?;
        say(
            &mut send,
            &WorkMsg::Hello {
                version: VERSION,
                name: my_name,
            },
        )
        .await?;
        match hear(&mut recv, STEP).await? {
            WorkMsg::Hello { .. } => {}
            WorkMsg::Refused { reason } => return Err(RelayError::Declined { reason }),
            _ => return Err(connection("no hello")),
        }
        say(&mut send, &WorkMsg::CatalogAsk).await?;
        let answer = hear(&mut recv, STEP).await;
        send.finish().ok();
        match answer? {
            WorkMsg::Catalog(catalog) => Ok(cleaned(catalog)),
            WorkMsg::Refused { reason } => Err(RelayError::Declined { reason }),
            _ => Err(connection("unexpected answer")),
        }
    }
    .await;
    let result = match result {
        Err(RelayError::Connection { .. }) if refused(&conn) => Err(RelayError::Declined {
            reason: "It offers this device no work".into(),
        }),
        other => other,
    };
    conn.close(0u32.into(), b"bye");
    result
}

/// Whether the other device closed the connection as not allowed.
fn refused(conn: &Connection) -> bool {
    matches!(
        conn.close_reason(),
        Some(iroh::endpoint::ConnectionError::ApplicationClosed(ref c))
            if c.error_code == NOT_ALLOWED.into()
    )
}

/// Another device's catalog made safe to keep and show: at most
/// `MOST_ENTRIES` capabilities with names this build reads, each once;
/// short plain words; a lease no longer than `MOST_LEASE_SECONDS`.
fn cleaned(mut catalog: Catalog) -> Catalog {
    let mut seen = std::collections::HashSet::new();
    catalog
        .entries
        .retain(|e| valid_name(&e.descriptor.name) && seen.insert(e.descriptor.name.clone()));
    catalog.entries.truncate(MOST_ENTRIES);
    for e in &mut catalog.entries {
        let d = &mut e.descriptor;
        d.summary = plain(&d.summary, 120);
        d.outputs.describes = plain(&d.outputs.describes, 120);
        d.worker = plain(&d.worker, 80);
        d.params.truncate(16);
        for p in &mut d.params {
            p.name = clean_label(&p.name);
            if let crate::workshop::ParamKind::Choice(words) = &mut p.kind {
                words.truncate(32);
                for w in words.iter_mut() {
                    *w = clean_label(w);
                }
            }
        }
    }
    catalog.hardware.os = clean_label(&catalog.hardware.os);
    catalog.hardware.arch = clean_label(&catalog.hardware.arch);
    catalog.fresh_for_s = catalog.fresh_for_s.min(MOST_LEASE_SECONDS);
    catalog
}

/// Text from another device, without control or direction-changing
/// characters, at most `most` characters.
fn plain(text: &str, most: usize) -> String {
    text.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
        .take(most)
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The bytes on the wire, so two builds keep understanding each other.
    #[test]
    fn messages_keep_their_bytes() {
        assert_eq!(
            hex(&WorkMsg::Hello {
                version: 1,
                name: "Laptop".into()
            }
            .encode()),
            "a16548656c6c6fa26776657273696f6e01646e616d65664c6170746f70"
        );
        assert_eq!(hex(&WorkMsg::CatalogAsk.encode()), "6a436174616c6f6741736b");
        for msg in [
            WorkMsg::CatalogAsk,
            WorkMsg::Refused {
                reason: "no".into(),
            },
            WorkMsg::Catalog(Catalog {
                entries: vec![CatalogEntry {
                    descriptor: crate::workshop::find("file.inspect").unwrap(),
                    approval: Approval::EachTask,
                }],
                hardware: Hardware::here(),
                load: Load::Busy { queued: 2 },
                fresh_for_s: 60,
            }),
        ] {
            assert_eq!(WorkMsg::decode(&msg.encode()).unwrap(), msg);
        }
        assert!(WorkMsg::decode(&[0xff, 0x00]).is_err());
    }

    #[test]
    fn a_catalog_from_another_device_is_cleaned() {
        let good = crate::workshop::find("file.inspect").unwrap();
        let mut odd = good.clone();
        odd.name = "../shell".into();
        let mut noisy = good.clone();
        noisy.name = "media.transcode".into();
        noisy.summary = format!("Fast\u{202E}evil\n{}", "x".repeat(500));
        let catalog = cleaned(Catalog {
            entries: vec![
                CatalogEntry {
                    descriptor: good.clone(),
                    approval: Approval::Automatic,
                },
                CatalogEntry {
                    descriptor: good.clone(),
                    approval: Approval::EachTask,
                },
                CatalogEntry {
                    descriptor: odd,
                    approval: Approval::EachTask,
                },
                CatalogEntry {
                    descriptor: noisy,
                    approval: Approval::EachTask,
                },
            ],
            hardware: Hardware {
                os: "linux; rm -rf".into(),
                arch: "x86_64".into(),
                cpus: 8,
                memory_mb: Some(16_000),
            },
            load: Load::Ready,
            fresh_for_s: 86_400,
        });
        let names: Vec<_> = catalog
            .entries
            .iter()
            .map(|e| e.descriptor.name.as_str())
            .collect();
        assert_eq!(names, ["file.inspect", "media.transcode"]);
        assert_eq!(catalog.entries[0].approval, Approval::Automatic);
        let summary = &catalog.entries[1].descriptor.summary;
        assert!(summary.starts_with("Fastevil"));
        assert_eq!(summary.chars().count(), 120);
        assert_eq!(catalog.hardware.os, "linuxrm-rf");
        assert_eq!(catalog.fresh_for_s, MOST_LEASE_SECONDS);
    }
}
