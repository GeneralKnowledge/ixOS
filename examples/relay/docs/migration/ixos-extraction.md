# Moving Relay into its own repository

Status (2026-11-29): **preparing, ixOS untouched.** Reuben created
`GeneralKnowledge/relay` (public) and chose "prepare now, switch after
merges": the imported history and the "Stand alone" commit live on the
preview branch `claude/project-thread-9265a1` there. At the switch, the
filter runs again on ixOS main (with the Workshop stack merged), the
"Stand alone" commit is replayed on top, and that becomes `main`.
Requested 2026-11-29: Relay leaves `examples/relay` for a new
`GeneralKnowledge/relay` repository, and ixOS becomes one of its clients.

The rule for the whole move: **move, don't redesign.** Every file arrives
byte-for-byte; the only edits are the paths and dependency lines that a new
home forces. The layout Reuben proposed (`apps/relay-daemon`, `relay-cli`,
`relay-desktop`, `relay-iphone`; `crates/core`, `identity`, `network`,
...) is the destination. This move uses its names where something already
exists (`crates/core`, `apps/relay-iphone`) and creates nothing empty:
`relay-core` stays one crate until there is a reason to split it
([overview](../architecture/overview.md#the-code)).

## 1. What moves, what stays

Relay's code has no ixOS-specific parts. The framework has no Relay code in
it (only comments that name Relay as the app a fix came from). So the split
is by directory:

| Today in ixOS | In `GeneralKnowledge/relay` | Notes |
|---|---|---|
| `examples/relay/rust` | `crates/core` | The package keeps its name, `relay-core`; it keeps the `relay` and `relay-mailbox` binaries (features `cli`, `server`) |
| `examples/relay/messaging` | `crates/messaging` | chat-core, chat-server, chat-cli; stays its own Cargo workspace, so `relay-core`'s `../messaging/chat-core` path still works |
| `examples/relay/{Package.swift, Sources, Tests, Generated, Xcode, forge.toml, Info.plist, App.entitlements, xtool.yml, uitests, requirements.toml, ACCEPTANCE.md, README.md}` | `apps/relay-iphone` | The SwiftUI app |
| `examples/relay-android` | `apps/relay-android` | Relay on Android (and open PR #435) |
| `examples/relay/docs` | `docs/` | The new `architecture/`, `security/`, `migration/` pages and `roadmap.md` (drafted in this PR) keep their folders; the 30 older pages stay flat, indexed by a `docs/README.md`, and move into folders when next touched |
| `examples/relay/docs/repository-README.md` | `README.md` | The repository's front page, drafted in this PR |
| `examples/relay/deploy` | `deploy/` | `relay-mailbox.service` |
| `examples/relay/spike` | `research/stage0-spike` | The M0 iroh spike, its own workspace |
| `verification/relay` | `verification/` | The Lean model of a code session |
| `docs/design/RELAY_DESIGN_SPEC.md` | `docs/design/RELAY_DESIGN_SPEC.md` | Relay-only design page |
| Relay jobs in `.github/workflows/rust.yml`, `android.yml` (`relay-emulator`), `lean.yml` (`relay`) | `.github/workflows/` | Copied, then removed from ixOS |

Not created yet (Reuben's layout, later): `apps/relay-daemon` and
`apps/relay-cli` (today both are the `relay` binary of `relay-core`:
`relay listen` is the daemon), `apps/relay-desktop`, the subsystem crates,
`protocols/`, `tests/`, and a root Cargo workspace (see the lockfile note
in step 3).

**Stays in ixOS:**

- The framework Relay is built on, unchanged: `forge-app`, `forge-runtime`
  (logging, `block_on`, `app_shell!`), `forge-storage` (SQLite, hashing,
  atomic writes), `forge-net`, `forge-services` (`ai`, `http`, notify,
  native services) and the Swift package `forgekit` (ForgeKit, ForgeApp,
  ForgeAppKit, ForgeUI). Relay consumes them; it never owned them.
- The `forge` CLI. Relay's builds keep using it, with `FORGE_WORKSPACE`
  pointing at an ixOS checkout, as forge-lab already does.
- Device Lab, including its Apps screen entry for Relay
  (`examples/device-lab/Sources/AppHost/AppsView.swift`), which keeps
  hosting Relay.
- The capability ledger. Records whose evidence came from Relay
  (peer-to-peer transfer, Bonjour, device identity, ...) stay true; their
  links change to the relay repository.

## 2. How history is kept

`git filter-repo` on a fresh full clone of ixOS keeps every commit that
touched Relay, including where it came from: Chat (`examples/chat`,
`examples/chat-core`, `-server`, `-cli`, `scripts/mock-chat-server`) and the
four plan pages that started in `docs/`. Each current path is renamed to its
new home in every commit, so `git log --follow` and `git blame` run back to
the first Chat commit (2026-11-04) and Relay's first (2026-11-14).

**Dry run, done 2026-11-29 on ixOS main `c230eae7`, nothing pushed:**
582 commits, 21 MB pack, about one second to run. The resulting trees are
byte-identical to ixOS's (same git tree hashes for `rust`, `messaging`,
`docs`, `relay-android` and `verification/relay`). The Workshop stack
(#514's branch, 44 commits) and #435's branch (7 commits) rewritten in the
same run merge cleanly onto the new main.

The filter, for the record:

```bash
# paths kept (history of the current files and where they came from)
examples/relay/  examples/relay-android/  verification/relay/
examples/chat/  examples/chat-core/  examples/chat-server/  examples/chat-cli/
scripts/mock-chat-server/  docs/design/RELAY_DESIGN_SPEC.md
docs/relay-platform-plan.md  docs/relay-transfer-plan.md
docs/research/relay-rooms-protocols.md  docs/research/relay-stage0-spike.md

# renames, first match wins
examples/relay/docs/repository-README.md -> README.md
examples/relay/rust/        -> crates/core/
examples/relay/messaging/   -> crates/messaging/
examples/relay/spike/       -> research/stage0-spike/
examples/relay/docs/        -> docs/
examples/relay/deploy/      -> deploy/
examples/relay/             -> apps/relay-iphone/
examples/relay-android/     -> apps/relay-android/
verification/relay/         -> verification/
```

ixOS keeps its own history untouched: the move there is an ordinary
deletion commit, and the old PRs and discussions stay where they are,
linked from the relay repository's README.

## 3. How the new repository builds on its own

One commit after the imported history, "Stand alone", changes only how
Relay finds the framework:

- **Rust:** the `path = "../../../crates/forge-*"` lines become
  `git = "https://github.com/GeneralKnowledge/ixOS", rev = "<pin>"`, as
  forge-lab does and as `forge init` pins apps (`forge-release.toml`).
  `relay-android`'s `path = "../../relay/rust"` becomes the new relative
  path to `crates/core`.
- **Swift:** `.package(path: "../../forgekit")` becomes the ForgeKit
  release, `GeneralKnowledge/ForgeKit`. SwiftPM cannot depend on a
  subfolder of the ixOS repository, so this needs a ForgeKit release that
  has everything Relay uses: the last one, 0.7.0, is from 2026-11-21 and 31
  framework commits behind main. **Step 0 cuts ForgeKit 0.8.0** and sets
  `forge-release.toml`'s `ixos_rev`, and the relay repository pins exactly
  that pair.
- `apps/relay-iphone/forge.toml`: `[rust] path = "../../crates/core"`
  (relative paths outside the app are allowed).
- **Lockfiles kept.** `relay-core` and `messaging` keep their own Cargo
  workspaces and `Cargo.lock` files, so no third-party version moves (the
  `libc = 0.2.189` and `iroh-blobs = 0.104.1` holds for iOS stay exactly as
  they are). Switching the forge crates from path to git changes only their
  own lock entries; the commit is checked with a `cargo tree` diff showing
  no other change. One root workspace is a later, separate PR.
- New files: root `README.md` (product page, links to the old ixOS PRs),
  `AGENTS.md` (the Relay-relevant rules from ixOS's, plus "framework
  changes go to ixOS first, then bump the pin"), licence files (MIT OR
  Apache-2.0, as now), `rust-toolchain.toml` (1.91, iroh's minimum),
  CI workflows copied from ixOS's Relay jobs.

Paths the new home forces, found while making the preview build (each a
one-line edit; nothing else in `crates/` or `apps/` changes):

- `crates/messaging/chat-server/src/room.rs`: the word list's
  `include_str!` path (`../../../rust/src/` becomes `../../../core/src/`).
- `apps/relay-iphone/Xcode/Relay.xcodeproj`: the build phase's
  `REPO_ROOT` (ixOS's scripts) is `$FORGE_WORKSPACE` instead of three
  folders up. These scripts need an ixOS checkout, so every iPhone build
  needs `FORGE_WORKSPACE` as an environment variable, so that
  `Package.swift` and the build phase use the same ixOS checkout.
  `forge` and xtool take it from the shell. For an optional Xcode build
  it must be in Xcode's own environment, exported before Xcode starts
  (for example `FORGE_WORKSPACE=<ixOS checkout> open -a Xcode
  apps/relay-iphone/Xcode/Relay.xcodeproj` with Xcode not already running); a
  build setting alone isn't enough, because it doesn't reach
  `Package.swift`. Unset, the phase stops at once with "set
  FORGE_WORKSPACE to an ixOS checkout" rather than failing later.
- `apps/relay-iphone/Package.swift`: ForgeKit from `$FORGE_WORKSPACE/forgekit`
  when that is set, else the ForgeKit release. This fallback covers only
  the ForgeKit package, not the build phase's scripts.
- Markdown links into ixOS (57 of them) become GitHub links to ixOS
  `main`; links between moved files become their new relative paths.
  `scripts/check-doc-links.sh` runs in CI.

Bindings in `apps/relay-iphone/Generated` stay as they are;
`forge bindings generate` is run once against the pinned ixOS to prove they
match.

## 4. How ixOS consumes Relay

Device Lab needs Relay's files on disk: its `forge.toml` reads each hosted
app's `forge.toml` (`[host] apps`), its Rust library links `relay-core`,
and its Swift package imports `RelayApp`. So ixOS gets Relay as a **git
submodule at `examples/relay`**, pinned to a relay commit. That keeps every
consumer local and almost every path the same:

| Where | Change |
|---|---|
| `.gitmodules` | `examples/relay` -> `https://github.com/GeneralKnowledge/relay` |
| `examples/device-lab/rust/Cargo.toml` | `relay-core = { path = "../../relay/crates/core" }`, plus `[patch."https://github.com/GeneralKnowledge/ixOS"]` mapping each forge crate back to `../../../crates/...`, so Device Lab builds Relay against ixOS's own framework (one copy of each crate, no duplicate UniFFI symbols) |
| `examples/device-lab/Package.swift` | `.package(path: "../relay/apps/relay-iphone")`; Device Lab's own `../../forgekit` path wins over Relay's ForgeKit URL (both are the package `forgekit`) |
| `examples/device-lab/forge.toml` | `"../relay"` -> `"../relay/apps/relay-iphone"` in `[host] apps` |
| `Makefile` | chat-server / chat-cli / relay-android targets point into the submodule, or move to the relay repo |
| CI (`rust.yml`, `android.yml`, `lean.yml`, `ci-macos.sh`, `test-swift-host.sh`, `forge check`) | Relay's own jobs removed (they run in the relay repo); `actions/checkout` gets `submodules: true` where Device Lab builds |
| `scripts/check-app-parity.sh`, `docs/app-parity.toml` | The script finds apps as `examples/*/Package.swift` with Rust in `rust/`, so after the move it would stop seeing Relay and fail on the `relay` lag entry ("unknown app"). The switch PR teaches it one more place: an app folder may name its package elsewhere (`relay` -> `examples/relay/apps/relay-iphone`), and its Rust comes from that app's `forge.toml` `[rust] path`. When the submodule isn't checked out, Relay's rules and lag entries are skipped with a printed notice instead of failing; CI checks the submodule out, so there they run |
| `scripts/check-ios-xtool.sh` | `--ref` makes or reuses a worktree, and neither `git worktree add` nor `checkout` fills submodules: add `git -C "$wt" submodule update --init --recursive` after the checkout, so a `--ref` build of Device Lab finds Relay at that commit |
| `docs/areas.md`, `docs/boundaries.toml`, `examples/README.md`, `README.md`, ledger records, links in docs | Point at the relay repository |
| `examples/relay`, `examples/relay-android`, `verification/relay`, `docs/design/RELAY_DESIGN_SPEC.md` | Deleted (now in the relay repo) |

Day to day after the move:

- A Relay change: PR in the relay repository. To reach the phone, a
  one-line ixOS PR bumps the submodule, and the merge thread's combined
  Device Lab build picks it up. For a sitting before that merges, the
  combined checkout can check the submodule out at a relay branch
  (`git -C examples/relay checkout <branch>`).
- A framework change Relay needs: ixOS PR first, then the relay repo bumps
  its pin (the forge-lab rule). Device Lab always builds Relay against
  ixOS's current framework through the `[patch]`, so a framework change
  that breaks Relay shows up in the next Device Lab build, not months later.
- Laptop: `~/ixOS-combined` needs `git submodule update --init` once. The
  laptop's `relay` command (device "create") is rebuilt from the relay
  repository at the same commit; it is the same code, so its identity,
  trust list and `relay.db` are untouched. Hetzner's `relay-mailbox` and
  `chat-server` keep running their current binaries; nothing to redeploy.
- Phone: Device Lab's bundle id, container and data do not change, so
  Relay's identity, trusted devices and history stay as they are.

## 5. Open Relay PRs

| PR | What | Plan |
|---|---|---|
| #505 Workshop W0 spec | docs | Merge in ixOS before the move if reviewed; otherwise carry |
| #506, #507 W1 grants + discovery | code, CI green | Same |
| #510 W2 part 1 journal | code, CI green | Same |
| #513 W0.5 pool spec | docs, review fixes in | Same |
| #514 P1 part 1 pool authority | code, being finished | Same |
| #508 C0 privacy tiers | docs, parked direction | Carry to the relay repo |
| #509 Private AI | docs, parked | Carry to the relay repo |
| #435 Android stage 4 (app lock, background catch-up) | Android only, 360 commits behind main | Carry to the relay repo |
| #339, #340 and the rest of that lineage | merged | Nothing to do |

**Carrying a PR** = run the same filter on its branch (the dry run shows the
rewritten commits line up with the new main and merge cleanly), push the
branch to the relay repository, open the PR there with the same title, body
and a link back, and close the ixOS PR with a link forward. Stacks stay
stacked. Review comments stay on the ixOS PR, linked.

Every Workshop PR touches only `examples/relay`, so merging or carrying is
equally safe; merging first is simply less bookkeeping.

## 6. When: before or after the Workshop work

**Recommendation: move after the current Workshop PRs settle, before the
two-device compute milestone starts.**

- The Workshop thread is finishing #513/#514 and writing the narrow plan
  for the two-device milestone (two Relay computers, one donates ~5% CPU, a
  small task, the result back, the contributor can stop). That milestone's
  code has not started, so it can begin in the new repository without
  anything to port.
- Its plan document can be written now; if it is ready before the move it
  goes in as an ixOS PR and is carried like the others.
- The freeze is short: from step 3 to step 4 below (about two hours of
  agent work plus one Device Lab build). During it, nobody pushes to
  `examples/relay`; anything pushed anyway is carried with the same filter.

## 7. Steps

0. ~~**Reuben:** create an empty `GeneralKnowledge/relay`, choose its
   visibility, add it to the project.~~ Done 2026-11-29 (public). Still
   his: the go for the switch (steps 2 to 5).
1. Cut ForgeKit 0.8.0 from ixOS main and update `forge-release.toml` (ixOS
   PR, CI, merge).
2. Land or mark for carrying each open Relay PR (section 5). Announce the
   freeze to the Workshop thread.
3. Run the filter on a fresh clone at ixOS main, push `main` to the relay
   repository, then the "Stand alone" PR there. Its CI (fmt, clippy, tests
   for `relay-core` and `messaging`, Lean, Android emulator, Xcode project
   check) must pass with no source change.
4. The ixOS switch PR (section 4). Linux CI passes; the laptop builds
   Device Lab from that branch with `scripts/check-ios-xtool.sh --ref`
   (Swift compiled for an iPhone, unsigned, no phone needed).
5. Merge both. Carry the remaining PRs (section 5). End the freeze.
6. Next combined Device Lab build and install, as usual, with Reuben's
   words in the merge thread. **iPhone check (about 5 minutes):** open
   Apps, then Relay; the Devices list and Chats history are still there; a
   note to "create" arrives. This proves the moved build is the same app
   with the same data.
7. Project memory and ixOS docs updated: Relay work now happens in
   `GeneralKnowledge/relay`.

## 8. Risks and how each is handled

| Risk | Handling |
|---|---|
| Two copies of a forge crate in Device Lab (path and git) give duplicate symbols | The `[patch]` in Device Lab maps the git crates to the local paths; checked by the step 4 build |
| SwiftPM rejects `forgekit` by path (Device Lab) and by URL (Relay) | A root package's path dependency overrides the same package by URL; checked by the step 4 build. Fallback: Relay's `Package.swift` takes the path from `FORGE_WORKSPACE` when it is set |
| Relay's `Generated/` drifts from ixOS's framework adapters | Device Lab builds catch it; fix by regenerating in the relay repo and bumping the submodule |
| Rule 12 (a framework change moves every app in the same PR) can't reach another repository | `check-app-parity.sh` keeps checking Relay at `examples/relay/apps/relay-iphone` (section 4); a framework PR lists Relay in `docs/app-parity.toml` as lag until the relay repo bumps its pin, as the rule already allows |
| A private relay repository can't be fetched by public ixOS's CI | Make it public like ixOS (recommended, it fits "others can build on Relay"), or give ixOS CI a read-only deploy key |
| Forgetting `--recurse-submodules` gives an empty `examples/relay` | `forge doctor` / the Device Lab build already fails loudly on a missing hosted app; README and AGENTS.md say to run `git submodule update --init` |
| The move turns into a redesign | The "Stand alone" PR is reviewed against one rule: no file under `crates/` or `apps/` changes except dependency and path lines |
| Standalone Relay shares the bundle id `org.forgemobile.agentlab` with the VPN app | Unchanged by the move; phone testing stays in Device Lab |

## 9. What Reuben decides

1. Go, and the timing in section 6.
2. Create `GeneralKnowledge/relay` (empty) and add it to the project.
3. Public or private.
4. Carry or merge for each PR in section 5 (default: merge the reviewed
   Workshop stack first, carry #508, #509, #435).
