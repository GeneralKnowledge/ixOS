# Visual engine

Soundscape's visuals are a pocket generative art studio that is also a music visualiser: beautiful with the
music paused, shaped by touch, and driven by the sound when it plays. Reuben chose that, and **adaptive
performance** (quality follows the iPhone's hardware and temperature), on 29 November 2026. The research behind
it is [visual-engine-research.md](visual-engine-research.md); the Canvas scenes it grows from are the Experience
in [stretch.md](stretch.md).

## Stages (Reuben, 29 November)

| Stage | Deliverable | State |
|---|---|---|
| 1 | A native Metal prototype on the iPhone, measured for battery, heat and sustained frame rate | Built: the **Flow** world, below. Not yet compiled or run |
| 2 | Three polished worlds: fluid, fractal and particle | |
| 3 | The audio analysis connected to their parameters (Rust signal layer: onsets, energy, beat phase) | |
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

`visual_signals` (Rust) turns the stretch's band levels into bass, mid, treble and energy; Swift eases them with
the same limit on how fast they may change as the Canvas scenes (slower with Dim Flashing Lights). Ordinary
playback doesn't feed the visuals yet: that is stage 3's signal layer.

**Show Performance** (the gauge button) shows frames a second, resolution, GPU time and thermal state.

## Phone checks (Device Lab)

1. Start a stretch, open Experience, pick **Flow**: the field appears within a second and moves with the sound;
   if instead a message says the world couldn't be built, send its text.
2. Drag a finger across it: the field swirls under the finger and settles after you lift it.
3. Turn on Show Performance: about 60 fps at 100% while cool.
4. Pause the stretch: it keeps drifting, at 30 fps.
5. Turn on Low Power Mode: 30 fps.
6. **Benchmark (stage 1's purpose):** with a stretch and Flow playing, phone unplugged, note the battery
   percentage, leave it 30 minutes, then note the battery, whether the phone feels warm, the Show Performance
   line (fps, resolution, thermal) and whether the sound ever broke up.
