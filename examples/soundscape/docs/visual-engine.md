# Visual engine

Soundscape's visuals are a pocket generative art studio that is also a music visualiser: beautiful with the
music paused, shaped by touch, and driven by the sound when it plays. Reuben chose that, and **adaptive
performance** (quality follows the iPhone's hardware and temperature), on 29 November 2026. The research behind
it is [visual-engine-research.md](visual-engine-research.md); the Canvas scenes it grows from are the Experience
in [stretch.md](stretch.md).

## Stages (Reuben, 29 November)

| Stage | Deliverable | State |
|---|---|---|
| 1 | A native Metal prototype on the iPhone, measured for battery, heat and sustained frame rate | Built: the **Flow** world, below. Works on the phone (Reuben, 29 November: "Flow did work"); the 30-minute benchmark is still to run |
| 2 | Three polished worlds: fluid, fractal and particle | Started early, after Reuben's feedback (29 November: "very basic… it just pulses and spins"): the five thin scenes became three richer worlds, **Bloom**, **Flow** and **Tunnel**, below. Not yet run on the phone |
| 3 | The audio analysis connected to their parameters (Rust signal layer: onsets, energy, beat phase) | Signal layer built (below), moved forward by Reuben's review of 29 November: integration before more worlds. Not yet run on the phone |
| 4 | Touch, palettes and saved presets | Touch (swirl, steer) built. Presets as data with cross-fades, the Journey and seven palettes built (below); the last preset, Journey and palette are remembered. Presets of your own not yet |
| 5 | Still images, recordings and seamless loops | |
| 6 | More advanced 3D, simulations and effects | |

Ollin is a source of techniques, not a dependency: it is alpha and its development needs macOS 26 and Swift 6.3.

## The worlds

Reuben (29 November, after trying them): the visuals were "very basic… it just pulses and spins", and could be
combined and more elaborate. So the five Canvas scenes (Spiral, Flower, Mandala, Tree, Flow) became three
GPU worlds, each layering several ideas, and more of the music reaches them than the pulse and the bands.

| World | What it is | What moves it |
|---|---|---|
| **Bloom** | The Mandala, Flower of Life and seed spiral as one: a twelve-fold kaleidoscope of petal rings you travel into, the Flower of Life turning the other way over it, a shimmering field behind | Each petal ring follows its own band (bass at the centre, highs at the rim); travel pulls new rings out from the centre; the highs light seeds at the petal tips; mid lights the Flower of Life; shockwaves ripple out; bass lights the centre |
| **Flow** | Colour fields warped through layered noise (domain warping) over a deeper, slower layer, for depth | Bass warps further, mid adds detail, energy brightens and carries the field along, treble lights the ridges and scatters sparks, each shockwave pushes the field outward |
| **Tunnel** | A flight down a tunnel whose walls are a folding fractal (Kali's set, as in Star Nest) | Travel is the flight speed; mid reshapes the fractal; each direction's ribs of light follow a band; the highs sparkle on the walls; bass lights the far end; shockwaves fly past as rings |

A finger swirls Bloom and Flow and steers the far end of Tunnel. With nothing playing each keeps drifting.

## Presets

Reuben (29 November, on the phone): "Bloom and Tunnel are more of the look I am going for", with three images
for inspiration: a dense psychedelic kaleidoscope, white particle streaks bursting from a meditating figure,
and a deep-blue nebula with orange veins and out-of-focus stars. So the worlds gained settings, and a preset
names a combination of them. Presets are data in Rust (`rust/src/presets.rs`): a world, a palette, the
world's **shape** and its **feel**. The worlds stay three shaders; the looks are rows in a list.

| Shape | Bloom | Tunnel | Flow |
|---|---|---|---|
| Symmetry | Petals in a ring (at least 3) | Sides: under 3 is round, else a polygon (a hexagonal corridor) | Mirror folds: under 2 is none, else a kaleidoscope |
| Density | Rings of petals | Ribs along the walls | How far in the field is seen |
| Detail | Lacy fractal texture (Kali's set, folded like the petals) filling the picture; the Flower of Life fades as it grows | The fractal's shape | How far the field warps |
| Haze | The field behind | How brightly the fractal walls glow | Veins in the opposite colour (orange in a blue sky) and out-of-focus stars |
| Streaks | Fine streaks of light flying out from the centre, more with more energy (every world) | | |
| Eye | 1 draws the world as the iris of an eye (every world), below | | |
| Face | 1 draws a face built from parts: two eyes with the world as their irises, and a mouth (every world), below | | |

The **feel** is how the director treats the music for that preset: **motion** scales the travel speed and
**punch** the glow and shockwaves (capped as before with Dim Flashing Lights).

Fifteen presets, in the Journey's order, which never stays in one world from one to the next: Lotus (Bloom),
Hyperspace (Tunnel, streaks), Kaleidoscope (Bloom, Psychedelic, full texture), Nebula (Flow, Cosmos), Hex
Corridor (Tunnel, six sides), Rose Window (Bloom, sixteen petals), Lava Tube (Tunnel, Ember), Starburst (Bloom,
Cosmos, streaks), Prism (Flow, six mirrors), Frost (Bloom, Ocean, six petals), Deep Dive (Tunnel, eight sides),
Mandala Eye (Bloom, Psychedelic), Void Eye (Tunnel, Cosmos), Star Face (Flow, Cosmos) and Kaleido Face (Bloom,
Psychedelic).

**The eye** (Reuben, 29 November: "Could we make an 'eye' preset? Maybe use one of these as the iris?"). With
`eye` on, the world is drawn centred on the iris and zoomed to fill it, and the shader wraps it in an eye a
little wider than the screen: almond lids that blink for a fifth of a second every nine seconds, a dim white
with faint veins and the iris's shadow, fibres and a dark ring in the iris, a pupil that opens with the bass
(and a little less with the treble), a catchlight, and a glow and distant stars outside. The eye looks slowly
around, and towards a finger; in eye mode a touch moves the gaze only, not the world in the iris. With Dim
Flashing Lights on, the eye does not blink. Looking into Void Eye's pupil is looking down the tunnel.

**The face** (Reuben, 29 November: "Another preset idea is a full face", then "we need to build the face piece by
piece. Our original eyes, maybe the mouth works on some type of amplitude"). The face is built from parts, one at
a time, each its own function in the shader. So far: two of the original eye (`an_eye`, the same eye the eye
presets draw, smaller), side by side and looking the same way, each with the world as its iris (the right one
mirrored, so the face is symmetrical); and a mouth (`a_mouth`) that is a closed line in silence and opens with the
music's loudness (the analyser's energy; less with Dim Flashing Lights), and shut while nothing is heard, dark inside with a glow the bass
brightens. Around them it is dark, with the world faint, a glow around each part and distant stars. More parts
(brows, a nose, the outline of a head) come one at a time, as each is looked at.
Seven palettes: Spectrum, Psychedelic, Cosmos, Aurora, Ember, Ocean, Dusk.

**Cross-fades.** The director keeps the look shown and the one it is fading from, and each frame lists the
layers to draw: one, or two while fading (the old look underneath, the new over it at its opacity, eased over
2.5 seconds, 5 with Dim Flashing Lights). The renderer builds a pipeline for each world once and draws the
layers with the opacity as Metal's blend colour, so a fade between worlds costs a second pass for those
seconds only. Motion and punch blend across the fade. A new choice mid-fade fades from whichever look was
showing more.

**The Journey** (a toggle under the presets) moves to the next preset when the music changes section (the same
test that moves the hue), once the look has had 40 seconds, and after two minutes anyway. **The palette menu**
draws every preset in one palette, or each in its own.

Seven Rust tests pin the presets: a chosen preset fades in over the last; one chosen before the first frame shows
at once; a chosen palette fades in and applies to every preset; Dim Flashing Lights fades more slowly; the
Journey waits for a section after 40 seconds and moves on after two minutes, and stays put when off; a calmer
preset travels more slowly. Three more check the list: unique ids, worlds alternating and leaning on Bloom and
Tunnel, settings in range (whole petal counts), palettes within colour.

**One director for every world.** Rust's `SceneDirector` (`rust/src/scene.rs`) turns the signal layer's
features into a scene frame once a frame, so a world only decides how things look:

| Frame value | From |
|---|---|
| Bands, bass, mid, treble, energy | The features, eased (10 a second, at most 2.5 a second of change; 4 and 0.4 with Dim Flashing Lights) |
| Travel | Distance through the world: speed 0.12 + 0.9 × energy + 0.4 × bass, eased over half a second, so louder music moves you faster instead of spinning faster |
| Shockwaves | Up to four rings; a hit with an accent of at least 0.35 sends one, at most four a second, each lasting 3 seconds |
| Glow | A moment of light on a hit, fading in a quarter second, back at most three times a second |
| Hue | The palette moves on by a sixth when the loudness strays 0.18 from the last ten seconds' (a new section), at most every 8 seconds, easing over 3 seconds, plus a slow drift |

Ten Rust tests pin these: drift with nothing heard, strong hits send waves that fade, quiet ticks only glow,
fast hits are spaced out, louder travels faster, Dim Flashing Lights keeps glow under 0.15 and waves under
0.25 (also for those already on screen when it is turned on), a new section moves the palette and a steady
one barely does, every new hit counts, even the first and across a change of source (the analyser's onset
count runs on through resets), and nonsense input is harmless.

**Palettes** are cosine palettes (offset, amount, frequency and phase for each channel) that every world reads;
they are data in Rust with the presets, above.

**Built from Linux.** xtool can't compile `.metal` files, so the shaders are Metal source in
`Sources/AppHost/WorldShaders.swift`, compiled on the phone when a world opens
(`MTLDevice.makeLibrary(source:)`, the route Ollin uses). The source keeps to what Metal and GLSL share, so on
Linux it is turned into GLSL and rendered in headless Chromium for preview stills; that checks the maths, not
Metal's compiler. A shader error only shows on the phone: the Experience then says so and draws **Garden** on
Canvas for that scene, the old Mandala, Flower of Life and seed spiral together, moved by the same scene
frame; the scene picker stays, so the other worlds can still be tried.

**Adaptive quality.** Rust's `VisualGovernor` (`rust/src/visuals.rs`) decides frames a second and resolution;
Swift reports each frame's GPU time and the phone's conditions about once a second.

| Condition | Most allowed |
|---|---|
| Thermal nominal | 60 fps, full resolution |
| Fair | 60 fps, 85% |
| Serious | 30 fps, 70% |
| Critical | 20 fps, 50% |
| Low Power Mode, Reduce Motion, or nothing playing | 30 fps |

Under that ceiling, a frame that takes more than three quarters of its time on the GPU lowers resolution in 10%
steps (to 50%) before lowering the frame rate; light frames climb back, frame rate first. It waits 45 frames
between changes so the picture doesn't pump. 120 fps on ProMotion waits for the battery measurements.

**Show Performance** (the gauge button) shows frames a second, resolution, GPU time and thermal state.

## The signal layer

Reuben's review (29 November) put integration and validation before more worlds: one analyser for every
source, then scenes and presets kept apart from it. The Canvas scenes stay; Metal is one renderer among others.

**What it hears.** Rust's `SoundAnalyser` (`rust/src/signal.rs`) takes mono samples from whatever is playing and
gives, each 0 to 1:

| Feature | How |
|---|---|
| Eight bands, 40 Hz to 16 kHz, even in pitch | FFT of 1,024 samples every 512, each band against its own peak of the last few seconds (30 dB of range), so a quiet song moves as much as a loud one |
| Bass, mid, treble | Bands 1-2, 3-5 and 6-8 |
| Energy and loudness | The overall level against its recent peak: energy quick (20 ms up, 300 ms down), loudness over about a second |
| Onset and accent | Spectral flux on log magnitudes, a peak well above the median of the last half second, at least 0.1 s apart; 1 on the onset, fading in 0.15 s. Accent is its strength against recent onsets |
| Tempo, pulse rate and phase | Autocorrelation of the onset envelope over 8 seconds, 60 to 180 BPM, leaning towards 120; trusted only when the beats are regular, dropped after 2 s without. The beat follows the onsets; the pulse is the beat halved until it is at most 2 a second |

Everything runs on the sample clock, so the tests feed synthetic sound (clicks at 100, 120, 140 and 150 BPM,
tones, noise, silence) and check the answers on Linux; the same sound gives the same features however it is
split up. The methods are the published ones (Bello et al. 2005 for onsets; Davies and Plumbley 2004 and Ellis
2007 for tempo), written from the papers, not from aubio (GPL).

**Where the samples come from** (`Sources/AppHost/SoundListening.swift`). A stretch and Beats copy what their
engines' mixers play (`installTap`); every song and take gets an `MTAudioProcessingTap` on its `AVPlayerItem`.
Each copies into its own small ring, without allocating on the audio thread, and only while an Experience is
open. `SoundListener` drains them 40 times a second on a background queue into Rust; with several playing it
takes a stretch or song over Beats (Beats under music is a steady tone that would hide the music's beat), and
stays with one source through the gaps between its buffers and through a crossfade, moving on only when a
more important source plays or this one has been quiet for half a second. A new source starts the analysis
afresh. Live radio (HLS) gives the tap nothing, so its visuals drift on their own.

**What the scenes do with it.** Through the scene director (above). The pulse follows Beats when they're on, the music's beat when the analyser hears a steady one, and a
slow breath otherwise; with Dim Flashing Lights it is always the slow breath. Experience opens from Now Playing ›
More too, so ordinary playback has visuals of its own.

**Next.** Presets of your own (save the current shape, palette and feel), after Reuben has lived with these.

## Phone checks (Device Lab)

1. Start a stretch or a song, open Experience, and tap through the presets: each cross-fades in over about
   two seconds and moves with the sound; if instead a message says the worlds couldn't be built, send its text.
2. Drag a finger across a few: Bloom and Flow swirl under the finger, Tunnel's far end follows it; all settle
   after you lift it. Pick a palette from the palette menu: every preset takes it; Preset's Own puts them back.
3. **The presets with music.** With a song that has drums: louder passages move you faster, strong hits send
   rings out (not every tick). Kaleidoscope is dense and textured, Hyperspace and Starburst throw streaks,
   Nebula is deep blue with orange veins; Mandala Eye and Void Eye blink every nine seconds, look around and
   follow a finger, and the pupil opens on the bass; Star Face and Kaleido Face have two of the eye and a mouth that is shut in silence and opens wider the louder the music is.
   Which presets are the look, and which should go?
4. **The Journey.** Turn it on and leave a song with clear sections playing: after the first change of
   section past 40 seconds (or two minutes at most) it fades to the next preset, and the strip follows.
   Close and reopen Experience: the same preset, Journey and palette come back.
5. Turn on Show Performance: about 60 fps at 100% while cool (note each world's GPU time).
6. Pause the stretch: it keeps drifting, at 30 fps.
7. Turn on Low Power Mode: 30 fps.
8. **The signal layer.** Play an ordinary song with a clear beat, open Now Playing › More › Experience: the
   scenes move with the song (bass at the centre, highs at the rim) and pulse on its beat within about five
   seconds. Pause it: the picture settles into a slow drift. A quiet song moves about as much as a loud one.
9. Turn on Beats under the song: the pulse follows Beats. Turn on Dim Flashing Lights: a slow breath only,
   rings faint and no bright flashes on hits.
10. With live radio playing, open Beats › Experience (Beats off): it drifts on its own (no samples from a stream);
    nothing breaks.
11. **Benchmark (stage 1's purpose):** with a stretch playing and Tunnel (the heaviest world) showing, phone
    unplugged, note the battery percentage, leave it 30 minutes, then note the battery, whether the phone feels
    warm, the Show Performance line (fps, resolution, thermal) and whether the sound ever broke up.
