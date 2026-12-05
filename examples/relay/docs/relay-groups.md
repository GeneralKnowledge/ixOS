# Group chats

Status: design, 2026-11-25; delivery decided (fan-out now, MLS later). Reuben asked for group chats in Relay
("Relay group chats should be added"). This is the first part of stage N7
in the [network architecture](relay-network-architecture.md) (groups and
people). It goes ahead as recommended below unless he says otherwise; the
choices that are his are listed at the end.

## What a group chat is

A conversation in Chats with three or more people or devices, where:

- only the members' devices can read it: no host, no server, and no
  mailbox can;
- a member who is removed, or leaves, gets nothing sent after that;
- it works with the apps open, like every Relay conversation (delivery is
  foreground only; waking a closed app needs a paid Apple account);
- a member who is away gets what they missed when they come back, from
  the senders' outboxes or their own mailbox.

Rooms already give Chats conversations with several people, but a room is
kept by a host that can read it ([N4](relay-chat-on-relay.md)). Groups are
the private kind; rooms stay for large or open conversations that a host
keeps.

## The choices

### 1. Delivery: one copy to each member, over the connections Relay has

A message to a group is sent once to each other member, on
`relay/device/1`, through Relay's outbox, exactly as a message to one
trusted device is sent today. Each copy is end-to-end encrypted by the
connection it travels on (iroh's QUIC with TLS 1.3, between the two
devices' keys), or sealed to the member's mailbox key (HPKE) when it waits
in their mailbox.

This needs no new cryptography and no new transport, and it already has
what groups need:

- **Removal needs no rekeying.** There is no shared group key to rotate: a
  removed member is no longer sent to. The admin stops at once; each other
  member stops as soon as it has the admin's update, so a copy sent in
  that short gap can still reach the removed member.
- **Offline and retries** are the outbox's: per-recipient order, exactly
  once on the receiver by message id, the mailbox while a member is away.
- **Delivery status per member** falls out of it ("Delivered to 3 of 4").

The cost is one send per member, which is fine for the groups Relay is for
(family, friends, a team, your own devices). Groups are capped at
**32 members** while delivery works this way.

**Why not MLS now.** The architecture names MLS (OpenMLS) for group
encryption. MLS earns its complexity when one encrypted copy goes to a
server that fans it out, for large groups. Relay has no such server for
private groups, and MLS brings what Relay would then have to run: commits
that must be put in one order by a delivery service, an epoch state on
every device that must be kept and migrated, and recovery when a device
misses a commit. Fan-out over pairwise connections invents no group
cryptography either; it reuses the per-device security Relay already has.
MLS comes in when a group outgrows fan-out, or when host-kept rooms should
stop the host reading them, and then it plugs in under the same group
record and Chats screens.

### 2. Group identity and membership

A group is a record in Relay's database (`relay.db`, a `groups` table),
the same on every member's device:

| Field | What |
|---|---|
| `id` | 16 random bytes, chosen by the creator; the conversation is `group:<hex>` |
| `name` | Shown in Chats; the admin can rename it |
| `admin` | The endpoint id of the device that changes it: its creator, until that one leaves |
| `members` | Endpoint id and display name of each member, the admin included |
| `version` | Raised by one on every change; a member keeps the highest version it was sent |

Only the admin changes the group: it sends the whole record, as
`GroupUpdate`, to every member (old and new) whenever it adds, removes or
renames. A member accepts an update only from the admin, and only with a
higher version than it has. A member can always leave: it tells everyone,
and the admin's next update leaves it out.

**The admin leaving.** So a group always has someone who can add, remove
and rename, the admin's Leave Group hands it on: one update, a version
on, naming the next member in the list (the one in the group longest) as
admin and leaving the old admin out. Members take it because it comes
from the admin they have; after it, only the new admin's updates count.
A group new to a device must come from the admin it names. Leave Group
on the iPhone says who becomes admin. A lone admin just leaves.

- The handover reaches every remaining member, including ones only the
  group made contacts of: leaving doesn't stop it.
- The successor is chosen in the same step that saves the handover; if a
  member left since the group was read, it is chosen again.
- Two handovers can arrive out of order (A to B, then B to C, with C
  hearing B first). A newer update from a member that isn't admin yet
  waits (at most 8 per group) and is taken once a handover makes its
  sender admin. When full, the lowest version goes, so a newer handover
  isn't pushed out by older updates that came after it.
- A handover from a paired device can come before the group itself (by
  mailbox): it waits, and is taken as soon as the group arrives.
- A member leaving rechecks, as it commits, whether a handover has made
  it admin meanwhile; if so it hands over instead. If the handover comes
  after it left (the two crossed), it hands the group on as soon as it
  takes it, and the others keep it listed until that arrives.
- A device that handed a group over and is later added back by the new
  admin is a member again.
- An older update arriving late explains held messages only if its admin
  is one this device has had: an update can't make its sender admin by
  naming it.

**Who can be added.** The admin picks members from its own trusted people
and devices, so every member was paired with the admin by word code.
Members who never paired with each other still talk inside the group,
because the admin they trust introduced them: a device accepts a group
message from a sender that is in that group's member list, and only for
that group. That doesn't make them trusted devices: they can't send files
outside the group, message you one to one, ask your AI or see your
devices, and they aren't listed in Devices. Group Info shows such a
member as "Not paired with this iPhone: group messages only".

How that works (step 4): a member that isn't paired here, while a group
this device is in lists it, is a *group contact*. It may connect on
`relay/device/1`, and only its group items are taken; anything else, a
note, a one-to-one message, a file, a status or device-list ask, is
refused. A group is new here only from a paired device, so a contact
can't make itself the admin of a group of its own and bring others in.
When this device leaves, its Leave still goes to the members it knew only
through that group. Messages go to it like to a trusted device: dialled by what
Bonjour sees, what it told this device and the lookup. Its mailbox comes
the way a trusted device's does, in the Hello of the first direct
connection either way, and this device registers a deposit pass for it
then, so after the two have met once, copies can wait in each other's
mailboxes. Until they have, a copy waits in the sender's outbox. A
contact no group lists any more, removed or the group left, is no longer
one: what waits for it ends, and its pass is taken back.

Revoking or forgetting a device stops it in every group too: you refuse
its messages, and if you are the admin you remove it.

### 3. On the wire

Two new messages on `relay/device/1`, in the same CBOR as the rest, with
fixtures:

- `GroupMessage { group, id, body, reply_to }`: a message in a group, by
  the id chat-core gave it, kept through retries.
- `GroupUpdate { group, version, name, admin, members }`: the group as the
  admin now has it.

A device offers `"groups"` in its `Status`. Devices without it are older
versions: the admin can't add them until they update.

Each member orders the conversation by when messages reached it, as device
conversations do. Two members can see two messages sent at the same moment
in a different order. Copies that came straight and copies that waited in
a mailbox can interleave, so even one sender's messages are not promised
in order.

A message can arrive before the update that tells the device about its
group or its sender (the update went by mailbox, the message straight).
It is held, at most 200 for a week, and shown once the admin's update
makes the sender a member; one that no update explains is dropped unseen
when it expires. Updates can overtake each other too (one waits in a
mailbox, the next comes straight): an older update that arrives late still
explains a message held from a sender it names, if it arrived before this
device saw that sender go (or, for a sender it never saw in the group,
before it took the group), so a member's message sent before their removal
isn't lost. A later change, a rename say, doesn't move that line, and a
message that arrived after the removal stays unseen.

A member whose copy of the group ended without being taken (an older
build refused it, say) would otherwise hold every later message unseen.
The admin remembers it, and sends the group again ahead of its next
message to that member, until a copy is taken.

**How long a copy waits.** A member away for long doesn't get everything:
the sender's outbox gives up on a copy after 30 days, and a copy in the
member's mailbox expires after 7. Such a copy counts as not delivered.

### 4. How it fits Chats

- A group is a conversation on chat-core's engine, like a device
  conversation: a `GroupRepo` beside `PeerRepo`, with Relay's database as
  the truth and chat-core's store as its cache. Search, unread counts, the
  New Messages pill and replies work unchanged.
- **New Group** in Chats' + menu: a name and members picked from your
  trusted people and devices.
- **The group's screen** (tap its title): members and whether each is
  reachable; Add Members, Remove and Rename for the admin; Leave Group for
  everyone.
- **Deleting a group conversation.** A group this device has left, or was
  removed from, stays in Chats read-only. Like a conversation in Messages,
  it can be deleted: swipe its row in Chats, or Delete Conversation in
  Group Info, both shown only once the group is left, each after a
  confirmation. Deleting removes, from this device only, the group's
  record, its conversation and messages, the messages held for it, and the
  files only it used: the photos and files it received, those held for it
  (when saving them made the file), and its copies of what this device
  sent. A file another conversation's attachment, a held message or the
  history still uses stays, and so does a file sent from elsewhere on the
  device. Nothing is sent, and no other group, conversation or file is
  touched. A group this device is still in
  is refused: "Leave the group first". The device keeps a small list of
  the groups it deleted (the last 256 ids, never sent): a later item for
  one, a rename the admin sent before hearing of the leave and that waited
  in a mailbox, say, is taken (so the sender stops) and dropped, so the
  group doesn't come back. A photo or file for it isn't fetched at all
  (answered Done), and one already saved when its group was deleted goes.
- Each message shows its sender's name. Under your own: "Delivered to 3 of
  4" until all have it.
- **What changed shows in the conversation**, as a small centred line, as
  Messages does: "Create added Tablet", "Create removed Tablet", "Phone
  left", "Phone left. Create is now the admin", "Create renamed the group
  to Weekend", "You left", "You were removed". Each device writes its own
  lines: the admin from its own changes, a member from the updates and
  leaves it takes (by comparing the group it had with the update). They
  are rows of the conversation marked with chat-core's event author
  (`relay:event`), never sent, never unread and never notified; the app
  shows them as captions (`chat.event`), not bubbles. Members are named
  as this device shows them (as in Group Info), and this device as
  "You". A line's id comes from the group's version and what changed, so
  an update taken twice adds nothing twice, and a member's message can't
  use such an id. While this device is out of the group nothing that
  changes in it is shown, until it is added again ("Create added you").
  A member that leaves and is then left out of the admin's next update
  shows once, as "Phone left"; if the update arrives first, it reads as a
  removal. An admin's Leave that crossed a handover to it writes no line:
  the admin stays listed until it hands the group on, and that handover
  writes "Phone left. Create is now the admin" (on the leaving device,
  after its "You left": "You left. Create is now the admin").
- **Photos and files**: the + button in the group's chat, as in any
  conversation (see Photos and files below).
- On the command line: `relay group create NAME DEVICE...`,
  `relay group add|remove GROUP DEVICE`, `relay group leave GROUP`,
  `relay group delete GROUP` (a group left),
  `relay group send GROUP TEXT`, `relay group send-file GROUP PATH`,
  `relay groups`.

### 5. Photos and files

A photo or file in a group goes the way one goes to a trusted device
(Send Files, or the + button in a device's chat), once to each member:

- Its content goes into Relay's blob store once. Each member's copy
  (`Payload::GroupFile`) offers it, held by that copy's own tag until the
  copy ends, so it waits in the outbox like any copy and the store lets
  go of it when the last one is done.
- On the wire it is `GroupFile { group, id, hash, collection, name, size }`
  on `relay/device/1`, then the member fetches the content from the
  sender with iroh-blobs, verified by its BLAKE3 hash, as for `File`. The
  hash is the attachment's id on every device. In a mailbox it waits as
  its `GroupFile` with its blobs, up to the mailbox's 50 MB; a bigger one
  waits for a direct route.
- It is a group item, so it is taken by the same rules as a message: only
  from a member (a group contact may send it; a group contact's file
  outside the group is refused), held when the update that explains its
  sender hasn't arrived (and deleted with the held message if none ever
  does), refused once this device has left the group (what was saved for
  it is deleted). A retry whose answer was lost finds the message, or the
  held one, by its id and isn't fetched again.
- In Chats it is a message with one attachment, then the caption as a
  message of its own, as in a device's chat. "Delivered to 2 of 3" counts
  it like a message. Try Again on a photo that wasn't sent isn't offered
  yet, as in device chats.
- Devices without this build refuse the copy (it ends Not Sent for that
  member), as an older build refuses any message it can't read.

## The steps

Each step is a PR, Linux-tested before the phone sees it.

1. This design.
2. The core in Rust: the groups table, the messages (`GroupMessage`,
   `GroupUpdate`, and `GroupLeave` for a member leaving), fan-out through
   the outbox and the mailbox, the receiving rules, `GroupRepo` and the
   CLI. Members must be trusted devices of the sender in this step;
   members introduced by the admin come with step 4.
   Tested with three or four in-process devices: a message reaches every
   member, a removed member gets nothing new, a non-member is refused, an
   update not from the admin is refused, a member away gets it on return.
3. The iPhone: the FFI, New Group, the group's screen (Group Info),
   sender names, delivery counts. Edits, reactions and taking back a
   delivered message aren't offered in groups, as in device
   conversations.
4. Members introduced by the admin: group contacts (above), with group-only
   rights on `relay/device/1` and mailboxes learned at the first direct
   meeting. Passing mailboxes on through the admin's update, so two
   members who have never met can use each other's mailbox, waits until
   it is needed: a deposit pass is made by its mailbox's owner for one
   sender, so the admin can't make one. Then photos and files in groups
   (one blob, offered to each member; section 5), as its own PR: from
   Chats' + button and `relay group send-file`, directly and through the
   mailbox. Tested with three in-process devices: a photo from Chats
   reaches every member, one of them a member the sender never paired
   with, and that member still can't send the sender a file outside the
   group; and through the mailbox to a member who is closed.
5. One phone run: the phone and two laptop instances ("create" and
   "tablet") in a group, messages all ways, one member offline then back,
   a member removed.

## Decisions for Reuben

These go ahead as recommended unless he says otherwise:

1. **Fan-out now, MLS later.** Decided by Reuben, 2026-11-25.
2. **Members who haven't paired with each other can talk inside the
   group, introduced by the admin** (recommended), or every member must
   have paired with every other first.
3. **Only the admin adds, removes and renames** (recommended), or any
   member can.
