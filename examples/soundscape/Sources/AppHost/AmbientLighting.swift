// Ambient lighting for glass surfaces: the colours, levels and treatments
// the Lighting Lab draws (LightingLab.swift). Foundation only, so the rules
// are tested on Linux; SwiftUI draws them.
//
// In Soundscape first (docs/ambient-lighting.md). It moves to ForgeUI only
// after it holds up on real Soundscape screens and a second app needs it.

import Foundation
import Observation

/// The five ways light falls on a glass surface. They share one palette and
/// one intensity, so a surface never animates its own colours.
public enum LightingTreatment: String, CaseIterable, Hashable, Sendable {
    /// Fine coloured light along the edge.
    case edge
    /// Diffused light behind the surface.
    case glow
    /// A very restrained shift of colour across the surface.
    case iridescence
    /// A soft highlight that makes the surface feel dimensional.
    case reflection
    /// The artwork's colour tinting the glass and spilling from the artwork.
    case content

    public var title: String {
        switch self {
        case .edge: "Edge Illumination"
        case .glow: "Ambient Glow"
        case .iridescence: "Iridescence"
        case .reflection: "Surface Reflection"
        case .content: "Content-Derived Light"
        }
    }
}

/// How strongly a surface is lit. Ordinary screens stay at `ambient`; that
/// restraint is what makes the stronger levels feel special.
public enum LightingLevel: Int, CaseIterable, Comparable, Hashable, Sendable {
    /// Level 1, the default: cards, panels, navigation.
    case ambient = 1
    /// Level 2: a selected, active or pressed element.
    case interactive = 2
    /// Level 3: the full-screen Experience. The only level that moves.
    case immersive = 3

    public var title: String {
        switch self {
        case .ambient: "Ambient"
        case .interactive: "Interactive"
        case .immersive: "Immersive"
        }
    }

    /// One level up, for a pressed control: a pressed ambient button lights
    /// as interactive.
    public var raised: LightingLevel { LightingLevel(rawValue: min(rawValue + 1, 3)) ?? .immersive }

    public static func < (lhs: LightingLevel, rhs: LightingLevel) -> Bool { lhs.rawValue < rhs.rawValue }
}

/// The numbers one level draws with. Opacities are 0 to 1; widths and radii
/// are points. First guesses, to be tuned on the phone.
public struct LightingIntensity: Equatable, Sendable {
    public var edgeOpacity: Double
    public var edgeWidth: Double
    public var glowOpacity: Double
    public var glowRadius: Double
    public var iridescenceOpacity: Double
    public var reflectionOpacity: Double
    /// How strongly the artwork's colour tints the glass.
    public var tintOpacity: Double
    /// Whether the light moves (immersive only, never under Reduce Motion).
    public var animated: Bool
    /// One slow turn of moving light, in seconds.
    public var cycleSeconds: Double

    // swift-only: drawing choices; Rust never sees the lighting.
    public static func at(_ level: LightingLevel) -> LightingIntensity {
        switch level {
        case .ambient:
            LightingIntensity(edgeOpacity: 0.35, edgeWidth: 1, glowOpacity: 0.18, glowRadius: 24,
                              iridescenceOpacity: 0.10, reflectionOpacity: 0.12, tintOpacity: 0.06,
                              animated: false, cycleSeconds: 14)
        case .interactive:
            LightingIntensity(edgeOpacity: 0.6, edgeWidth: 1.5, glowOpacity: 0.32, glowRadius: 30,
                              iridescenceOpacity: 0.16, reflectionOpacity: 0.2, tintOpacity: 0.10,
                              animated: false, cycleSeconds: 14)
        case .immersive:
            LightingIntensity(edgeOpacity: 0.8, edgeWidth: 2, glowOpacity: 0.5, glowRadius: 40,
                              iridescenceOpacity: 0.26, reflectionOpacity: 0.28, tintOpacity: 0.16,
                              animated: true, cycleSeconds: 14)
        }
    }

    /// What a surface at `level` draws with: the level's numbers scaled by
    /// the controller's `strength` first, then the accessibility settings,
    /// so an Increase Contrast edge keeps its floor while paused.
    public static func drawn(
        at level: LightingLevel,
        strength: Double,
        reduceMotion: Bool,
        reduceTransparency: Bool,
        increaseContrast: Bool
    ) -> LightingIntensity {
        at(level).scaled(by: strength).adapted(
            reduceMotion: reduceMotion,
            reduceTransparency: reduceTransparency,
            increaseContrast: increaseContrast
        )
    }

    /// This intensity with every light's opacity scaled by `strength`
    /// (the controller's: dimmer while paused), never past fully opaque.
    public func scaled(by strength: Double) -> LightingIntensity {
        var scaled = self
        func scale(_ value: Double) -> Double { min(max(value * strength, 0), 1) }
        scaled.edgeOpacity = scale(edgeOpacity)
        scaled.glowOpacity = scale(glowOpacity)
        scaled.iridescenceOpacity = scale(iridescenceOpacity)
        scaled.reflectionOpacity = scale(reflectionOpacity)
        scaled.tintOpacity = scale(tintOpacity)
        return scaled
    }

    /// This intensity under the person's accessibility settings: no moving
    /// light with Reduce Motion; with Reduce Transparency only the edge
    /// stays (the glass itself turns solid), and with Increase Contrast the
    /// edge is stronger and the glow goes, so the outline carries the shape.
    public func adapted(reduceMotion: Bool, reduceTransparency: Bool, increaseContrast: Bool) -> LightingIntensity {
        var adapted = self
        if reduceMotion { adapted.animated = false }
        if reduceTransparency {
            adapted.glowOpacity = 0
            adapted.iridescenceOpacity = 0
            adapted.tintOpacity = 0
            adapted.reflectionOpacity = 0
        }
        if increaseContrast {
            adapted.edgeOpacity = max(adapted.edgeOpacity, 0.8)
            adapted.edgeWidth = max(adapted.edgeWidth, 1.5)
            adapted.glowOpacity = 0
        }
        return adapted
    }
}

/// The light colours: `edge` along edges, `glow` behind surfaces and on
/// controls, `tint` (the artwork's average) through the glass. Light adds
/// to what is under it, so these are bright and kept short of neon, unlike
/// ArtworkPalette's, which are darkened for text.
public struct LightingPalette: Equatable, Sendable {
    public var edge: PaletteColor
    public var glow: PaletteColor
    public var tint: PaletteColor

    public init(edge: PaletteColor, glow: PaletteColor, tint: PaletteColor) {
        self.edge = edge
        self.glow = glow
        self.tint = tint
    }

    /// The theme's own light, with no artwork: a cool, nearly white light.
    public static let neutral = LightingPalette(
        edge: PaletteColor(red: 0.86, green: 0.9, blue: 1),
        glow: PaletteColor(red: 0.78, green: 0.82, blue: 0.96),
        tint: PaletteColor(red: 0.5, green: 0.52, blue: 0.58)
    )

    /// Light is never more saturated than this, so it reads as light, not paint.
    // swift-only: a drawing choice.
    static let saturationCap = 0.7
    /// Two colours at least this far apart in hue (0 to 1 round the wheel)
    /// count as two colours: 0.08 is about 30 degrees.
    static let distinctHue = 0.08
    /// Pixels less saturated than this have no colour to lead with.
    static let colourful = 0.2

    /// The light of an image, from its pixels as RGBA bytes (premultiplied,
    /// as a CGContext draws them; 24 by 24 is plenty). The edge is the most
    /// colourful part of the picture; the glow is the most colourful part
    /// of a clearly different hue, so a blue-and-purple cover gives a blue
    /// edge and a purple glow. A grey picture gives the neutral light, tinted by it.
    /// Nil when there are no opaque pixels.
    public static func from(rgba bytes: [UInt8]) -> LightingPalette? {
        var colours: [PaletteColor] = []
        var sum = (r: 0.0, g: 0.0, b: 0.0)
        var index = 0
        while index + 3 < bytes.count {
            let alpha = Double(bytes[index + 3]) / 255
            if alpha > 0.5 {
                let colour = PaletteColor(
                    red: min(Double(bytes[index]) / 255 / alpha, 1),
                    green: min(Double(bytes[index + 1]) / 255 / alpha, 1),
                    blue: min(Double(bytes[index + 2]) / 255 / alpha, 1)
                )
                colours.append(colour)
                sum.r += colour.red
                sum.g += colour.green
                sum.b += colour.blue
            }
            index += 4
        }
        guard !colours.isEmpty else { return nil }
        let count = Double(colours.count)
        let average = PaletteColor(red: sum.r / count, green: sum.g / count, blue: sum.b / count)

        // Colourful and neither too dark nor too bright, as ArtworkPalette ranks them.
        func score(_ colour: PaletteColor) -> Double {
            colour.saturation * (1 - abs(colour.hueSaturationBrightness.brightness - 0.65))
        }
        let ranked = colours.map { ($0, score($0)) }.sorted { $0.1 > $1.1 }.map(\.0)
        guard let lead = ranked.first, lead.saturation > colourful else {
            var grey = neutral
            grey.tint = average
            return grey
        }
        let leadHue = lead.hueSaturationBrightness.hue
        // The glow: colourful, and the further round the wheel the better,
        // up to about 54 degrees, so a blue-and-purple cover's purple wins
        // over the blue-violet where the two meet.
        func glowScore(_ colour: PaletteColor) -> Double {
            score(colour) * min(hueDistance(colour.hueSaturationBrightness.hue, leadHue) / 0.15, 1)
        }
        let second = ranked
            .filter { $0.saturation > colourful && hueDistance($0.hueSaturationBrightness.hue, leadHue) >= distinctHue }
            .max { glowScore($0) < glowScore($1) }
        // One colour only: the glow leans a little round the wheel from it.
        let glowSource = second ?? .hsb(leadHue + 0.07, lead.saturation, lead.hueSaturationBrightness.brightness)
        return LightingPalette(edge: light(lead), glow: light(glowSource), tint: average)
    }

    /// The light of a song with no artwork: its stand-in's hue, so the
    /// light matches the coloured initial.
    public static func standIn(title: String) -> LightingPalette {
        let hue = ArtworkPalette.standInHue(title)
        return LightingPalette(
            edge: .hsb(hue, 0.55, 0.95),
            glow: .hsb(hue + 0.07, 0.5, 0.9),
            tint: .hsb(hue, 0.6, 0.55)
        )
    }

    /// This light for the appearance it is drawn in. Over a light screen a
    /// pale light vanishes, so it is drawn deeper; over a dark one it stays
    /// bright.
    public func adapted(darkAppearance: Bool) -> LightingPalette {
        guard !darkAppearance else { return self }
        func deeper(_ colour: PaletteColor) -> PaletteColor {
            let hsb = colour.hueSaturationBrightness
            return .hsb(hsb.hue, min(hsb.saturation * 1.15, LightingPalette.saturationCap), min(hsb.brightness, 0.72))
        }
        return LightingPalette(edge: deeper(edge), glow: deeper(glow), tint: tint)
    }

    /// The colours iridescence turns through: the edge, a little either
    /// side of it, and the glow. First and last are the same, so a full
    /// turn has no seam.
    public var iridescentStops: [PaletteColor] {
        let hsb = edge.hueSaturationBrightness
        return [
            edge,
            .hsb(hsb.hue + 0.05, hsb.saturation * 0.8, hsb.brightness),
            glow,
            .hsb(hsb.hue - 0.05, hsb.saturation * 0.8, hsb.brightness),
            edge,
        ]
    }

    /// A colour as light: at least fairly bright, never past the cap.
    static func light(_ colour: PaletteColor) -> PaletteColor {
        let hsb = colour.hueSaturationBrightness
        return .hsb(hsb.hue, min(hsb.saturation, saturationCap), max(hsb.brightness, 0.85))
    }

    /// How far apart two hues are round the wheel, 0 to 0.5.
    static func hueDistance(_ a: Double, _ b: Double) -> Double {
        let d = abs(a - b).truncatingRemainder(dividingBy: 1)
        return min(d, 1 - d)
    }
}

extension PaletteColor {
    /// Hue (0 to 1 round the wheel), saturation and brightness, HSB style.
    var hueSaturationBrightness: (hue: Double, saturation: Double, brightness: Double) {
        let maxC = max(red, green, blue)
        let delta = maxC - min(red, green, blue)
        var hue = 0.0
        if delta > 0 {
            if maxC == red {
                hue = (green - blue) / delta
            } else if maxC == green {
                hue = (blue - red) / delta + 2
            } else {
                hue = (red - green) / delta + 4
            }
            hue /= 6
            if hue < 0 { hue += 1 }
        }
        return (hue, maxC == 0 ? 0 : delta / maxC, maxC)
    }
}

/// The one place a screen's light is decided. Soundscape keeps one, set by
/// what is playing, and puts it in the environment; lit surfaces only read
/// it, so a card's edge and a button's glow change colour together and no
/// surface samples artwork or sound itself.
@MainActor @Observable
public final class AmbientLightingController {
    /// The light now: the playing song's, or the theme's neutral light.
    public private(set) var palette: LightingPalette = .neutral
    public private(set) var isPlaying = false
    /// How loud the music is, 0 to 1, once an audio analyser reports it;
    /// 0 until then, which leaves the light as it is.
    public private(set) var energy: Double = 0

    /// Light is this much dimmer while nothing plays.
    // swift-only: a drawing choice.
    public static let pausedStrength = 0.7
    /// At most this much stronger at full energy, and only from Level 2:
    /// Level 1 never reacts to sound.
    public static let energyBoost = 0.25

    public init() {}

    /// The light of the song now playing, from its artwork's pixels (as
    /// `LightingPalette.from(rgba:)` reads them), or its stand-in's when it
    /// has none.
    public func show(pixels: [UInt8]?, title: String) {
        palette = pixels.flatMap(LightingPalette.from(rgba:)) ?? .standIn(title: title)
    }

    /// Nothing playing: back to the theme's light.
    public func clear() {
        palette = .neutral
    }

    public func setPlaying(_ playing: Bool) {
        isPlaying = playing
    }

    public func setEnergy(_ value: Double) {
        energy = min(max(value, 0), 1)
    }

    /// How strongly light shows at `level` now.
    public func strength(at level: LightingLevel) -> Double {
        let base = isPlaying ? 1 : Self.pausedStrength
        guard level >= .interactive else { return base }
        return base * (1 + Self.energyBoost * energy)
    }
}

/// Pictures the Lighting Lab can light without a song playing: the same
/// pixels are drawn as the artwork and read for the light, so what you see
/// is what the light came from.
public enum SampleArtwork: String, CaseIterable, Hashable, Sendable {
    /// Deep blue with a purple bloom: the blue edge and purple glow case.
    case blueHour
    /// Orange and red on near black.
    case ember
    /// Green into teal.
    case fern
    /// Warm grey paper: no colour to lead with.
    case paper

    public var title: String {
        switch self {
        case .blueHour: "Blue Hour"
        case .ember: "Ember"
        case .fern: "Fern"
        case .paper: "Paper"
        }
    }

    /// The picture's side in pixels.
    public static let side = 12

    /// Its pixels as opaque RGBA bytes, row by row.
    public var rgba: [UInt8] {
        pixels.flatMap { colour in
            [colour.red, colour.green, colour.blue].map { UInt8((min(max($0, 0), 1) * 255).rounded()) } + [255]
        }
    }

    /// Its pixels, row by row: a background washed from one corner to the
    /// other, with a soft bloom of a second colour.
    public var pixels: [PaletteColor] {
        let (from, to, bloom, centre): (PaletteColor, PaletteColor, PaletteColor, (Double, Double)) = switch self {
        case .blueHour:
            (PaletteColor(red: 0.04, green: 0.08, blue: 0.3), PaletteColor(red: 0.1, green: 0.3, blue: 0.75),
             PaletteColor(red: 0.58, green: 0.28, blue: 0.85), (0.7, 0.3))
        case .ember:
            (PaletteColor(red: 0.06, green: 0.03, blue: 0.03), PaletteColor(red: 0.45, green: 0.08, blue: 0.05),
             PaletteColor(red: 1, green: 0.55, blue: 0.12), (0.35, 0.65))
        case .fern:
            (PaletteColor(red: 0.05, green: 0.2, blue: 0.12), PaletteColor(red: 0.2, green: 0.55, blue: 0.3),
             PaletteColor(red: 0.2, green: 0.75, blue: 0.75), (0.65, 0.6))
        case .paper:
            (PaletteColor(red: 0.82, green: 0.8, blue: 0.76), PaletteColor(red: 0.62, green: 0.6, blue: 0.57),
             PaletteColor(red: 0.9, green: 0.89, blue: 0.86), (0.4, 0.4))
        }
        let side = Self.side
        return (0..<(side * side)).map { index in
            let x = (Double(index % side) + 0.5) / Double(side)
            let y = (Double(index / side) + 0.5) / Double(side)
            let base = from.under(to, atOpacity: (x + y) / 2)
            let distance = ((x - centre.0) * (x - centre.0) + (y - centre.1) * (y - centre.1)).squareRoot()
            return base.under(bloom, atOpacity: max(0, 1 - distance / 0.4))
        }
    }
}
