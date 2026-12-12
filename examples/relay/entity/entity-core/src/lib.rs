//! Research core of Relay's entity runtime: the companion that lives in the
//! Chat demo, listens, talks, observes, remembers, acts and thinks
//! (`examples/relay/docs/entity-runtime.md`).
//!
//! Nothing in the app links this crate yet. It holds the parts of the design
//! that are rules rather than plumbing, so they can be argued about and
//! tested on Linux before any screen changes:
//!
//! - [`authority`]: what the entity may do. Grants come only from the person;
//!   a delegated grant can only narrow. Capabilities can grow, authority
//!   never grows without permission.
//! - [`tools`]: tool contracts (one shape for native tools, JavaScript, WASM,
//!   Python, workflows and remote tools), the registry, and the check every
//!   call passes before anything runs. The model proposes; the runtime
//!   executes.
//! - [`bridge`]: the message protocol between a web workspace (a `WKWebView`
//!   with a `WKScriptMessageHandlerWithReply`) and the harness. A workspace
//!   is a page with a narrowed tool list, never a bridge to the phone.
//! - [`listening`]: the listening loop as a pure state machine: modes, when
//!   to answer, when to take the floor, barge-in, held remarks.
//! - [`models`]: choosing a model by what it can do (availability, tool
//!   calls, context, where it runs), not only by whether it is listed.
//! - [`activity`]: where a piece of work may run given what iOS allows now
//!   (foreground, a recording session, a continued-processing task the person
//!   started, opportunistic background time, or the laptop).
//!
//! - [`contract`]: the contracts shared with the laptop (tool, activity,
//!   memory, capability, eval; 1060 repo `experiments/contracts/`): the
//!   rules a schema can't say, checked against the shared fixtures by
//!   `tests/contracts.rs`.
//!
//! Every input carries its time, so every rule is testable without a clock.

pub mod activity;
pub mod authority;
pub mod bridge;
pub mod contract;
pub mod listening;
pub mod models;
pub mod tools;
