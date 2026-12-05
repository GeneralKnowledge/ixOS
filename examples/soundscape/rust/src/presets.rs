//! The Experience's presets, as data (`docs/visual-engine.md`). A preset
//! is a world (how the picture is made), a palette (its colours), a shape
//! (the world's own settings) and a feel (how far the music moves it).
//! Keeping these apart from the worlds lets one world give many looks,
//! lets the scene director cross-fade between them, and lets the Journey
//! move from one to the next as the music changes section.
//!
//! The list leans on Bloom and Tunnel, the two worlds Reuben liked best
//! on the phone (29 November), with Flow kept for the nebula.

/// How a picture is made: one fragment shader each (`WorldShaders.swift`).
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SceneWorld {
    /// A kaleidoscope of petal rings with the Flower of Life over it.
    Bloom,
    /// Colour fields warped through noise.
    Flow,
    /// A flight down a tunnel with fractal walls.
    Tunnel,
}

/// The colours a world is drawn in: cosine palettes (Iñigo Quilez),
/// offset + amount × cos(2π(frequency × t + phase)), per channel.
#[derive(uniffi::Enum, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ScenePalette {
    #[default]
    Spectrum,
    Ember,
    Ocean,
    Dusk,
    /// Greens, blues and violets.
    Aurora,
    /// Saturated magentas, golds and turquoise, for the kaleidoscopes.
    Psychedelic,
    /// Deep blue with orange lights, for the nebula.
    Cosmos,
}

/// Every palette, in the order the palette menu lists them.
pub const PALETTES: [ScenePalette; 7] = [
    ScenePalette::Spectrum,
    ScenePalette::Psychedelic,
    ScenePalette::Cosmos,
    ScenePalette::Aurora,
    ScenePalette::Ember,
    ScenePalette::Ocean,
    ScenePalette::Dusk,
];

impl ScenePalette {
    /// Offset, amount, frequency and phase, three channels each.
    pub fn terms(self) -> [f64; 12] {
        match self {
            Self::Spectrum => [0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0, 0.0, 0.33, 0.67],
            Self::Ember => [0.55, 0.4, 0.3, 0.45, 0.4, 0.3, 1.0, 1.0, 1.0, 0.0, 0.1, 0.2],
            Self::Ocean => [0.2, 0.4, 0.6, 0.2, 0.3, 0.4, 1.0, 1.0, 1.0, 0.0, 0.1, 0.2],
            Self::Dusk => [0.8, 0.5, 0.4, 0.2, 0.4, 0.2, 2.0, 1.0, 1.0, 0.0, 0.25, 0.25],
            Self::Aurora => [
                0.3, 0.55, 0.55, 0.3, 0.45, 0.4, 1.0, 1.0, 1.0, 0.55, 0.15, 0.75,
            ],
            Self::Psychedelic => [
                0.6, 0.45, 0.6, 0.45, 0.5, 0.4, 1.0, 1.4, 1.0, 0.0, 0.2, 0.55,
            ],
            Self::Cosmos => [
                0.08, 0.18, 0.42, 0.08, 0.2, 0.42, 1.0, 1.0, 1.0, 0.5, 0.5, 0.55,
            ],
        }
    }
}

/// A world's own settings. Each world reads them its own way
/// (`docs/visual-engine.md` lists them); all are 0 to 1 except
/// `symmetry`, a count, and `density`, a scale around 1.
#[derive(uniffi::Record, Clone, Copy, Debug, PartialEq)]
pub struct SceneShape {
    /// Bloom: petals in a ring. Tunnel: sides (under 3 is round). Flow:
    /// mirror folds (under 2 is none).
    pub symmetry: f64,
    /// Bloom: rings. Tunnel: ribs. Flow: how far in the field is seen.
    pub density: f64,
    /// Bloom: fractal texture in the petals. Tunnel: the fractal's shape.
    /// Flow: how far the field warps.
    pub detail: f64,
    /// The light behind or around the world: Bloom's field, Tunnel's
    /// glowing walls, Flow's veins and stars.
    pub haze: f64,
    /// Fine streaks of light flying out from the centre.
    pub streaks: f64,
    /// 1 draws the world as the iris of an eye (lids, a white, a pupil
    /// that opens with the bass, a blink); 0 draws it as it is.
    pub eye: f64,
    /// 1 draws a face built from parts: two of the eye, with the world as
    /// their irises, and a mouth that opens with the music's loudness.
    pub face: f64,
}

/// One look: a world, its palette, its shape and how the music moves it.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ScenePreset {
    pub id: String,
    pub name: String,
    pub world: SceneWorld,
    pub palette: ScenePalette,
    pub shape: SceneShape,
    /// How fast the music carries you through, around 1.
    pub motion: f64,
    /// How strongly hits show (glow and shockwaves), around 1.
    pub punch: f64,
}

/// The presets, in the order the Journey visits them, which alternates
/// the worlds so each step is a real change.
#[uniffi::export]
pub fn scene_presets() -> Vec<ScenePreset> {
    use ScenePalette::*;
    use SceneWorld::*;
    let preset = |id: &str,
                  name: &str,
                  world,
                  palette,
                  (symmetry, density, detail, haze, streaks, eye, face),
                  motion,
                  punch| ScenePreset {
        id: id.into(),
        name: name.into(),
        world,
        palette,
        shape: SceneShape {
            symmetry,
            density,
            detail,
            haze,
            streaks,
            eye,
            face,
        },
        motion,
        punch,
    };
    #[rustfmt::skip]
    let presets = vec![
        preset("lotus", "Lotus", Bloom, Spectrum, (12.0, 1.0, 0.4, 0.5, 0.0, 0.0, 0.0), 1.0, 1.0),
        preset("hyperspace", "Hyperspace", Tunnel, Spectrum, (0.0, 1.0, 0.4, 0.6, 0.8, 0.0, 0.0), 1.4, 1.2),
        preset("kaleidoscope", "Kaleidoscope", Bloom, Psychedelic, (8.0, 1.3, 1.0, 0.7, 0.0, 0.0, 0.0), 0.8, 1.0),
        preset("nebula", "Nebula", Flow, Cosmos, (0.0, 0.8, 0.5, 1.0, 0.3, 0.0, 0.0), 0.6, 0.8),
        preset("hex-corridor", "Hex Corridor", Tunnel, Aurora, (6.0, 1.2, 0.6, 0.5, 0.2, 0.0, 0.0), 1.0, 1.0),
        preset("rose-window", "Rose Window", Bloom, Dusk, (16.0, 1.4, 0.8, 0.4, 0.0, 0.0, 0.0), 0.9, 1.0),
        preset("lava-tube", "Lava Tube", Tunnel, Ember, (0.0, 0.8, 0.2, 0.8, 0.0, 0.0, 0.0), 0.8, 1.0),
        preset("starburst", "Starburst", Bloom, Cosmos, (10.0, 0.9, 0.3, 0.8, 1.0, 0.0, 0.0), 1.1, 1.1),
        preset("prism", "Prism", Flow, Psychedelic, (6.0, 1.0, 0.7, 0.6, 0.0, 0.0, 0.0), 0.8, 1.0),
        preset("frost", "Frost", Bloom, Ocean, (6.0, 0.9, 0.6, 0.5, 0.3, 0.0, 0.0), 0.7, 0.8),
        preset("deep-dive", "Deep Dive", Tunnel, Ocean, (8.0, 0.7, 0.9, 0.7, 0.4, 0.0, 0.0), 0.6, 0.8),
        preset("mandala-eye", "Mandala Eye", Bloom, Psychedelic, (12.0, 1.3, 1.0, 0.6, 0.0, 1.0, 0.0), 0.7, 0.9),
        preset("void-eye", "Void Eye", Tunnel, Cosmos, (0.0, 1.0, 0.5, 0.8, 0.5, 1.0, 0.0), 0.9, 0.9),
        preset("star-face", "Star Face", Flow, Cosmos, (0.0, 0.8, 0.5, 1.0, 0.4, 0.0, 1.0), 0.6, 0.8),
        preset("kaleido-face", "Kaleido Face", Bloom, Psychedelic, (8.0, 1.2, 1.0, 0.6, 0.0, 0.0, 1.0), 0.7, 0.9),
    ];
    presets
}

/// Every palette, in menu order.
#[uniffi::export]
pub fn scene_palettes() -> Vec<ScenePalette> {
    PALETTES.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn presets_are_unique_and_lean_on_bloom_and_tunnel() {
        let presets = scene_presets();
        let ids: HashSet<_> = presets.iter().map(|p| p.id.clone()).collect();
        assert_eq!(ids.len(), presets.len());
        let count = |w| presets.iter().filter(|p| p.world == w).count();
        assert!(count(SceneWorld::Bloom) + count(SceneWorld::Tunnel) > 2 * count(SceneWorld::Flow));
        // The Journey never stays in one world from one preset to the next.
        for pair in presets.windows(2) {
            assert_ne!(
                pair[0].world, pair[1].world,
                "{} then {}",
                pair[0].id, pair[1].id
            );
        }
    }

    #[test]
    fn settings_stay_in_range() {
        for p in scene_presets() {
            let s = p.shape;
            assert!((0.0..=16.0).contains(&s.symmetry), "{}", p.id);
            assert!((0.5..=2.0).contains(&s.density), "{}", p.id);
            for v in [s.detail, s.haze, s.streaks, s.eye, s.face] {
                assert!((0.0..=1.0).contains(&v), "{}", p.id);
            }
            assert!((0.5..=1.5).contains(&p.motion) && (0.5..=1.5).contains(&p.punch));
            // Bloom's petals need a whole number of them, at least three.
            if p.world == SceneWorld::Bloom {
                assert!(s.symmetry >= 3.0 && s.symmetry.fract() == 0.0, "{}", p.id);
            }
        }
    }

    #[test]
    fn palettes_stay_in_colour() {
        for palette in PALETTES {
            let k = palette.terms();
            for c in 0..3 {
                // Bright enough to see, never far past white (a dark
                // low end is clipped to black, which the cosmos wants).
                assert!((0.0..=1.0).contains(&k[c]), "{palette:?}");
                assert!(k[c] + k[3 + c] <= 1.1, "{palette:?}");
            }
        }
    }
}
