# Visual engine research

Six open-source audio-visual projects, read at source level on 29 November 2026, compared to decide how the Experience screen should grow. The base is PR #491: `Sources/AppHost/ExperienceView.swift` draws four scenes with SwiftUI `Canvas` in a 30 fps `TimelineView`, fed by the Stretcher's per-band RMS (`band_levels`, `rust/src/stretch.rs`), a sine pulse at the Beats rate (`rust/src/beats.rs`) and Swift easing (`SmoothLevels`).

## Summary

Keep #491's Canvas scenes and build the next layers in Rust. Every project studied separates three things that Soundscape now mixes in one Swift file: analysis that turns samples into a small normalised feature vector (bands, energy, onset, beat phase); mappings that turn features into scene parameters through declared, smoothed transforms; and a renderer that only draws parameters. Fosfora and Shader Playground (permissive Rust) show that split best, Butterchurn (MIT) has the best preset transitions, and Ollin (MIT) shows that Metal source compiled at runtime with `MTLDevice.makeLibrary(source:options:)` is a workable route, which lifts the Linux build constraint for later GPU scenes. projectM (LGPL) and aubio (GPL) are references for published techniques that we reimplement ourselves, never copy. V2 adds a Rust signal layer fed by any audio path plus flash and motion limits; V3 turns scenes and mappings into Rust-owned presets with transitions; V4 adds scene families; V5 adds runtime-compiled Metal with Canvas as the fallback.

## The projects

| Project | Licence (exact) | Language | Read at source level |
|---|---|---|---|
| projectM | LGPL-2.1-or-later (`COPYING`, `LICENSE.txt`) | C++, GLSL | Yes, techniques described only |
| Ollin (`eaviles/Ollin`) | MIT (`LICENSE`); bundled components keep their own (SGI B, Boost, BSD, zlib), listed in `THIRD-PARTY-NOTICES.md` | Swift, Metal | Yes |
| Butterchurn | MIT (`LICENSE`, `package.json`) | JavaScript, WebGL | Yes |
| Fosfora (`kevinraymond/fosfora`) | MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`, crate `Cargo.toml`); optional Ableton Link feature pulls in GPL `rusty_link`, kept out of release builds | Rust, wgpu, WGSL | Yes |
| aubio | GPL-3.0-or-later (`COPYING`, README) | C | Yes, techniques described only |
| Shader Playground (`chadfurman/shader-playground`) | MIT (`LICENSE`) | Rust, wgpu, WGSL | Yes |

Every repository had a licence, so none was limited to its README.

### projectM

**What it is.** The maintained reimplementation of Winamp's MilkDrop as a C++ library. LGPL, so techniques only.

**How it is built.** A preset (`MilkdropPreset/PresetFileParser.cpp`) is a state object plus expression code: init code once, per-frame code each frame (`PerFrameContext.hpp`: `zoom`, `rot`, `warp`, `decay` and the inputs `bass`, `mid`, `treb` with attenuated `_att` forms), and "per-pixel" code that really runs per vertex of a coarse grid (`PerPixelMesh.hpp`). `MilkdropPreset::RenderFrame` warps the previous frame through that mesh, draws shapes and waveforms on top, composites, and feeds the result back as next frame's input: feedback is the MilkDrop look. `Renderer/PresetTransition.hpp` and `Renderer/TransitionShaders/` mix two running presets with one of several transition shaders; `ProjectM.cpp` can hard-cut when volume jumps. `Audio/Loudness.cpp` reports three bands relative to a long-running average (so values sit near 1.0 at any loudness), rises faster than it falls, and rescales decay by frame time.

**Adapt.** Relative loudness, asymmetric attack and release, frame-rate-independent decay, feedback warping, transitions as a family, cuts on strong beats with a cooldown. **Skip.** The expression interpreter, OpenGL and the preset corpus.

### Ollin

**What it is.** A Metal creative-coding framework for Swift (macOS 26, iOS 26), after p5.js and OPENRNDR.

**How it is built.** `Sources/Ollin/Renderer/MetalRenderer+Pipelines.swift` compiles Metal source at runtime with `device.makeLibrary(source:options:)`, splicing `#include`s in by hand (`composeShaderSource`) because runtime compilation has no include path; a failed reload throws and keeps the old pipelines. `Effects/Feedback.swift` is a ping-pong texture pair for trails. `Effects/Sim.swift` has a GPU fluid (advection, vorticity confinement, Jacobi pressure; passes in `MetalRenderer+Effects.swift`) and reaction-diffusion; `Compute/` has particles and Physarum. Voronoi is in `OllinShaderLib.metal` (`ollin_vis_voronoi`); L-systems in `Geometry/LSystem.swift` and `ParametricLSystem*.swift`. `Sources/OllinAudio/AudioAnalyzer.swift` uses Accelerate FFTs, spectral flux on log magnitudes, online peak picking (local maximum, a margin over a recent mean, a refractory gap of about 120 ms), all on the sample clock so results are reproducible; `AudioPlayer.swift` taps an `AVAudioEngine` mixer.

**Adapt.** Runtime compilation (the answer to our Linux constraint), feedback, the fluid pass structure, sample-clock analysis, parametric L-systems for Tree. **Skip.** Ollin as a dependency: iOS 26 only, very large, never built with xtool.

### Butterchurn

**What it is.** MilkDrop presets in WebGL 2.

**How it is built.** `src/visualizer.js` loads a JSON preset (`baseVals` plus equation strings, see `src/blankPreset.js`) and compiles equations to WebAssembly. `src/audio/audioLevels.js` mirrors projectM's relative bands (20 to 320 Hz, to 2.8 kHz, to 11 kHz). The prize is blending in `src/rendering/renderer.js`: `mixFrameEquations` eases with a raised cosine, interpolates continuous parameters and switches discrete ones at the halfway point; per-vertex warps mix with a spatially varying weight from `src/rendering/blendPattern.js` (a plasma or radial pattern), so a new preset spreads across the screen.

**Adapt.** Cosine-eased blending, midpoint snapping of discrete parameters, spatial transitions. **Skip.** The equation runtime and WebGL.

### Fosfora

**What it is.** A Rust VJ engine with WGSL effects, particles, feedback and layers, and a headless analysis mode.

**How it is built.** `ARCHITECTURE-NOTES.md` maps it. The capture callback only fills a lock-free ring; an analysis thread cuts 512-sample hops (`crates/fosfora-app/src/audio/hop.rs`) into an 85-value feature struct (`audio/features.rs`) whose names and normalise, smooth and interpolate policies live in `audio/schema.rs`. Beats use SuperFlux onsets, autocorrelation tempo with a Kalman filter, and a phase-locked `beat_phase` (`audio/beat/`, `audio/interp.rs`). `audio/normalizer.rs` ranges features between their 5th and 95th percentiles over about four seconds with a silence gate; `audio/smoother.rs` applies per-feature attack and release. `bindings/` maps a source such as `audio.kick` to a typed target through transforms (remap, smooth, quantise, deadzone, gate, curve, clamp in `bindings/transforms.rs`), stored as JSON. Effects are `.pfx` JSON manifests (`assets/effects/aurora.pfx`) with typed, ranged inputs and documented audio mappings; `docs/AUDIO-FEATURES.md` suggests gating strobes on a confirmed tempo lock.

**Adapt.** Nearly all the data design: hop thread, feature schema, percentile normalisation, attack and release, beat phase, bindings with transforms, manifests. **Skip.** The 85-feature breadth, the egui shell and wgpu.

### aubio

**What it is.** The standard C library for onsets, tempo and pitch. GPL, so methods only.

**How it is built.** `src/spectral/specdesc.c` provides detection functions: energy, high-frequency content (bin-weighted magnitude, good for percussion), complex domain (distance from a phase-predicted spectrum, good for soft onsets), phase deviation, Kullback-Leibler and spectral flux. `src/onset/onset.c` adds adaptive whitening, a silence gate and a minimum inter-onset interval; `src/onset/peakpicker.c` low-passes the detection function and thresholds it against a moving median plus mean. `src/tempo/beattracking.c` follows Davies and Plumbley's causal beat tracker; `src/pitch/` includes YIN.

**Adapt.** HFC and complex-domain detection, median thresholding, minimum onset gaps, from the papers. **Skip.** The code.

### Shader Playground

**What it is.** A fractal flame renderer (the chaos game) with audio reactivity and interactive evolution.

**How it is built.** `flame_compute.wgsl` splats tens of millions of points per frame into a histogram with atomics; `histogram_cdf.wgsl` equalises; `playground.wgsl` tone-maps, blooms and trails. `src/genome.rs` morphs between flame genomes; `src/flam3.rs` imports `.flame` files. `src/audio.rs` is simple: three bands over a decaying rolling peak, a beat when energy exceeds 1.3 times its recent average, a 1.5 s decaying pulse. Its README rule is that audio drives colour and glow, never geometry, so shapes do not rubber-band. `src/weights.rs` and `weights.json` are a weight matrix from audio and slow noise-based time signals to parameters (`docs/audio/signal-mapping.md`).

**Adapt.** "Audio moves colour, time moves geometry", time signals beside audio ones, the weight matrix, a CPU chaos game for Canvas, long morphs. **Skip.** The taste engine, evolution and GPU atomics before V5.

## Rendering techniques worth adapting

| Technique | Seen in | Canvas now | Metal later |
|---|---|---|---|
| Feedback trails, zoom and rotate of the previous frame | projectM, Butterchurn, Ollin `Feedback` | Only faked, by redrawing recent states fainter | Ping-pong textures; the biggest single upgrade |
| Polar symmetry, kaleidoscope | Ollin, Fosfora effects | Yes, already in Mandala | Fragment shader, trivial |
| L-systems | Ollin `Geometry/LSystem.swift` | Yes: expand rules in Rust, draw segments in Swift | Not needed |
| Fractal flame (chaos game) | Shader Playground | Small point counts (tens of thousands) per frame in Rust, drawn as a point image | Compute kernel with atomics for millions of points |
| Voronoi, cellular | Ollin | Few dozen cells with SwiftUI paths | Fragment shader distance field |
| Particles | Fosfora, Ollin `Compute/Particles.swift` | A few hundred, simulated in Rust | Thousands in a compute kernel |
| Fluid (stable fluids) | Ollin `Sim.fluid` | No | Advect, curl, pressure passes at reduced resolution |
| Preset transitions | projectM, Butterchurn | Crossfade two scenes or a radial mask | Transition shaders |

**The Linux constraint.** xtool cannot compile `.metal` files into a `.metallib`. Ollin shows the way round: ship shader source as a string or bundled text file, call `makeLibrary(source:options:)` once off the main thread, cache the library, and fall back to the Canvas scene if it throws. The caveats, also visible in Ollin, are no `#include` path (concatenate sources ourselves) and errors only at runtime, so every shader needs a phone check. The Swift host (`MTKView` or `CAMetalLayer` in a `UIViewRepresentable`) compiles with xtool as normal. SwiftUI's `.colorEffect` and `.layerEffect` take a `ShaderLibrary` of compiled `[[stitchable]]` functions, not source, so they stay out of reach unless a metallib is built on a Mac.

## Audio-analysis features to add in Rust

A new module, say `rust/src/signal.rs`, owns an `Analyser` that accepts interleaved samples from any source and publishes one small record per frame:

| Feature | Method | Source of the idea |
|---|---|---|
| `bands` (8 to 12, log-spaced) | FFT of 1,024 or 2,048 samples, summed per band, log-compressed | All |
| `bass`, `mid`, `treble` | Groups of bands | projectM, Butterchurn |
| `energy` | RMS, smoothed with attack about 20 ms and release about 300 ms | Fosfora smoother |
| Normalisation | Percentile range (P5 to P95) over about four seconds, silence gated to 0 | Fosfora normaliser |
| `onset` (0 to 1) | Spectral flux on log magnitudes, half-wave rectified, peak-picked against a moving median plus margin, minimum gap 100 to 120 ms | Ollin, aubio (method only) |
| `accent` | Onset strength relative to recent onsets, for stronger beats | Fosfora `beat_strength` |
| `tempo`, `beat_phase` | Autocorrelation of the onset envelope within 60 to 180 BPM, then a phase-locked ramp; or exactly the Beats rate when Beats is on | Fosfora, aubio beat tracker (method only) |

Work on the sample clock, like Ollin and Fosfora, so tests can feed a synthetic signal (clicks at 120 BPM, a sine sweep) and assert exact onsets and tempo on Linux with `cargo test`. Use `rustfft` (MIT or Apache-2.0).

**Where the samples come from.** The visuals must not depend on Stretch.

- **Stretch.** `Stretcher::next_block` already holds the samples; it can feed the analyser directly in Rust, and `band_levels` remains as a cheap per-band source.
- **Beats.** The beat rate is known exactly, so `beat_phase` comes from the settings, not detection.
- **Ordinary playback.** Songs and takes use `AVPlayer` (`TakePlayer.swift`, `LivePlayer.swift`). Attach an `MTAudioProcessingTap` through an `AVAudioMix` on the `AVPlayerItem`; its callback gets each buffer on the audio thread. Taps work for file playback but not reliably for HTTP Live Streaming, so live radio may get no samples and falls back to time-driven drift. The alternative, moving file playback to `AVAudioEngine` with `installTap(onBus:)` as `StretchPlayer.swift` does, is easier to tap but means rebuilding gapless playback. Start with the processing tap.
- **Threading.** Never call across UniFFI from the real-time callback. Copy into a ring buffer; a utility queue drains it into `Analyser::push(samples)` about 40 times a second; the view reads `Analyser::frame()` once per drawn frame.

## A reusable scene and preset architecture

```
samples ─▶ Analyser (Rust) ─▶ Features ─▶ Mappings (Rust) ─▶ SceneParams ─▶ Scene (Swift Canvas or Metal)
                                time ─┘     smoothing, limits      transitions
```

- **Scene** is geometry only. It declares named parameters with ranges (for Spiral: `zoom`, `spin`, `dot_size`, `hue`, `brightness`, `symmetry`) and draws whatever values it is given. It never reads audio, as in Fosfora's `.pfx` manifests.
- **Mapping** connects a source (`bass`, `onset`, `beat_phase`, `time_slow`) to a scene parameter through a short transform chain: remap, curve, smooth (attack and release), gate, clamp. Examples: bass to zoom, treble to hue shift, onset to brightness kick, beat phase to rotation. Following Shader Playground, delicate scenes map audio to colour and glow and let time move geometry.
- **Smoothing** happens in Rust per mapping, independent of frame rate (coefficient `1 - exp(-dt / tau)`), replacing `SmoothLevels`.
- **Preset** is Rust-owned data, serialised as JSON or TOML in the app bundle and exposed as UniFFI records: an id, a title, a scene kind, base parameter values, a list of mappings, a palette, and flags such as `contains_flashes`. Rust tests validate every preset.
- **Transitions.** Changing preset blends parameters over two to four seconds with a raised-cosine ease, snapping discrete parameters (scene kind, symmetry count) at the midpoint, as Butterchurn does. Between different scene kinds, draw both and crossfade, or use a radial mask. Automatic changes can follow the music (a strong accent after at least 30 seconds), with a cooldown, as projectM's hard cut does.

## Accessibility

- **Reduce Motion.** #491 slows time to a fifth. Go further: when Reduce Motion is on, the Rust mapping layer caps rotation and zoom rates, disables beat-driven scale jumps, makes onsets change colour only, and uses crossfades instead of moving transitions.
- **Dim Flashing Lights.** iOS 17 added this setting; SwiftUI reads it as `@Environment(\.accessibilityDimFlashingLights)` (used in #491) and the Accessibility framework as `AXPrefersFlashingLightsDimmed()`. Whatever the switch says, Soundscape should always enforce a flash limiter, and tighten it when the setting is on.
- **Flash limiter.** WCAG 2.3.1 (Three Flashes or Below Threshold) fails anything that flashes more than three times in any one second. Enforce it in Rust on the final brightness parameter: count a flash as an opposing pair of luminance changes of 10 per cent or more of maximum relative luminance (the WCAG general flash definition), and once two have happened in the trailing second, clamp changes so a third cannot. Treat saturated red more strictly, as WCAG does. With Dim Flashing Lights on, halve the allowed change and slow brightness attack to at least 150 ms.
- Keep the existing VoiceOver label, Close action and identifiers (`experience.close`, `experience.scene`); add one per new control.

## Licensing and attribution

| Project | What we may do | Attribution |
|---|---|---|
| projectM | Ideas only; statically linked LGPL code in an iOS app brings relinking duties that are hard to meet | A "techniques inspired by" line in `docs/stretch.md` is courteous, not required |
| Ollin | MIT: adapt with the notice; its bundled libraries keep their own licences | Keep the MIT notice in any adapted file and in the app's acknowledgements |
| Butterchurn | MIT; MilkDrop presets (`butterchurn-presets`) have many authors and unclear licences, so ship none | MIT notice if code is adapted |
| Fosfora | MIT or Apache-2.0 at our choice: adapt freely; avoid the GPL Link feature | Notice in adapted files and acknowledgements |
| aubio | GPL-3.0: no code, no linking; implement from the papers (Bello et al. 2005 onset tutorial, Davies and Plumbley 2004, de Cheveigné and Kawahara 2002 for YIN) | Cite the papers in comments |
| Shader Playground | MIT: adapt freely; `.flame` files under `genomes/flames` may have their own authors | Notice if code is adapted |

## Staged roadmap

**Reuben's decisions (29 November, 00:26).** Soundscape's visuals are **both** a generative art studio and a music visualiser: beautiful with the music paused, shaped by touch, driven by the sound when it plays. Performance is **adaptive**: quality scales to the iPhone's hardware and temperature. Ollin is a source of techniques, not a dependency (it is alpha and needs macOS 26 and Swift 6.3 to develop). His stages, which replace V4 and V5 below in order: (1) a native Metal prototype on the iPhone, benchmarked for battery, heat and sustained frame rate; (2) three polished worlds, fluid, fractal and particle; (3) the audio analysis connected to their parameters; (4) touch, palettes and saved presets; (5) still images, recordings and seamless loops; (6) more advanced 3D, simulations and effects. The signal layer (V2) and presets (V3) below feed stages 3 and 4.


1. **V1: finish #491 on a phone.** On the iPhone with Device Lab, open Experience from Stretch and Beats and check each scene follows the sound smoothly at 30 fps, keeps the screen awake, and behaves with Reduce Motion and VoiceOver. This proves the Canvas baseline holds its frame rate.
2. **V2: signal layer and accessibility.** Add `signal.rs` (bands, energy, onset, accent, beat phase, normalisation, smoothing) with synthetic-signal tests; feed it from the Stretcher, Beats settings and an `MTAudioProcessingTap` on ordinary playback; add the flash limiter and stronger Reduce Motion handling. Scenes read features instead of raw `band_levels`. Phone run proves the tap works on files and degrades on radio.
3. **V3: presets and mappings.** Move the four scenes to declared parameters, add Rust preset data with mappings and transitions, and let the person pick presets rather than scenes. Everything except drawing is testable on Linux.
4. **V4: new families on Canvas.** L-system gardens, a CPU fractal flame at modest point counts, Voronoi cells and a few hundred particles, each as presets.
5. **V5: Metal for heavy scenes.** An `MTKView` host with runtime-compiled shader source: feedback trails, fluid, a GPU flame. Each Metal scene has a Canvas fallback used when compilation fails or the device is too slow.

Video export (recording a scene with its sound) is deliberately later, after V5, since it needs an offline render path that drives the analyser from the file rather than in real time.
