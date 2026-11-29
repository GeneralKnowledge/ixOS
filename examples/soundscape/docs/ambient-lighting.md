# Ambient lighting

Glass surfaces give Soundscape depth; a restrained lighting system gives them atmosphere, colour and a sense of
physicality. Premium, not flashy: fine light along edges, soft colour through translucent surfaces, gentle
reflections. Reuben set the direction on 29 November 2026: first a small visual prototype, then a reusable
component API, and only then lighting across Soundscape. This page holds the prototype and the proposed API.

## The prototype: Lighting Lab

**Library › More (•••) › Lighting Lab.** One glass card, the same content each time, lit:

| Card | What it shows |
|---|---|
| Glass Alone | Native glass (ForgeUI's `forgeGlass`) with no light, to compare against |
| Edge Illumination | Fine light along the edge: the edge colour from the top leading corner, the glow colour at the bottom trailing one |
| Ambient Glow | Diffused light behind the card, falling a little below it |
| Iridescence | A very restrained shift of colour across the glass |
| Surface Reflection | A soft diagonal band of light and a fine highlight along the top edge |
| Content-Derived Light | The artwork's colour tinting the glass and spilling from the artwork's side |
| All Five Together | Everything at once, as a real surface would be lit |

Above the cards:

- **Artwork**: Now Playing (the song playing when the lab opened) or four samples, Blue Hour (blue with a purple
  bloom), Ember, Fern and Paper (grey, no colour to lead with). Samples are drawn from the same pixels their light
  is read from. Changing artwork eases the light over 1.2 seconds rather than switching.
- **Level**: 1 Ambient, 2 Interactive, 3 Immersive (below).
- **Colour from Artwork**: off shows the theme's own neutral light, to judge what the artwork adds.
- **Over the Artwork**: the cards over the artwork blown up and blurred, as Now Playing draws it.

Each card's play button is an illuminated control: tapping it turns it on (lit one level up, as an active control),
holding it lights it one level up again. Nothing plays.

It is SwiftUI only. All five treatments are gradients over and behind native glass; none needed Metal at Levels 1
and 2. Light colours come from `LightingPalette` (`Sources/AppHost/AmbientLighting.swift`, Foundation only, with
`AmbientLightingTests` written but not yet run); the drawing is `Sources/AppHost/LightingLab.swift`.

### Colour from the artwork

From a 24 by 24 thumbnail, like Now Playing's `ArtworkPalette`:

- **edge**: the most colourful part of the picture (colourful and neither too dark nor too bright);
- **glow**: the most colourful part of a clearly different hue (at least about 30 degrees round the wheel,
  preferring up to 54), so a blue-and-purple cover gives a blue edge and a purple glow; a one-colour cover gets a
  glow leaning a little round the wheel from its edge;
- **tint**: the picture's average, for content-derived light.

Light adds to what is under it, so these are bright (at least 85% brightness) but never more than 70% saturated:
light, not paint. Over a light screen they are drawn deeper (at most 72% brightness), or they vanish. A grey cover
gives the neutral light, tinted by its average. A song with no artwork gets its stand-in's hue.

### The three levels

| | Edge | Glow | Iridescence | Reflection | Tint | Moves |
|---|---|---|---|---|---|---|
| 1 Ambient | 50%, 1 pt | 27%, 24 pt blur | 10% | 12% | 6% | No |
| 2 Interactive | 60%, 1.5 pt | 32%, 30 pt | 16% | 20% | 10% | No |
| 3 Immersive | 80%, 2 pt | 50%, 40 pt | 26% | 28% | 16% | Yes: a 14-second turn |

First guesses, to be tuned on the phone. Ordinary screens spend nearly all their time at Level 1; a pressed,
selected or active control is Level 2; only the full-screen Experience is Level 3. Only Level 3 asks for frames
(30 a second), so Levels 1 and 2 cost nothing while still.

Accessibility settings win over the level: **Reduce Motion** stops all moving light; **Reduce Transparency** keeps
only the edge (the glass itself turns solid); **Increase Contrast** strengthens the edge and drops the glow, so the
outline carries the shape.

### Phone checks (Device Lab)

Compiled for iOS in the combined Device Lab build (809bb3e3, 29 November); not yet run on a phone.

1. Library › ••• › Lighting Lab opens; with a song playing, Now Playing is chosen and its light matches the cover.
2. Blue Hour: the edge reads blue and the glow purple, at Level 1 faint enough to look like good glass, not an
   effect.
3. Switch Blue Hour → Ember: the light eases across, with no jump.
4. Level 2: every treatment is clearly visible; Level 3: light turns slowly and the glow breathes, smoothly.
5. Hold a card's button: it brightens while held; tap it: it stays a level up.
6. Light and dark appearance, and Over the Artwork: the light is visible on both and never garish.
7. Reduce Motion (nothing moves at Level 3), Reduce Transparency (edge only), Increase Contrast (stronger edge).
8. Reuben's judgement: which treatments to keep at Level 1, and whether any level's numbers need changing.

## Proposed component API

Six names were suggested (`AmbientGlassSurface`, `IlluminatedButton`, `AmbientBorder`, `ReactiveArtwork`,
`LightingPalette`, `AmbientLightingController`). The same reach fits in five public pieces, because a border is one
treatment of a surface rather than its own component:

| Piece | Kind | Replaces | What it does |
|---|---|---|---|
| `LightingPalette` | value (Foundation) | | `edge`, `glow`, `tint`; `from(rgba:)`, `neutral`, `adapted(darkAppearance:)` |
| `LightingLevel`, `LightingTreatment` | enums (Foundation) | | The three levels and five treatments; `LightingIntensity.at(level)` holds the numbers |
| `AmbientLightingController` | `@Observable`, one per screen tree | | The one place light is decided: takes the inputs below and publishes the current palette and energy into the environment |
| `.ambientGlass(level:treatments:in:)` | view modifier | `AmbientGlassSurface`, `AmbientBorder` (`treatments: [.edge]`) | Native glass in a shape, lit from the environment's light |
| `.buttonStyle(.illuminated)` | button style | `IlluminatedButton` | A glass control one level up while pressed or selected |
| `.ambientLightSource(_ pixels:)` | view modifier | `ReactiveArtwork` | Marks a view (artwork, a visual scene) as where the light comes from; reports its colours to the controller |

The prototype's `ambientGlass(_ lighting:in:)` takes its palette directly; the proposed one reads it from the
environment, so no surface samples artwork or audio itself:

```swift
// A screen: one controller, set by what is playing.
NowPlayingView(...)
    .ambientLighting(controller)            // puts the light in the environment

// Anywhere below it:
SongCard(song)
    .ambientGlass(in: .rect(cornerRadius: 28))                     // Level 1, all five treatments
Button("Play", systemImage: "play.fill", action: play)
    .buttonStyle(.illuminated)                                     // Level 2 when pressed
Artwork(song)
    .ambientLightSource(song.artworkPixels)                        // this picture lights the screen
```

### Inputs: coordinated, not per component

| Input | Where it comes from | What it changes |
|---|---|---|
| Current artwork | `.ambientLightSource`, or the controller told the song | The palette (`LightingPalette.from(rgba:)`) |
| Active visual scene | The Experience's scene, which brings its own palette | The palette, while the Experience is open |
| Audio energy | Rust's signal layer (`SoundAnalyser` in `rust/src/signal.rs`, read through `SoundListener`; `visual-engine.md`), eased as the Experience eases it | Glow strength, at Levels 2 and 3 only; Level 1 never reacts to sound |
| Interaction | The control itself (`isPressed`, selected) | That control's level, locally |
| App theme | Appearance and accessibility settings | Light deeper on light screens; Reduce Motion, Reduce Transparency, Increase Contrast as above |
| Playback state | The player | Transitions: a new song eases the light over about a second; paused dims it slightly |

Only the controller samples the artwork and listens to the signal layer, at most a few times a second; surfaces
only read its published values. That keeps one transition clock for the whole screen, so the edge of a card and the
glow under a button change colour together.

### Where Metal comes in

SwiftUI's `layerEffect` and `colorEffect` need a compiled `.metallib`, which Linux can't build, so Metal can't run
on a glass surface's own pixels from this build. The route that works is the one the Experience already uses
(`MetalWorld.swift` in PR #493): Metal source compiled on the phone, drawing into a view **behind** the glass, which
native glass then refracts. So Metal belongs to Level 3 only: the Experience's world lights the controls floating
over it, at the frame rate and resolution Rust's `VisualGovernor` allows. Levels 1 and 2 stay SwiftUI, and the
SwiftUI layers stay the fallback when the shader can't be built.

### Performance

- Levels 1 and 2 are still images: no timeline, no per-frame work.
- Glass controls that sit together go in one `GlassEffectContainer` (through ForgeUI), as Apple recommends; a
  screen lights a handful of surfaces, never every row of a list.
- The glow is a blurred shape; if the phone shows it costing frames in a scrolling list, it moves to one shared
  layer behind the list rather than one per row.

### Where it lives

Soundscape first, as the test bed. The palette, levels, treatments, `.ambientGlass` and `.illuminated` are
platform-level and app-neutral, so once they pass on the phone and a second app (Relay is the candidate) wants them,
they move into ForgeUI next to `forgeGlass`. The artwork and audio inputs stay in Soundscape: Relay would feed the
controller its own light (a contact's colour, a connection state) without importing anything from Soundscape's music
engine.

## On Soundscape's screens (L1)

Reuben judged the lab on the phone on 29 November ("The lighting lab looks good") and asked for the reusable
components next, with very faint light on Now Playing, the artwork, selected controls and cards, never on every
element. Built:

- `AmbientLightingController` (`AmbientLighting.swift`): one for the app, owned by `ListenView` and put in the
  environment. It takes the playing song's artwork (the same 24-pixel thumbnail), its playing state, and energy
  once an audio analyser reports it (0 until then). Light is 80% as strong while paused, and sound only ever
  strengthens Level 2 and above.
- `.ambientGlass(_:treatments:in:)` (native glass, lit) and `.ambientLight(_:treatments:in:)` (light around a
  surface that has its own) read the controller (`AmbientLightingViews.swift`). Everyday surfaces wear the edge and
  glow only (`AmbientLighting.everyday`); iridescence and moving reflections stay with the Experience.

Where the light is:

| Place | Light | Level |
|---|---|---|
| Mini-player | A fine edge in the song's light | 1 |
| Listen's Now Playing card (while playing) | Edge and a faint glow | 1 |
| Now Playing's artwork | The cover's colour glowing faintly behind it | 1 |
| Now Playing's Like, Dislike and Save Station (when on) | Edge and glow round the button | 2 |
| Now Playing's transport (while pressed) | The pressed disc in the song's glow colour | 2 |
| Now Playing's other round buttons (Close, More, off Like/Dislike/Save) | A fine edge | 1 |
| Live radio's Now Playing: the station's artwork | Its colour glowing faintly behind it | 1 |
| Live radio's Now Playing: Save (when saved) and Stop Live Radio | Glass circles; Save lit like Like | 1, 2 when saved |
| Live radio's Now Playing: Play/Stop | A glass disc, edge and glow | 1, 2 while playing |
| The Experience's Close, Performance and Play/Pause buttons, and its performance panel | A fine edge | 1 |
| The radio map's Retry and loading capsules, and the tapped station's card | A fine edge | 1 |

While a live station plays, its artwork is the light, for every lit surface in the app, as a song's is.

Not lit, because the app doesn't draw them: the system tab bar and toolbars, the sheets' own backgrounds, and
ForgeUI's controls (choice buttons, banners). Lighting those waits for the move into ForgeUI.

Phone checks: the mini-player edge and the card light change colour with the song, easing rather than switching;
paused is dimmer; turning on Like lights its button; none of it reads as an effect on first look. Then, on live
radio: the station's artwork glows, its Play/Stop disc brightens while playing, Save lights when saved, and the
mini-player takes the station's colour.

## Not yet

- `.ambientLightSource`, `.illuminated` and a feed of audio energy into the controller (it waits for the shared
  audio analyser).
- ForgeUI: not until the light holds up on these screens and a second app (Relay) needs it.
