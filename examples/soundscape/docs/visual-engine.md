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
| 4 | Touch, palettes and saved presets | Touch (swirl, steer) and four palettes built; saved presets not yet |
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

**Palettes** (Spectrum, Ember, Ocean, Dusk) are cosine palettes that every world reads, picked under the
scenes: the first piece of keeping presets apart from scenes. A full preset (a scene's own mappings and
palette as data, crossfades between presets) is still to come.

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

**Next.** Presets as data (each scene's mappings and palette), with crossfades between them.

## Phone checks (Device Lab)

1. Start a stretch or a song, open Experience, and try **Bloom**, **Flow** and **Tunnel**: each appears within a
   second and moves with the sound; if instead a message says a world couldn't be built, send its text.
2. Drag a finger across each: Bloom and Flow swirl under the finger, Tunnel's far end follows it; all settle
   after you lift it. Try each palette.
3. **The worlds with music.** With a song that has drums: louder passages move you faster through Bloom and
   Tunnel, strong hits send rings out (not every tick), and the palette shifts when the song changes section.
   Does it feel richer than before? Which world is best, and which palette?
4. Turn on Show Performance: about 60 fps at 100% while cool (note each world's GPU time).
5. Pause the stretch: it keeps drifting, at 30 fps.
6. Turn on Low Power Mode: 30 fps.
7. **The signal layer.** Play an ordinary song with a clear beat, open Now Playing › More › Experience: the
   scenes move with the song (bass at the centre, highs at the rim) and pulse on its beat within about five
   seconds. Pause it: the picture settles into a slow drift. A quiet song moves about as much as a loud one.
8. Turn on Beats under the song: the pulse follows Beats. Turn on Dim Flashing Lights: a slow breath only,
   rings faint and no bright flashes on hits.
9. With live radio playing, open Beats › Experience (Beats off): it drifts on its own (no samples from a stream);
   nothing breaks.
10. **Benchmark (stage 1's purpose):** with a stretch playing and Tunnel (the heaviest world) showing, phone
    unplugged, note the battery percentage, leave it 30 minutes, then note the battery, whether the phone feels
    warm, the Show Performance line (fps, resolution, thermal) and whether the sound ever broke up.
