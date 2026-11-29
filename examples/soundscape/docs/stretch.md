# Stretch: songs slowed into ambient sound

Reuben's idea, 28 November 2026: stretch a song by up to about 1000× to make ambient sound, as PaulStretch
does. Built the same night: Now Playing › More › **Stretch**.

## What it does

Any song Now Playing shows can be stretched from 2× to 10,000×, with its pitch kept. At 1000× a three-minute
song lasts about 50 hours, so nothing is rendered ahead: the song is decoded once and the stretch is rendered a
fifth of a second at a time while it plays.

| Control | Choices | What it changes |
|---|---|---|
| Stretch | 2×, 4×, 8×, 20×, 50×, 100×, 300×, 1,000×, 3,000×, 10,000× | How many times longer the song lasts. The footer says how long that is ("about 50 h"). |
| Texture | Detailed, Classic, Dreamy, Endless | The longest window (0.4 s, 1.5 s, 3 s, 6 s): short keeps more of the song's movement, long blurs it into one tone. |
| Sound | Crisp (NessStretch), Soft (PaulStretch) | Crisp splits the sound into bands so cymbals and voices stay clear; Soft blurs every frequency alike. |
| Loop for Ever | on/off | Starts again from the top at the end of the song. |
| Place in the song | slider | Moves the stretch to another part of the song; the sound already playing fades into it. |

Every setting changes the sound while it plays. The music and live radio pause while a stretch plays, and
either starting again ends it. The stretch shows on the lock screen (title, "Stretched 1,000×", artwork) with
play and pause, and follows calls, Siri and unplugged headphones like the music player.

A song that isn't downloaded is fetched once into the caches folder (only the song being stretched is kept).

## How it works

Two published techniques, both written from their published descriptions in
[`rust/src/stretch.rs`](../rust/src/stretch.rs). No code was read or copied, and no dependency was added (the
crate has its own small FFT).

- **PaulStretch** (Nasca Octavian Paul, who released the algorithm into the public domain): take a window of the
  song, keep how loud each frequency is, give every frequency a random phase, turn it back into sound, and lay the
  windows a quarter of a window apart. The song is read forward by a quarter window divided by the stretch factor.
  The random phases turn the timing into a smooth tone while keeping the song's colour.
- **NessStretch** (Alex Ness, Jem Altieri, Sam Pluta; their TimeStretch repository states no licence, so it was
  not read): the same, but in up to nine frequency bands, an octave each, with each band's window half the one
  below it. At 44.1 kHz with the Classic texture the bands are their published layout, 65,536 samples below 86 Hz
  down to 256 samples above 11 kHz. The default.

Details that matter:

- Windows are Hann-shaped before and after. With random phases the windows add by power, not amplitude, so the
  output is scaled by 1/0.75 to keep the song as loud as it was (tested: a tone stays within ±20% of its level).
- All channels share each window's random phases, so the stereo picture holds; channels go through the FFT in
  pairs (left as the real part, right as the imaginary), which halves the work.
- A smooth limiter keeps every sample under 0.98 without clicks.
- Rendering runs on its own queue; about 1.5 s is queued on an `AVAudioPlayerNode` ahead of what you hear.
  Ten seconds of nine-band stereo at 1000× renders in about 6 s in an unoptimised Linux test build; the app's
  Rust is optimised.

Rust owns the stretching (`Stretcher`: `append`, `finish_input`, `next_block`, `set_settings`, `seek`). Swift
decodes with `AVAudioFile`, plays with `AVAudioEngine` and draws the screen (`StretchPlayer.swift`,
`StretchView.swift`).

## Trying a setting on the computer

The same engine runs on Linux, on a WAV file:

```bash
cd examples/soundscape/rust
ffmpeg -i song.mp3 song.wav
cargo run --release --example stretch_wav -- song.wav out.wav 1000 10          # 10 minutes of 1000×, Crisp
cargo run --release --example stretch_wav -- song.wav out.wav 50 10 single 0.4  # Soft, 0.4 s window
```

## Phone checks (Device Lab)

1. Play a downloaded song, open Now Playing › More › Stretch, keep 8×, Start Stretching: sound starts within a
   couple of seconds, the music shows paused, and the song is recognisable but slowed and smooth.
2. Change Stretch to 1,000× while it plays: within about two seconds it becomes a slowly changing tone.
3. Switch Sound between Crisp and Soft, and Texture through all four: each changes the sound without a click
   or a stop.
4. Drag Place in the song to the middle: the sound moves there.
5. Lock the phone: it keeps playing, the lock screen says "Stretched 1,000×", and pause/play work there.
6. Stretch a song that isn't downloaded (a Jamendo song): it is fetched, then plays.
7. Back in the app, press play on the music: the stretch stops and the music plays.
8. Start a stretch, then tune in to a live station: the stretch stops and the station plays.

## Next stages (Reuben, 28 November)

Ideas he raised the same night; each its own PR once the stretch passes on the phone.

1. **Beats** (built, the PR after Stretch). Binaural beats as sounds he likes (no wellness claims): the left ear
   hears the base tone, the right ear the base plus the beat (200 Hz and 210 Hz give a 10 Hz pulse). Base tones
   100, 136.1, 200, 432, 528, 741 Hz; beats Delta 2, Theta 6, Alpha 10, Beta 18, Gamma 40 Hz; a volume. Rust
   `rust/src/beats.rs` makes the tones (every change glides, start and stop fade); `BeatsPlayer.swift` plays them
   on their own engine, so they go on alone, under a stretch or under a song. Open from the Listen tab's
   waveform button or Now Playing › More › Beats.
   Phone checks: (a) with headphones, Play Beats: a soft tone that pulses; (b) change Base Tone and Beat while
   it plays: they glide, no click; (c) start a stretch or a song: beats keep going underneath; (d) Stop Beats
   fades out. Not yet: beats on the lock screen, and picking up again after a call.
2. **Experience** (built, the PR after Beats; Reuben 29 November: "an entire experience"). Full-screen live
   visuals moved by the sound, opened from Stretch or Beats › Experience. Three GPU worlds (Bloom, Flow,
   Tunnel; `docs/visual-engine.md`) replaced the first four Canvas scenes (Spiral, Flower, Mandala, Tree) after
   Reuben found them too basic; Canvas now draws Garden (Mandala, Flower of Life and the seed spiral in one)
   only if Metal can't build the worlds. Thirteen presets (a world, a palette and settings, as data in Rust)
   cross-fade into each other, and the Journey moves from one to the next as the music changes section.
   Rust's signal layer (`SoundAnalyser`, `docs/visual-engine.md`) hears
   a stretch, Beats, songs and takes (not live radio, whose stream gives no samples: it drifts on its own)
   and gives each band's level, so bass moves the centre and highs the rim; scenes pulse with the music's
   beat, or with Beats when they're on. Also from Now Playing › More › Experience.
   The screen stays awake. Tap to hide the controls.
   Gentle on the eyes: the pulse never runs faster than 2 Hz (a fast beat is halved until it fits, so the
   picture stays in time without flickering; WCAG 2.3.1 allows three flashes a second), and levels can change
   only so fast, which caps how quickly the picture brightens. With **Dim Flashing Lights** on, brightness
   changes are slowed further and the pulse becomes a slow breath. **Reduce Motion** slows travel to a fifth.
   With Reduce Motion, Low Power Mode or nothing playing the worlds draw at most 30 frames a second (Garden, the
   Canvas fallback, 15 and 10); iOS stops drawing in the background.
   Phone checks: (e) start a stretch, open Experience: each scene moves with the sound and changes smoothly
   between scenes; (f) with Beats on, the picture pulses in time with the beat, never flickers, even at
   Gamma; (g) the phone doesn't lock while it shows; (h) with Dim Flashing Lights on (Settings › Accessibility
   › Motion), brightness only drifts; (i) leave it on for 30 minutes with a stretch: the sound doesn't break
   up, the phone isn't hot, and Settings › Battery shows how much it used.

   **Reuben's review (29 November).** A strong direction: Soundscape as something you experience, not only
   listen to. Keep #491 focused and get it running on the phone. Then, in order: (1) a better visual engine,
   transients and onsets, a smoothed overall energy, and these accessibility and power controls; (2) presets,
   with the scene kept separate from the audio response (the same fractal with bass on zoom, or treble on
   colour, or the beat on rotation), palettes, motion and sensitivity; (3) more families: fractal worlds
   (Julia, Mandelbrot, zooms) and fluids and particles, alongside the organic and sacred-geometry scenes;
   (4) Metal for the heavy scenes, with a simpler fallback. The visuals must not stay tied to Stretch:
   ordinary playback should drive them too. Saving videos and lots of extra effects wait until the live
   experience is excellent. Later, Experience may become its own part of the app (Listen, Experience,
   Create, Discover). References he picked to study, not port: projectM and Butterchurn (MilkDrop presets
   and transitions), Ollin (Swift and Metal), Fosfora (particles, fluids), aubio (onsets and beats), Shader
   Playground (fractals); the study of their source is `visual-engine-research.md`, in its own docs PR.
3. **Spatial.** Each NessStretch band placed in its own direction around the listener, drifting slowly (the bass
   centred, the high bands circling). For true direction on headphones, the bands go through Apple's
   `AVAudioEnvironmentNode` (HRTF; head tracking with AirPods) rather than our own spatialiser.
4. **Tune to 432.** A retune of about −32 cents (432/440) on any stretch, with Apple's `AVAudioUnitTimePitch`.

Also later: keep the last settings across launches (Rust settings, like speed), and show a stretch in the
mini-player.
