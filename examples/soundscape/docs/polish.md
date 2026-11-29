# Soundscape polish: from functional to premium (S7 to S13)

Reuben's brief (2026-11-29): Soundscape should feel considered, tactile, elegant and delightful, like an app
Apple would be comfortable featuring. Beautiful iOS apps are built from hundreds of small decisions: how
artwork changes with the song, how the mini-player grows into the player, how controls answer a touch, how
scrolling and gestures feel, how type and spacing sit together, how the app behaves with no music, no
internet or a large library, and how little interactions reward using it. This is a product-design exercise,
not another visual redesign, and it is judged on the phone, not by the docs.

Influences, never copied: Apple Music for emotional presentation (big artwork, immersive playback,
transitions), TIDAL for restraint (strong artwork, controlled contrast, little chrome), Spotify for
interaction quality (context menus, queue handling, small usability details), and Apple's Podcasts and Photos
for transitions, sheets and contextual controls.

The boundaries in [architecture.md](architecture.md) and [design.md](design.md) stay: SwiftUI owns
presentation, Rust the music domain, `TakePlayer` and AVPlayer the playback. The work builds on
`SoundscapeStyle.swift` (`SoundscapeMotion`), `ArtworkPalette.swift`, `MiniPlayer.swift` and
`NowPlaying.swift`, and ForgeUI's parts. No new design system.

## Five rules

1. **Native first.** A system behaviour (zoom transition, `contextMenu` preview, `swipeActions`,
   `sensoryFeedback`, SF Symbol effects) before a custom one.
2. **Motion communicates.** Every animation says something: where a thing came from, that it changed, that a
   touch landed. Nothing moves only to decorate.
3. **No unnecessary cards, borders or glass.** Glass is for controls floating over content; lighting stays
   nearly invisible ([ambient-lighting.md](ambient-lighting.md)).
4. **Every interaction is intentional and responsive.** A touch shows within 100 ms; nothing shifts the layout
   under a finger.
5. **No compromise for accessibility.** Every animation has a Reduce Motion alternative, every surface a
   Reduce Transparency one, and every screen works at the largest Dynamic Type sizes.

## Review: where Soundscape stands (main at c230eae, plus #517)

Read from the code. Each line still needs a look on the phone (the phone walk below), because a written
animation is not a finished one.

### Now Playing

| Detail | Today | Verdict | Step |
|---|---|---|---|
| Artwork on song change | Cross-fades (`.id` + `.opacity`); palette eases over 0.6 s | Exists. **Title and artist snap** while artwork and colour fade, so the screen feels replaced, not changed | S7 |
| Dynamic background | Artwork palette gradient with the cover blurred over it; static | Exists; no slow ambient movement | S8 |
| Play / pause | Artwork eases to 86 % when paused (spring); off under Reduce Motion | Done | – |
| Scrubber | Thickens 6 to 12 pt under a finger; seeks on release; light tap on release (#517) | Done | – |
| Time | Elapsed left, remaining right; tap flips to length (#517) | Done | – |
| Favourite | Heart fills and turns pink; success haptic | **No animation** on the heart itself | S7 |
| Volume, AirPlay | System volume slider and `AVRoutePickerView` | Done (native) | – |
| Lyrics | Artwork shrinks into a header row (`matchedGeometryEffect`); sung line brightens | Exists; check the hand-off on the phone | S8 |
| Queue | Sheet: shuffle, repeat, tap to jump, swipe to remove, Undo, Save as Playlist | **No drag to reorder** (Rust has no `queue_move`); rows have no artwork shimmer while loading | S11 |
| Swipe to skip | Cover follows the finger (#517) | Done | – |

### Mini-player

| Detail | Today | Verdict | Step |
|---|---|---|---|
| Artwork change | `.id` + `.opacity`, title snaps | Same snap as Now Playing | S7 |
| Progress | None | **Missing** | S9 |
| Play / pause | SF Symbol `.replace` morph | Done | – |
| Favourite | Heart, `.replace` morph, success haptic | Same as Now Playing: no reward moment | S7 |
| Buffering | A `ProgressView` is **inserted into the row**, pushing the title and controls aside | **Layout shift** | S9 |
| Expansion | Zoom transition from the bar (iOS 18+); flick up opens (#517) | Not interactive (can't drag the player up and let go halfway) | S9 (zoom is native; interactive drag only if the system zoom allows it) |
| Safe area, tab bar | `forgeBar` above the tab bar on every screen | Done; check at the largest sizes | S13 |
| Live radio | Own row: station, LIVE badge, stop | Done; podcasts don't exist yet | Podcasts later |

### Library, artist and album pages, Discover

| Detail | Today | Verdict | Step |
|---|---|---|---|
| Album grids | `LazyVGrid`, `ForgeThumbnail`, coloured-initial stand-in | Exists | S12 for missing art |
| Artwork into album page | Zoom transition from tiles (Layered Navigation) | Exists; check from every tile kind (Listen, Discover, Search) | S10 |
| Artist pages | Colour backdrop, Top Songs, releases, Similar Artists | Exists; reads like a list, not a destination: no hero, no Play/Shuffle pair at the top | S10 |
| Discover shelves | Editorial shelves from Jamendo | Exists | – |
| Tiles answering a touch | **31 `.plain` buttons** (shelves, grids, cards) show no press state at all | **Missing touch response** | S7 |
| Context actions | `SongMenu` long press; Play Next / Add to Queue on swipes | Exists; long press shows no **preview** | S11 |
| Loading | `ForgeStateView.loading()` spinner on whole screens | Works; no placeholder shapes, so pages pop in | S12 |
| Empty states | `ForgeStateView.empty` with a message | Works; plain, few next actions | S12 |
| No internet | Each request fails on its own with its reason | No single, calm "You're offline: here's what's on the phone" | S12 |
| Large library | Lazy grids and lists; search | Untested at scale (thousands of songs) | S13 |

### Everywhere

| Detail | Today | Verdict | Step |
|---|---|---|---|
| Motion vocabulary | `SoundscapeMotion` on ForgeMotion; Reduce Motion table in design.md | Good base; song change isn't one transaction | S7 |
| Haptics | ForgeFeedback for outcomes; light impact on scrub release and swipe skip (#517) | No written map of which moment gets which | S7 |
| Typography | System styles, rounded shelf titles, monospaced times | Check truncation and line heights on the phone | S13 |
| README status | Many rows still say "not yet built or run on a phone" although they passed (sleep timer, gapless, saved queue, Identify Song passed 2026-11-28) | **Stale** | S13 |

## S7: Motion and interaction foundations

The base everything after builds on. Small, and visible on every screen.

### S7.1 One song change

When the song changes, artwork, colour and words move together, so the screen changes rather than being
replaced.

- `SoundscapeMotion.songChange` (ForgeMotion `standard`) drives all three. It stays on under Reduce Motion,
  where the transition is opacity only, since a cross-fade isn't movement.
- Now Playing: title and artist get `.id(current.id)` with `.transition(.opacity.combined(with:
  .offset(y: 6)))`, animated by `songChange`; the artwork keeps its cross-fade, now on the same animation;
  the palette keeps its slower 0.6 s ease (colour should trail slightly).
- Mini-player and Listen's Now Playing card: the same for their title rows.
- Reduce Motion: a plain cross-fade of the words (opacity only, it isn't movement) and the instant palette.
- Files: `SoundscapeStyle.swift`, `NowPlaying.swift`, `MiniPlayer.swift`, `ListenHome.swift`.

### S7.2 Every tile answers a touch

- `SoundscapeTilePress` (a `ButtonStyle` in `SoundscapeStyle.swift`): pressed dims to 0.75 and scales to
  0.97 over 0.12 s (the touch-feedback exception already in design.md), scale off under Reduce Motion.
- Replaces `.plain` on artwork tiles, shelf cells, grid cells and Listen's cards (about 25 of the 31; rows
  inside `List` keep the system highlight, and the mini-player keeps its own).
- Checked first: ForgeUI has no tile press style (`ForgeButtonStyle` is for labelled buttons). If S7.2 passes
  on the phone and Relay wants it too, it moves to ForgeUI then, not before.

### S7.3 The heart

- On turning a favourite on: `.symbolEffect(.bounce)` on the heart, plus the success haptic it already
  plays. Turning off: the `.replace` morph only, no bounce, no haptic (losing something isn't a reward).
- Same in Now Playing, the mini-player and song rows (`FavouriteButton`).
- Reduce Motion: no bounce; the fill and colour change stay.
- No particle burst: a bounce is native and says the same thing.

### S7.4 The haptic map

Written into design.md and kept small:

| Moment | Feedback |
|---|---|
| Something kept (favourite on, Play Next, Add to Queue, saved, downloaded, added to a playlist) | success |
| A choice among a few (sleep timer, repeat, shuffle, Between Songs) | selection |
| A gesture landing (scrub release, swipe skip) | light impact |
| Something failed, with its message | error |
| Everything else (play, pause, next, scrolling, opening screens) | none: the system's own |

### S7.5 Reduce Motion and Transparency table

design.md's Motion table grows to every animation Soundscape has (including #517's swipe, the playing mark,
the lighting) with its alternative, so S8 to S12 add rows rather than rediscover them.

### Accessibility

- No new controls without identifiers; the press style changes no labels.
- Reduce Motion: as above per item. Reduce Transparency: unchanged (no new glass).
- Dynamic Type: the title transition must not clip at accessibility sizes (it moves 6 pt, inside the row).

### Acceptance

- On a song change in Now Playing, the mini-player and the Listen card, nothing snaps: words, artwork and
  colour change together; with Reduce Motion everything still changes, without movement.
- Every artwork tile, card and grid cell visibly answers a press; scrolling a shelf doesn't trigger it.
- The heart bounces on favouriting, not on removing.
- design.md holds the haptic map and the full Reduce Motion table.
- Swift compiled for iOS with `scripts/check-ios-xtool.sh`; Linux checks green.

### Phone checks (about 5 minutes)

1. Play an album; press Next five times with Now Playing open, then with it closed, then on Listen: words,
   artwork and colour change together each time.
2. Press and hold a tile on Listen, Discover and an album grid: it dims and shrinks a little; scroll a shelf:
   no tile reacts.
3. Favourite a song in Now Playing, the mini-player and a row: the heart bounces and taps; unfavourite: it
   doesn't bounce.
4. Turn on Reduce Motion and repeat 1 and 3: changes happen with no movement.

## S8: Now Playing refinement

Built after #517 and #523 passed on the phone (Reuben, 2026-11-29). The aim is that listening feels alive, not
more controls.

- **The background breathes.** The blurred cover drifts very slowly (a few per cent off centre, a few degrees
  turned, slightly larger and smaller, on periods of about a minute that don't line up), only while music
  plays. Pausing holds it where it is and playing carries on from there. It never moves under Reduce Motion or
  Low Power Mode, and it redraws at most 30 times a second. Live radio's player gets the same. The cover behind
  now also cross-fades with the song on `songChange` (before, it swapped).
- **Lyrics hand-off finished.** The cover already shrank into the lyrics header; now the title and the heart
  and More move with it (`matchedGeometryEffect`), and the lyrics rise 24 pt into the space it leaves. Under
  Reduce Motion it all changes at once, as before.
- **Long titles: a restrained glide, decided.** A title too long for its space waits 3 s, glides to its end at
  30 pt/s, rests 2 s, eases back, then waits 12 s before doing it again (`MarqueeText`). Only in Now Playing,
  only while the song plays; edges fade where the text runs under. Truncated as before when paused, under
  Reduce Motion, and in the mini-player and lists. VoiceOver hears the whole title. Reason: Apple Music does
  the same, and a truncated title in the one place you look at the song hides the thing you want to know.
- **Tap a lyric line to jump** already works for timed lyrics (`LyricsScroll`); S8 only checks it on the phone.
- Files: `NowPlaying.swift`, `LiveRadioViews.swift`, `SoundscapeStyle.swift`. No Rust changes.

## S9: Mini-player and transport

Reuben (2026-11-29): S9 together with S8, as its own PR.

- **Hairline progress.** A 2 pt line along the mini-player's foot, the played part brighter
  (`.primary` at 55% over 12%), kept clear of the rounded ends. Not animated: it moves four times a second,
  too little to see as steps. None for live radio, which has no length. Hidden from VoiceOver (Now Playing's
  Position says it).
- **Loading never moves the row.** Buffering, a song loading to switch, and a station connecting show as a
  small spinner on a dark disc over the cover, instead of a spinner pushed into the row that shifted the title
  and buttons. VoiceOver hears "Loading …" / "Connecting" as the open button's value.
- **44 pt targets.** The mini-player's heart, play/pause, Next, Stop and live radio's buttons are 44 pt wide
  and tall (the minimised iOS 26 accessory keeps 36 pt of height, all it has, with 44 of width), grouped
  without gaps so the row stays the same width. In Now Playing, the 36 pt glass circles (heart, More, Save
  Station, Like, Dislike) keep their look with a 44 pt target round them.
- **Interactive expansion: not built.** The native zoom already follows a finger closing the player, and
  the mini-player opens on a tap or an upward flick (#517). A custom drag-to-open would replace the system
  transition for little gain, against "native first".
- Files: `MiniPlayer.swift`, `NowPlaying.swift`. No Rust changes.

## S11: Queue and context

Reuben (2026-11-29): S10 and S11 in parallel; S11 as two PRs, the Rust `queue_move` first, then this one. The
aim is that handling music feels like a complete music app: what plays next can be arranged, and every song
and album answers a long press the same way.

- **Drag to reorder Up Next.** In Now Playing's queue sheet, press and hold an Up Next row and drag it; the
  song plays at the place it is dropped. It is List's own `onMove` without edit mode, so a tap still plays a
  row, a swipe still removes it (with Undo), and no handles or Edit button are added. The row keeps its
  long-press menu (Remove, as every list row has, `forgeRowActions`): held still it opens the menu, moved it
  lifts into the drag, as the system does for a list with both. If the phone shows the two fight, the menu
  goes and Remove stays on the swipe (listed in `docs/app-parity.toml`), not the other way round. The order
  is Rust's (`queue_move`): only songs after the one playing move, shuffled or not; turning shuffle on or off
  afterwards rebuilds the order, as it always did. Rows follow the song, not the place (`QueueEntry.index`), so the
  dropped row stays where it landed instead of jumping. If the next song was already loaded for a gapless or
  crossfaded start and still plays next after the move, it stays loaded; otherwise it loads again near the
  end of the song playing, as after a removal.
- **Added to Up Next, with Undo.** Play Next and Add to Queue from anywhere outside Now Playing (a song's
  menu, a row's swipe, a song page's Play Next, an album's menu, a Jamendo release, a take) say so on
  the app's existing Undo banner: "“Song” will play next" or "Added “Song” to Up Next" (an album by its title,
  several songs by number). Undo takes those songs back out unless one is playing by then; if a new queue
  started meanwhile it does nothing. The success tap the player already plays stays the only haptic. Nothing
  playing yet: the songs start, with no banner (the music says it). Radio topping up the queue never shows it.
- **Long-press previews.** Song and album artwork tiles (Listen, Discover, the Library album grids, an
  album's More by the Artist, an artist's albums) lift a larger preview, the artwork at 280 pt with title and
  artist under it, over their menu (`contextMenu` with `preview`), so the menu plainly acts on that item.
- **One song menu, one album menu.** Songs already shared `SongMenu` (rows, Discover, tiles, search); Play
  Next and Add to Queue now go through one path with the banner wherever they appear. Albums gain
  `AlbumMenu` (Play Next, Add to Queue, Add to Playlist, Download), used by the album page's More, album
  tiles and album rows (Favourites, Search), which before offered only Download. Not unified, on purpose:
  Up Next rows (their long press is Remove or the drag, and a song menu there would queue it twice), Now
  Playing's More (it acts on the song playing, where Play Next means nothing), a take's menu (it queues one
  take, not the song), and Jamendo releases and artist tiles (a release's songs load only on its page).
- **Reduce Motion.** No new animation: the lift, the drag and the banner are the system's and ForgeUI's,
  and the banner already slides only without Reduce Motion (it fades with it).
- **VoiceOver.** Each Up Next row has Move Up and Move Down actions (absent at the top and bottom), and
  after one VoiceOver says where the song is now ("Song, 3 of 8 in Up Next"). The banner is announced with
  "Undo is available"; Undo is `undo.upNext`. Previews are pictures of the tile and add nothing to read.
- **Dynamic Type.** The preview's title wraps to four lines and its artist to three at accessibility sizes;
  the banner's message wraps.
- Files: `NowPlaying.swift`, `TakePlayer.swift`, `ListenModel.swift`, `SongActions.swift`,
  `SoundscapeStyle.swift`, `ListenHome.swift`, `DiscoverHome.swift`, `LibraryTab.swift`, `LibraryView.swift`,
  `AlbumArtistPages.swift`, `CollectionView.swift`, `JamendoPages.swift`, `ListenView.swift`; Rust
  `queue.rs` in the PR before.

### Phone checks (about 8 minutes, Device Lab, dark mode)

1. Play an album of at least six songs and open Up Next. Press and hold the fourth row and drag it to the top:
   it stays where dropped; press Next: that song plays.
2. Turn shuffle on, drag the last row to the middle, press Next until it plays: it comes where it was put.
3. In the last 15 seconds of a song, drag a row that isn't next further down: the next song still starts with
   no gap (crossfade, if on). Drag a different song to the top in the last seconds: that one plays next.
4. Tap an Up Next row: it plays (the drag didn't take the tap). Swipe one: Remove still works, with Undo.
   Press and hold one without moving: the Remove menu opens; press, hold and move: the row drags instead.
5. On Listen, use Play Next on a Recently Played tile: a banner says “Song” will play next; tap Undo: Up Next
   no longer has it. Add to Queue from a library row's swipe: the banner says Added; let it go by itself. One
   tap each time, no second haptic.
6. Press and hold an album tile on Listen, in Library's albums and on an artist page: a larger cover with title
   and artist lifts over Play Next, Add to Queue, Add to Playlist, Download. Play Next from it: the album's
   songs follow the song playing.
7. With VoiceOver, on an Up Next row swipe up to Move Down, double tap: it says the song's new place. The top
   row has no Move Up.
8. At the largest accessibility text size, long-press a song tile: the preview's words wrap, nothing clipped.

## S8 to S13, in outline

Order and gates (Reuben, 2026-11-29 18:15):

- **S8 starts only after #517 and #523 compile, pass their phone checks and have any fixes in.** Then the S7
  foundations (navigation, playback, transitions, touch, haptics, accessibility behaviour) are frozen.
- **S8 and S9 before anything else:** they shape every listening session. Then S10 and S11, which make it feel
  like a complete music app, then S12, then S13.
- **Focused PRs, never one enormous change:** S8 one Now Playing PR; S9 one mini-player PR; the larger stages
  split by topic, each PR still focused: S10
  artist and navigation PRs; S11 the Rust `queue_move` PR, then the SwiftUI queue PR; S12 loading, artwork and
  offline PRs; S13 the audit, then corrective PRs.
- The aim of S8 is to make listening feel alive, not to add controls. "Six carefully finished milestones
  rather than twenty new features that look impressive in screenshots but are inconsistent in actual use."
- S13 is a quality gate, not a reason to put off accessibility testing until the end.

Each gets its own spec section, written before it is built, and its own phone checks.

| Step | Scope | Main items |
|---|---|---|
| S8 | Now Playing refinement: the emotional centre, exceptional before secondary screens | Slow ambient movement in the background (very slow drift of the blurred cover; still under Reduce Motion); finish the lyrics-to-artwork transition; long titles: truncation or a restrained marquee (today one line, truncated); tap a lyric line to jump |
| S9 | Mini-player and transport | Hairline progress; buffering shown on the artwork, never shifting the row; tap targets 44 pt; interactive expansion only if the native zoom allows it |
| S10 | Library, album and artist transitions | Artist page with its own visual identity (hero artwork, prominent Play and Shuffle, then music); artwork transitions consistent across Listen, Discover, Search and Library; navigation and scroll position kept |
| S11 | Queue and context | Drag to reorder Up Next (needs a small Rust `queue_move`, in its own PR first); long-press previews (`contextMenu` with preview) on tiles; one song menu everywhere; Added to Up Next with Undo |
| S12 | Artwork, loading, empty, offline | Generated stand-in artwork with more character than an initial; placeholder shapes (`.redacted`) instead of spinners where the layout is known; empty states with one useful next action; one offline banner and an "On This iPhone" fallback |
| S13 | Accessibility and consistency audit | VoiceOver order on every screen, largest sizes, light/dark, Reduce Transparency; a library of thousands of songs; typography pass (truncation, weights); README status brought up to date from the phone records |

Ideas from the small-details shortlist that weren't picked yet fold in: tap a lyric line to jump (S8), a sleep
timer hint on the mini-player (S9), an "Added to Up Next" toast with Undo (S11), Shuffle Discover (S10),
peek on long press (S11).

## Artwork as identity (after S8)

Reuben's idea: let the music set the mood (a colourful jazz cover gives a warm, colourful player; ambient, a
softer one; dark electronic, more dramatic; live radio a restrained identity; podcasts an editorial one). It
extends `ArtworkPalette` (already measuring average and most saturated colour, with contrast clamped) with
a small mood (brightness, saturation, contrast of the cover) that tunes background motion speed and lighting
strength within fixed limits, never text contrast. Its own spec once S8's background movement exists to tune.
Reuben (2026-11-29): keep it algorithmically restrained. For example jazz: warm, saturated lighting; ambient:
soft, slow atmosphere; electronic: higher contrast, restrained lighting; live radio: led by the station.

## One content model for music, radio and podcasts (later, once the player and queue are stable)

Worldwide radio and podcasts (draft #460) should not become separate playback experiences. They share the
transport, the queue where it fits, the mini-player, metadata and listening history, and keep their own
content screens and controls. Its own proposal once S11 has made the queue stable.

## Phone walk (before S7 is built)

Fifteen minutes on the current Device Lab build, one screen at a time, each marked **feels finished**,
**unfinished** (what) or **missing** (what): Listen, Library, an album, an artist, Discover, Search, the
mini-player, Now Playing (with lyrics and Up Next), live radio, with no internet (flight mode), and with
Reduce Motion on. The answers correct the review above before S7 starts.

## References

- Apple Human Interface Guidelines: Motion; Playing haptics; Feedback; Accessibility (Reduce Motion).
- WWDC23 "Animate with springs"; WWDC23 "Animate symbols in your app"; WWDC24 "Enhance your UI animations
  and transitions" (zoom transitions).
- [design.md](design.md) (S1 to S6, Motion table), [ambient-lighting.md](ambient-lighting.md).
