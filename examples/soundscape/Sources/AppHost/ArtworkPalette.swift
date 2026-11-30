// The colours Now Playing is drawn in, taken from the playing song's
// artwork. Foundation only, so the rules are tested on Linux; the view reads
// the pixels (NowPlayingBackground.swift).

import Foundation

/// A colour as three channels from 0 to 1.
public struct PaletteColor: Hashable, Sendable {
    public var red: Double
    public var green: Double
    public var blue: Double

    public init(red: Double, green: Double, blue: Double) {
        self.red = red
        self.green = green
        self.blue = blue
    }

    /// Relative luminance (WCAG 2), 0 for black to 1 for white.
    public var luminance: Double {
        func channel(_ c: Double) -> Double {
            c <= 0.03928 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * channel(red) + 0.7152 * channel(green) + 0.0722 * channel(blue)
    }

    /// Contrast ratio of white text over this colour.
    public var whiteContrast: Double { whiteContrast(atOpacity: 1) }

    /// Contrast ratio of white text drawn at `opacity` over this colour:
    /// the text's colour is white blended with this one, channel by channel,
    /// as the screen composites it.
    public func whiteContrast(atOpacity opacity: Double) -> Double {
        let text = PaletteColor(
            red: opacity + (1 - opacity) * red,
            green: opacity + (1 - opacity) * green,
            blue: opacity + (1 - opacity) * blue
        )
        return (text.luminance + 0.05) / (luminance + 0.05)
    }

    /// Saturation and value, HSV style.
    var saturation: Double {
        let maxC = max(red, green, blue)
        return maxC == 0 ? 0 : (maxC - min(red, green, blue)) / maxC
    }

    /// This colour scaled darker until white text over it, drawn at
    /// `opacity`, reaches `ratio`.
    func darkened(toWhiteContrast ratio: Double, atOpacity opacity: Double = 1) -> PaletteColor {
        var color = self
        var steps = 0
        while color.whiteContrast(atOpacity: opacity) < ratio && steps < 60 {
            color = PaletteColor(red: color.red * 0.92, green: color.green * 0.92, blue: color.blue * 0.92)
            steps += 1
        }
        return color
    }

    /// This colour seen through `overlay` drawn at `opacity` on top of it,
    /// blended channel by channel as the screen composites it.
    public func under(_ overlay: PaletteColor, atOpacity opacity: Double) -> PaletteColor {
        PaletteColor(
            red: (1 - opacity) * red + opacity * overlay.red,
            green: (1 - opacity) * green + opacity * overlay.green,
            blue: (1 - opacity) * blue + opacity * overlay.blue
        )
    }

    /// A colour from hue, saturation and brightness, each 0 to 1.
    public static func hsb(_ hue: Double, _ saturation: Double, _ brightness: Double) -> PaletteColor {
        let h = (hue - hue.rounded(.down)) * 6
        let i = Int(h) % 6
        let f = h - Double(Int(h))
        let p = brightness * (1 - saturation)
        let q = brightness * (1 - saturation * f)
        let t = brightness * (1 - saturation * (1 - f))
        switch i {
        case 0: return PaletteColor(red: brightness, green: t, blue: p)
        case 1: return PaletteColor(red: q, green: brightness, blue: p)
        case 2: return PaletteColor(red: p, green: brightness, blue: t)
        case 3: return PaletteColor(red: p, green: q, blue: brightness)
        case 4: return PaletteColor(red: t, green: p, blue: brightness)
        default: return PaletteColor(red: brightness, green: p, blue: q)
        }
    }
}

/// Now Playing's background: a lighter colour at the top and a darker one
/// at the bottom, with the artwork blurred over them at `artworkOpacity`.
/// What the text sits on is that composite, so it is what has to stay dark
/// enough for white text, including the secondary text drawn at
/// `secondaryTextOpacity`.
public struct ArtworkPalette: Equatable, Sendable {
    public var top: PaletteColor
    public var bottom: PaletteColor
    /// How strongly the blurred artwork is drawn over the stops: at most
    /// `maximumArtworkOpacity`, less for a bright cover that would otherwise
    /// wash the text out.
    public var artworkOpacity: Double
    /// The artwork's average colour: what it looks like blurred very large.
    public var artworkAverage: PaletteColor?
    /// The artwork's regions: every distinct pixel of its small thumbnail.
    /// The blur mixes neighbouring regions, so text that reads over each of
    /// them, not only over the average, holds up where the cover is light.
    /// None is skipped: with translucent text a lighter background also
    /// lightens the text, so no region can be ruled out by brightness alone.
    public var artworkRegions: [PaletteColor]

    public init(
        top: PaletteColor,
        bottom: PaletteColor,
        artworkOpacity: Double = 0,
        artworkAverage: PaletteColor? = nil,
        artworkRegions: [PaletteColor] = []
    ) {
        self.top = top
        self.bottom = bottom
        self.artworkOpacity = artworkOpacity
        self.artworkAverage = artworkAverage
        self.artworkRegions = artworkRegions
    }

    /// The blurred artwork's strength over a cover that isn't bright.
    // swift-only: a drawing choice; Rust never sees the artwork layer.
    public static let maximumArtworkOpacity = 0.45

    /// The colours the text can sit on: each stop with the blurred artwork
    /// over it, as its average and as each of its regions.
    public var composited: [PaletteColor] {
        let overlays = (artworkAverage.map { [$0] } ?? []) + artworkRegions
        guard !overlays.isEmpty else { return [top, bottom] }
        return [top, bottom].flatMap { stop in overlays.map { stop.under($0, atOpacity: artworkOpacity) } }
    }

    /// White text needs at least this contrast over the lighter stop.
    public static let minimumContrast = 4.5

    /// The opacity of Now Playing's secondary text (the artist line, the
    /// radio row) over the palette. The palette is darkened until text at
    /// this opacity, not only opaque white, reaches `minimumContrast`.
    public static let secondaryTextOpacity = 0.75

    /// The palette of a song with no artwork: from the hue its stand-in
    /// (the coloured initial) is drawn in, so the player and the stand-in
    /// match.
    public static func standIn(title: String) -> ArtworkPalette {
        let hue = standInHue(title)
        return ArtworkPalette(
            top: PaletteColor.hsb(hue, 0.6, 0.55)
                .darkened(toWhiteContrast: minimumContrast, atOpacity: secondaryTextOpacity),
            bottom: PaletteColor.hsb(hue, 0.75, 0.2)
        )
    }

    /// The palette of a song with no artwork behind Now Playing, where the
    /// stand-in is drawn blurred over the stops and drifts like a cover
    /// does. Its layer is kept faint (`standInArtworkOpacity`) so the stops
    /// stay close to `standIn(title:)`; they are darkened only as far as
    /// text over the stand-in's lightest parts needs.
    public static func standInBehind(title: String) -> ArtworkPalette {
        let art = standInComposition(title)
        let light = PaletteColor.hsb(art.hue, 0.55, 0.85)
        let dark = PaletteColor.hsb(art.hue, 0.75, 0.45)
        // What `Artwork` draws: its gradient's two ends, and each shape
        // over the light end at the strength it is drawn.
        let regions = [
            light,
            dark,
            light.under(PaletteColor.hsb(art.accentHue, 0.6, 0.8), atOpacity: 0.65),
            light.under(PaletteColor.hsb(art.hue, 0.3, 1), atOpacity: 0.35),
        ]
        let count = Double(regions.count)
        let average = PaletteColor(
            red: regions.map(\.red).reduce(0, +) / count,
            green: regions.map(\.green).reduce(0, +) / count,
            blue: regions.map(\.blue).reduce(0, +) / count
        )
        return fitted(
            top: PaletteColor.hsb(art.hue, 0.6, 0.55),
            bottom: PaletteColor.hsb(art.hue, 0.75, 0.2),
            average: average,
            regions: regions,
            maximumOpacity: standInArtworkOpacity
        )
    }

    /// How strongly a stand-in is drawn behind Now Playing: fainter than a
    /// real cover, so its stops keep their colour.
    // swift-only: a drawing choice; Rust never sees the artwork layer.
    public static let standInArtworkOpacity = 0.25

    /// The hue `Artwork` draws a title's stand-in in, 0 to 1.
    public static func standInHue(_ title: String) -> Double {
        Double(title.unicodeScalars.reduce(0) { ($0 &* 31 &+ Int($1.value)) & 0xFFFF } % 360) / 360
    }

    /// How `Artwork` composes a title's stand-in (S12): the gradient in
    /// `standInHue`, so `standIn(title:)` still agrees with it, lit from
    /// one corner, with two soft shapes over it. Everything comes from the
    /// title (not Swift's `Hasher`, which changes from launch to launch), so
    /// a song keeps its look everywhere and every time.
    public static func standInComposition(_ title: String) -> StandInComposition {
        // FNV-1a over the title, then SplitMix64 for each choice.
        var state: UInt64 = 0xCBF2_9CE4_8422_2325
        for scalar in title.unicodeScalars {
            state = (state ^ UInt64(scalar.value)) &* 0x0000_0100_0000_01B3
        }
        func next() -> Double {
            state = state &+ 0x9E37_79B9_7F4A_7C15
            var z = state
            z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
            z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
            z = z ^ (z >> 31)
            return Double(z >> 11) / Double(UInt64(1) << 53)
        }
        let hue = standInHue(title)
        // A neighbour on the colour wheel, never a clash.
        let turn = 0.05 + next() * 0.07
        let accentHue = (hue + (next() < 0.5 ? -turn : turn) + 1).truncatingRemainder(dividingBy: 1)
        let corner = min(Int(next() * 4), 3)
        let lightX = corner % 2 == 0 ? 0.0 : 1.0
        let lightY = corner < 2 ? 0.0 : 1.0
        // The large shape rises from the side away from the light; the
        // small one sits near the light. Both keep their centres inside
        // the middle of the square, so a circle (an artist) shows them.
        let large = StandInComposition.Shape(
            x: 0.2 + next() * 0.6,
            y: abs(lightY - (0.75 + next() * 0.15)),
            diameter: 0.75 + next() * 0.3,
            accent: true
        )
        let small = StandInComposition.Shape(
            x: abs(lightX - (0.25 + next() * 0.15)),
            y: abs(lightY - (0.2 + next() * 0.15)),
            diameter: 0.35 + next() * 0.2,
            accent: false
        )
        return StandInComposition(hue: hue, accentHue: accentHue, lightX: lightX, lightY: lightY,
                                  shapes: [large, small])
    }

    /// The palette of an image, from its pixels as RGBA bytes (any small
    /// size; 24 by 24 is plenty). Nil when there are no opaque pixels.
    ///
    /// The top is the most colourful part of the picture, so a dark cover
    /// with one red light still gives a red player; the bottom is the
    /// picture's average, darker. Both are darkened until white text reads.
    public static func from(rgba bytes: [UInt8]) -> ArtworkPalette? {
        var sum = (r: 0.0, g: 0.0, b: 0.0)
        var count = 0.0
        var vivid: PaletteColor?
        var vividScore = -1.0
        var seen = Set<PaletteColor>()
        var index = 0
        while index + 3 < bytes.count {
            let alpha = Double(bytes[index + 3]) / 255
            if alpha > 0.5 {
                // Bytes are premultiplied by alpha in a CGContext; undo it.
                let r = min(Double(bytes[index]) / 255 / alpha, 1)
                let g = min(Double(bytes[index + 1]) / 255 / alpha, 1)
                let b = min(Double(bytes[index + 2]) / 255 / alpha, 1)
                sum.r += r
                sum.g += g
                sum.b += b
                count += 1
                let color = PaletteColor(red: r, green: g, blue: b)
                seen.insert(color)
                // Colourful and not too dark or too bright.
                let value = max(r, g, b)
                let score = color.saturation * (1 - abs(value - 0.65))
                if score > vividScore {
                    vividScore = score
                    vivid = color
                }
            }
            index += 4
        }
        guard count > 0 else { return nil }
        let average = PaletteColor(red: sum.r / count, green: sum.g / count, blue: sum.b / count)
        // A grey picture has no colour to lead with: use its average.
        let lead = (vivid?.saturation ?? 0) > 0.25 ? vivid! : average
        return fitted(
            top: lead,
            bottom: PaletteColor(red: average.red * 0.35, green: average.green * 0.35, blue: average.blue * 0.35),
            average: average,
            regions: seen.sorted {
                ($0.red, $0.green, $0.blue) < ($1.red, $1.green, $1.blue)
            }
        )
    }

    /// The palette for these stops under artwork of this average colour and
    /// these regions:
    /// keeps the artwork as strong as it can (down from `maximumOpacity`,
    /// normally `maximumArtworkOpacity`, in steps of 0.05), darkening the stops until
    /// secondary text over the composite reads. A cover too bright for any
    /// darkening gets a fainter artwork layer, down to none.
    static func fitted(
        top: PaletteColor,
        bottom: PaletteColor,
        average: PaletteColor,
        regions: [PaletteColor] = [],
        maximumOpacity: Double = maximumArtworkOpacity
    ) -> ArtworkPalette {
        let overlays = [average] + regions
        func reads(_ color: PaletteColor) -> Bool {
            color.whiteContrast(atOpacity: secondaryTextOpacity) >= minimumContrast
        }
        func readsUnder(_ stop: PaletteColor, opacity: Double) -> Bool {
            overlays.allSatisfy { reads(stop.under($0, atOpacity: opacity)) }
        }
        func darkened(_ stop: PaletteColor, opacity: Double) -> PaletteColor {
            var color = stop
            var steps = 0
            while !readsUnder(color, opacity: opacity) && steps < 60 {
                color = PaletteColor(red: color.red * 0.92, green: color.green * 0.92, blue: color.blue * 0.92)
                steps += 1
            }
            return color
        }
        var step = Int((maximumOpacity * 20).rounded())
        while step > 0 {
            let opacity = Double(step) / 20
            let t = darkened(top, opacity: opacity)
            let b = darkened(bottom, opacity: opacity)
            if readsUnder(t, opacity: opacity) && readsUnder(b, opacity: opacity) {
                return ArtworkPalette(
                    top: t, bottom: b, artworkOpacity: opacity, artworkAverage: average, artworkRegions: regions
                )
            }
            step -= 1
        }
        return ArtworkPalette(
            top: top.darkened(toWhiteContrast: minimumContrast, atOpacity: secondaryTextOpacity),
            bottom: bottom.darkened(toWhiteContrast: minimumContrast, atOpacity: secondaryTextOpacity),
            artworkOpacity: 0,
            artworkAverage: average,
            artworkRegions: regions
        )
    }
}

/// A title's stand-in artwork as `Artwork` draws it (S12), from
/// `ArtworkPalette.standInComposition`. Positions and sizes are fractions
/// of the artwork's side, so one composition draws at 28 pt or 400 pt.
public struct StandInComposition: Equatable, Sendable {
    /// A soft round shape, fading to nothing at its edge.
    public struct Shape: Equatable, Sendable {
        /// Its centre, 0 to 1 across and down.
        public let x: Double
        public let y: Double
        public let diameter: Double
        /// In the second hue; otherwise a lighter tone of the first.
        public let accent: Bool
    }

    /// The gradient's hue, `ArtworkPalette.standInHue`, 0 to 1.
    public let hue: Double
    /// A neighbouring hue for the larger shape, 0 to 1.
    public let accentHue: Double
    /// The corner the gradient's light starts from (0 or 1 each way); it
    /// darkens towards the opposite one.
    public let lightX: Double
    public let lightY: Double
    public let shapes: [Shape]
}
