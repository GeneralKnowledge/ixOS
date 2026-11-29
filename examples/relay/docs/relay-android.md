# Relay on Android

Started 2026-11-22 (Reuben: "bring the Relay app for Android to parity"). Relay
is its own product track (Chats, Send, Devices), and it is the second app to
get an Android version after Pocket Library. The roadmap's "only Pocket
Library on Android" cap is lifted for Relay; the rest of the Android rules
still hold: Rust is the one shared core, the interface is Jetpack Compose with
Material 3 and no shared UI code, iOS goes first, and results come from Linux
tests and the CI emulator until a physical Android phone is available.

There was no Relay app on Android to bring up to date. The old Compose client
(`examples/relay-android`, the chat demo's phase 5) was removed on 2026-11-15
and never had word codes, trusted devices or iroh. This is a new app in the
same place, built on Relay's current Rust core (`examples/relay/rust`)
unchanged: a thin crate (`examples/relay-android/rust`) links it into
`libforge_ffi.so`, as Pocket Library's Android app does.

## What is shared and what each platform does

Everything Relay decides is in Rust and comes to Android as it is: identity,
trust and its rights (receives from, introduces, sees devices, person,
grants), word codes (SPAKE2), iroh connections and the route rules of each
Connections mode, the outbox and its retries, the SQLite record and its
migrations, device conversations, the mailbox client and room protocol, Sites
over Relay, and presence. The rule that no feature gets its own transport,
identity, permissions or queue holds on Android by construction: the Kotlin
side has no networking of its own beyond finding addresses.

What each platform does itself:

| Concern | iPhone | Android |
|---|---|---|
| Finding code senders and trusted devices on the network | Bonjour, `NWBrowser`/`NetService` (`RelayNetwork.swift`) | `NsdManager`, the same `_forgerelay._udp` service and TXT keys (`v`, `n`, `id`, `d`) |
| Where the device key lives | Keychain (`SecureStore`), never a file | From stage 3, the Android Keystore (`SecureStore` in `host/ForgeServices.kt`); stage 1 kept `device.key` in the app's private files, which Rust moves in on the first launch. Backups are off |
| Picking what to send | `fileImporter`, `PhotosPicker` | Storage Access Framework and the photo picker, copied into the cache first |
| Opening what arrived | Quick Look, the Files app | An `ACTION_VIEW` intent through a `FileProvider` |
| The app's lifecycle | ForgeKit `ForgeHost` | The Android `ForgeHost` (copied from Pocket Library, see below) |

## The gap list

What the iPhone app does, and when Android gets it. Stages are PRs, biggest
value first; each starts when the one before has merged.

| Experience | iPhone feature | Android stage |
|---|---|---|
| Send | Send files with a word code; the code shown with Copy Code | **1** |
| Send | Send photos | **1** (Android's photo picker) |
| Send | Send a whole folder | **3** (the tree picked with SAF is copied in file by file) |
| Send | Code shown as a QR code | 4 (needs a QR library: a dependency decision) |
| Send | Advertising the code on the network, avoiding numbers other senders use | **1** |
| Receive | Type a code, find the sender, receive with progress, resume | **1** |
| Receive | Scan the sender's QR code | 4 (camera plus a QR library) |
| Receive | Received files in the Files app | **1**: opened from the history; Save to Device (a file where the person picks, a folder into a picked folder) in **3** |
| Devices | Trust offer after a code transfer (Ask to Trust), introduced devices | **1** |
| Devices | Trusted and revoked lists, presence ("Reachable, seen 2 min ago") | **1** |
| Devices | Device page: send files, where it is, platform, offers, Ask Again | **1** |
| Devices | Can Send to This Device, This Is a Person, Introduces Devices, Can See My Devices, Check Its Devices Now | **1** |
| Devices | Revoke, Forget, Trust Again | **1** |
| Devices | Rename this device | **1** |
| Devices | Advertising this device to trusted devices nearby | **1** |
| Settings | Pairing policy, Connections mode (Everywhere, Private Networks, This Network Only), servers (Relay's, your own, none), server health | **1** |
| Settings | Saved-data and away-from-home notices | **1** |
| History | Open, copy a note, cancel a waiting send, remove | **1** |
| Chats | Device conversations (messages and attachments to trusted devices, one outbox) | **2** |
| Chats | The Message button on a device's page | **2** |
| Chats | Replies, search, drafts, unread counts, mute, Try Again and deleting a message that failed to send | **2** |
| Chats | Reactions, edits and unsending a delivered message (Rust has them for chat-server rooms only, not devices yet) | 3, with rooms |
| Chats | Voice messages | 5 (the `audio` service adapter) |
| Chats | A chat server account (kept in the Keystore), rooms, New Conversation, sign out | **3** |
| Chats | Notifications for new messages, with Reply and Mark as Read; tapping one opens the conversation | **3** (`LocalNotifier` adapter, `POST_NOTIFICATIONS`) |
| Chats | Catching up in the background | **4** (`BackgroundScheduler` on WorkManager) |
| Away from home | Relay's relay and lookup servers, the mailbox for devices that are off | **1** for the servers (Rust). The mailbox needs nothing on Android beyond them |
| Security | Device key in the platform's secure store | **3** (Android Keystore `SecureStore` adapter; Rust moves the key in unchanged, as on iOS) |
| Security | App lock with Face ID | **4** (`BiometricPrompt` adapter: fingerprint, face or the screen lock) |
| Sites | Can Open My Site (the grant) | **1** |
| Sites | Open a trusted device's site in the app | 5 (`WebView` with `shouldInterceptRequest` calling `fetch_site`) |
| Assistant | Apple's on-device model; asking another device's model | Shown as unavailable in 2; a model waits for the Android AI stage ([android-local-ai.md](../../../docs/research/android-local-ai.md)) |
| Diagnostics | Memory readout on the Send sheet | Not planned (an iPhone test aid) |

Not in any stage yet: a home-screen share target ("Send with Relay" from
other apps), which iOS doesn't have either.

## Chats on Android (stage 2)

Chats opens chat-core (`ChatCore`) beside Relay's core in the same host, in
`<app>/chat`, and hands it Relay's core (`use_relay`), so each trusted device
is a conversation and its messages and attachments go through Relay's one
outbox, exactly as on the iPhone. The two cores open and close together; if
Chats can't open, Devices still work and the Chats tab says why.

`ChatModel.kt` mirrors the iPhone's `ChatModel.swift` (it holds no rules: the
store, outbox, retries, unread counts, drafts and search are Rust's) and
`ChatText.kt` holds the words and the transcript grouping, so JVM tests check
both. The screens are a Chats tab (`chats.*`: the list, most recent first,
with unread dots, a long press to mark read or unread or to mute, pull to
refresh, and search across every conversation) and a conversation
(`chat.*`: grouped transcript, unread divider, New Messages button,
connection banner, replies, edits, reactions, Copy, Try Again, Delete with a
confirmation, photos and files from the photo picker and the Storage Access
Framework, and search in the conversation). A device's page has a Message
button (`trusted.message`).

A device conversation carries messages over Relay's outbox, which can't yet
edit, react to or delete a delivered message: chat-core answers those with an
error (for a delete, the misleading "Sign up first.", since the message is
routed as if to a chat server). Android leaves those actions out of a device
conversation's menu, and so does the iPhone (#417).

## Platform services on Android (stage 3)

`host/ForgeServices.kt` is the Android form of ForgeKit's
`ForgeServices.install()`. It installs the services Rust asks for through
`forge_services::native_services!`, before any core opens:

- **SecureStore:** an AES-GCM key that never leaves the Android Keystore
  seals each value, kept in private preferences that backups never copy.
  Relay's Rust core moves this device's key in from `device.key` on the first
  launch: it reads the key back before removing the file, and a store it
  can't read is an error, never a new identity. Chats keeps the chat server
  account there too (`ChatCore(dir)` instead of `with_memory_credentials`).
  Throwaway launches (UI tests) get a store in memory, so they never touch the
  person's key or account.
- **LocalNotifier:** a "Messages" channel, with the actions Rust names: Reply
  as a text field, and Mark as Read. A tap or an action goes back to Rust as a
  `NotificationResponse`, and a tap opens the conversation at that message
  (`forgechat://conversation/<id>?message=<id>`, parsed by `ChatLink`).
- **PermissionProvider:** notifications only. On Android 13 and later it asks
  through the activity on screen when Chats first opens, as on the iPhone.

Notifications come from a chat server's rooms, the way Rust announces them;
device conversations have none on either platform. There is no push service,
so they arrive while Relay is running, or when the background catch-up runs
(stage 4).

Not yet: voice messages (stage 5), and the Assistant tab (the Android AI
stage).

## App lock and background catch-up (stage 4)

Two more forge-services adapters, installed by `ForgeServices.install()`:

- **Biometrics** (`host/ForgeBiometrics.kt`): `BiometricPrompt` with a
  fingerprint or face and the screen lock (`BIOMETRIC_WEAK or
  DEVICE_CREDENTIAL`), so a phone with only a PIN can lock. The prompt needs
  the activity on screen, which `MainActivity` (a `FragmentActivity` for this)
  attaches while it lives. Android names no single sensor, so the switch says
  "Require screen lock" where the iPhone names Face ID.
- **Background** (`host/ForgeBackground.kt`): Rust's background tasks run as
  WorkManager work, where iOS uses `BGTaskScheduler`. The task identifiers are
  the app's list (`org.forgemobile.chat.refresh`, the same as Info.plist's).
  A refresh waits for a network. Rust asks for its next run at the start of
  each run, and WorkManager would cancel a running work replaced under its own
  name, so each task alternates between two unique names. Started with Relay
  closed, a run opens the cores first (`openForChats`, shared with notification
  answers), so Rust has the handler. When WorkManager takes the time back, the
  handler is told to stop, as when iOS ends the window.

The lock itself (`kit/ForgeAppLock.kt`) is the Android form of
`.forgeAppLock`: Rust keeps the setting (Chat Server, Privacy,
`settings.appLock`) and refuses it on a phone with no screen lock. Relay locks
at launch and after more than a minute away; the prompt's own trip off screen
doesn't count. While the setting is on, the window has `FLAG_SECURE`, so the
recent apps screen and screenshots show nothing, as the iPhone covers its
snapshot. The lock screen is a window of its own, above the content and any
dialog or menu it had open, so none of them can be touched; the content stays
composed underneath, so a waiting code send, a draft or staged files survive.
A dialog that can open by itself (an alert, a trust offer, a failed sign-up)
checks `LocalForgeLocked` and waits for the unlock, since a window opened later
would sit above the lock. If Chats couldn't open, the setting can't be read, so
Relay stays locked. Back leaves the app. A prompt that answers "unavailable" opens the app only when the phone has
no screen lock at all: a busy sensor on a locked phone stays locked. `ForgeAppLockState` is plain Kotlin, so JVM tests drive it
with their own clock.

Lessons for the iPhone's `.forgeAppLock`, not changed here: it unlocks on any
`.unavailable`; its overlay doesn't cover a sheet or alert the content
presented; and Relay turns the lock off when Chats isn't ready
(`chat.phase == .ready && chat.appLock`).

`AppLockFlowTest` checks the case where Chats can't open on the CI emulator. It
breaks Chats for real (a file where its folder belongs) and answers the prompt
itself, since no emulator has a fingerprint or screen lock. Relay must open
locked, with no tab or Devices control reachable, and stay locked through a
cancelled prompt and a busy sensor until an unlock.

Not checked on a phone: the real BiometricPrompt over this lock, the same
"Chats can't open" case with a real screen lock, and WorkManager's real
timing. The phone check: set a PIN, turn on Require screen lock, make Chats
fail to open, relaunch, and see the lock before Devices.

## Framework code on Android

The Kotlin host (`ForgeHost`), the ForgeAppKit counterparts (`kit/`) and the
theme are copied from Pocket Library's Android app. Relay is the second
Android app, so this is the real second use that the [framework
principles](../../../docs/architecture.md#framework-principles) ask for:
moving them into a shared Android ForgeKit is a follow-up PR once stage 1 has
merged, not part of it. `scripts/android-tokens.py` writes the theme tokens
for both apps, so they can't drift.

## Checking it

There is no Android phone yet, so every stage is checked on Linux and the CI
emulator only:

- JVM unit tests drive the model against the host build of the real Rust core
  (two cores in one process send to each other over loopback with a word
  code).
- Compose tests on the CI emulator walk each screen by its test tags, the
  same identifiers as the iPhone app (`relay.send`, `trustOffer.trust`, ...).
- Nothing here is recorded in the capability ledger, which tracks iOS.

The check on a real phone, when one is back: two Android phones, or an
Android phone and the iPhone, on one Wi-Fi: send a photo with a code each
way, trust, then send without a code; then the same away from home.
