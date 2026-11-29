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
| 2 | Three polished worlds: fluid, fractal and particle | |
| 3 | The audio analysis connected to their parameters (Rust signal layer: onsets, energy, beat phase) | Signal layer built (below), moved forward by Reuben's review of 29 November: integration before more worlds. Not yet run on the phone |
| 4 | Touch, palettes and saved presets | |
| 5 | Still images, recordings and seamless loops | |
| 6 | More advanced 3D, simulations and effects | |

Ollin is a source of techniques, not a dependency: it is alpha and its development needs macOS 26 and Swift 6.3.

## Stage 1: the Flow world

Experience › **Flow** (the fifth scene). A colour field warped through layered noise (domain warping), drawn by
one fragment shader over the whole screen:

| Sound or touch | What it changes |
|---|---|
| Bass | How far the field is warped |
| Mid | Detail (more noise layers) |
| Treble | Colour shift, and light along the ridges |
| Energy | Overall brightness |
| Beats | A gentle breath in time (halved until at most 2 Hz) |
| A finger | Swirls the field where it is; the swirl fades after it lifts |

With nothing playing it keeps drifting slowly, so it is a picture in its own right.

**Built from Linux.** xtool can't compile `.metal` files, so the shader is Metal source in
`Sources/AppHost/MetalWorld.swift` (`FlowShader.source`), compiled on the phone when Flow opens
(`MTLDevice.makeLibrary(source:)`, the route Ollin uses). A shader error only shows on the phone: the
Experience then says so and draws Spiral instead.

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

Flow reads the signal layer's bass, mid, treble and energy (an onset adds a moment of light to the ridges);
Swift eases them with the same limit on how fast they may change as the Canvas scenes (slower with Dim Flashing
Lights).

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

**What the scenes do with it.** The Canvas scenes draw the eight bands; Flow reads bass, mid, treble and
energy. The pulse follows Beats when they're on, the music's beat when the analyser hears a steady one, and a
slow breath otherwise; with Dim Flashing Lights it is always the slow breath. Experience opens from Now Playing ›
More too, so ordinary playback has visuals of its own.

**Next.** Scenes and presets kept apart from the signal layer (a scene's geometry, its mappings from features,
palette and motion as separate parts), then the stage 2 worlds.

## Phone checks (Device Lab)

1. Start a stretch, open Experience, pick **Flow**: the field appears within a second and moves with the sound;
   if instead a message says the world couldn't be built, send its text.
2. Drag a finger across it: the field swirls under the finger and settles after you lift it.
3. Turn on Show Performance: about 60 fps at 100% while cool.
4. Pause the stretch: it keeps drifting, at 30 fps.
5. Turn on Low Power Mode: 30 fps.
6. **The signal layer.** Play an ordinary song with a clear beat, open Now Playing › More › Experience: the
   scenes move with the song (bass at the centre, highs at the rim) and pulse on its beat within about five
   seconds. Pause it: the picture settles into a slow drift. A quiet song moves about as much as a loud one.
7. Turn on Beats under the song: the pulse follows Beats. Turn on Dim Flashing Lights: a slow breath only.
8. With live radio playing, open Beats › Experience (Beats off): it drifts on its own (no samples from a stream);
   nothing breaks.
9. **Benchmark (stage 1's purpose):** with a stretch and Flow playing, phone unplugged, note the battery
   percentage, leave it 30 minutes, then note the battery, whether the phone feels warm, the Show Performance
   line (fps, resolution, thermal) and whether the sound ever broke up.
