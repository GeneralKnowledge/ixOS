# BBW (British Broadcasting Watch)

The native iPhone app for BBW, an independent parody and accountability project that checks
UK news stories against evidence. The newsroom, website, API contracts and design tokens live
in GeneralKnowledge/1060 (`bbw/`); this app reads the same API v1 and keeps its own logic in
Rust, presented by SwiftUI with ForgeUI and ForgeAppKit. Architecture and milestones:
`bbw/docs/IOS.md` in 1060.

- **Discover**: latest UK stories by subject and nation. **Investigate**: search and
  investigations. **Report**: challenge a claim with evidence (drafts on the phone; sending
  arrives with accounts). **Saved**: saved stories, follows. Settings in the toolbar.
- With no server set it shows the bundled **fictional demo** (`rust/fixtures/demo.json`).
  Set a BBW API (`https://…/api/v1`, or plain http on your own network) in Settings.
- Generated from 1060, never edited here: `Sources/AppHost/BBWTheme.swift` and
  `rust/fixtures/demo.json` (`python bbw/scripts/sync_ixos.py <ixos>`; `--check` verifies).

| Path | What it is |
|------|------------|
| `rust/src/lib.rs` | The core: feed, filters, search, article fetch with an offline copy, saved stories, follows, dispute drafts (pinned to the claim and revision). Tests in `rust/src/tests.rs`. |
| `rust/src/model.rs` | API v1 records (stories, analyses, findings, evidence, investigations), parsed leniently. |
| `Sources/AppHost/BBWModel.swift`, `DisputeFormModel.swift`, `Labels.swift` | Screen models (no UI frameworks) and the words for status codes. |
| `Sources/AppHost/*View.swift`, `Components.swift` | The screens. |
| `Tests/AppHostTests/` | Model tests against the real Rust library. |

## Run it

From this directory:

```bash
forge doctor     # is the toolchain ready? (xtool, Darwin SDK, Apple sign-in, iPhone)
forge run ios    # build the Rust and Swift, sign and install on the iPhone
forge test       # Rust tests (and the XCTest suite on macOS)
```

`forge run ios` checks the toolchain, your Apple sign-in and the connected iPhone before it starts building, and when a step fails it says which part failed (Rust, Swift, signing or the iPhone) and how to fix it.

The first time you run on an iPhone:

1. Connect it by USB, unlock it and tap **Trust**. `forge devices` should list it.
2. Turn on **Developer Mode** (Settings > Privacy & Security > Developer Mode), then restart the phone.
3. Sign xtool in to your Apple account: `xtool auth login`. Any Apple ID works; a free one can have 3 apps installed at a time and needs a re-install every 7 days.
4. xtool installs the app but does not open it: tap its icon on the home screen. After the first install, trust your developer profile: Settings > General > VPN & Device Management > your Apple ID > Trust.

## The loop

1. Change the Rust in `rust/src/lib.rs`. `cargo test --manifest-path rust/Cargo.toml` tests it in seconds, with no SDK or phone.
2. If you changed what is exported, `forge bindings generate` updates the Swift API so your editor sees it.
3. Use it from `Sources/AppHost/`, then `forge run ios`.

## Help

- Something missing: `forge doctor` lists each missing piece and the command that fixes it.
- A build or install failed: the error ends with "What went wrong" and a fix. The Forge checkout's `docs/troubleshooting.md` has more.
- Getting started from scratch: `docs/getting-started.md` in the Forge checkout.
