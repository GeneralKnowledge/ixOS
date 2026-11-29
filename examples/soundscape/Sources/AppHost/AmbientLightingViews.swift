#if os(iOS)
import ForgeUI
import SwiftUI

// Glass lit by the screen's light (docs/ambient-lighting.md): the light
// colours and levels are AmbientLighting.swift, these draw them. SwiftUI
// only: native glass (ForgeUI's forgeGlass) with gradients over and behind
// it. Metal is for the Experience alone (docs/ambient-lighting.md, "Where
// Metal comes in").

// MARK: Lit surfaces

/// How one surface is lit: the shared light, how strongly, and which of
/// the five treatments it wears.
struct AmbientLighting: Equatable {
    var palette: LightingPalette
    var level: LightingLevel
    var treatments: Set<LightingTreatment>

    /// What ordinary screens wear: a fine edge and a faint glow. Iridescence
    /// and moving reflections are for the Experience.
    static let everyday: Set<LightingTreatment> = [.edge, .glow]
}

/// Reads the screen's light from the environment for one surface.
private struct ScreenLight<S: InsettableShape>: ViewModifier {
    let level: LightingLevel
    let treatments: Set<LightingTreatment>
    let shape: S
    let glass: Bool
    @Environment(AmbientLightingController.self) private var controller: AmbientLightingController?

    func body(content: Content) -> some View {
        content.modifier(AmbientGlass(
            lighting: AmbientLighting(
                palette: controller?.palette ?? .neutral, level: level, treatments: treatments
            ),
            shape: shape,
            glass: glass,
            strength: controller?.strength(at: level) ?? 1
        ))
    }
}

extension View {
    /// Native glass in `shape`, lit by the screen's light (the
    /// `AmbientLightingController` in the environment; the theme's neutral
    /// light without one). Ordinary surfaces stay at `.ambient`.
    func ambientGlass<S: InsettableShape>(
        _ level: LightingLevel = .ambient,
        treatments: Set<LightingTreatment> = AmbientLighting.everyday,
        in shape: S
    ) -> some View {
        modifier(ScreenLight(level: level, treatments: treatments, shape: shape, glass: true))
    }

    /// The screen's light around something that already has its own
    /// surface (artwork, a card, a glass control), adding no glass.
    func ambientLight<S: InsettableShape>(
        _ level: LightingLevel = .ambient,
        treatments: Set<LightingTreatment> = AmbientLighting.everyday,
        in shape: S
    ) -> some View {
        modifier(ScreenLight(level: level, treatments: treatments, shape: shape, glass: false))
    }

    /// Native glass in `shape`, lit by `lighting`. The light follows the
    /// appearance and the person's accessibility settings by itself, and
    /// eases to a new palette rather than switching.
    func ambientGlass<S: InsettableShape>(_ lighting: AmbientLighting, in shape: S) -> some View {
        modifier(AmbientGlass(lighting: lighting, shape: shape))
    }
}

private struct AmbientGlass<S: InsettableShape>: ViewModifier {
    let lighting: AmbientLighting
    let shape: S
    /// Whether to draw native glass under the light, or only light around
    /// something that has its own surface (artwork, a card, a glass button).
    var glass = true
    /// The controller's strength (dimmer while paused); 1 in the lab.
    var strength: Double = 1
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency

    func body(content: Content) -> some View {
        let intensity = LightingIntensity.drawn(
            at: lighting.level,
            strength: strength,
            reduceMotion: reduceMotion,
            reduceTransparency: reduceTransparency,
            increaseContrast: contrast == .increased
        )
        let layers = LightLayers(
            palette: lighting.palette.adapted(darkAppearance: colorScheme == .dark),
            intensity: intensity,
            treatments: lighting.treatments,
            shape: shape,
            dark: colorScheme == .dark
        )
        // Only Level 3 moves, so only it asks for frames.
        return TimelineView(.animation(minimumInterval: 1.0 / 30, paused: !intensity.animated)) { context in
            let turn = intensity.animated ? LightLayers<S>.turn(at: context.date, cycle: intensity.cycleSeconds) : 0
            if glass {
                content
                    .background { layers.inside(turn: turn) }
                    .forgeGlass(.regular, in: shape)
                    .overlay { layers.edge(turn: turn) }
                    .background { layers.glow(turn: turn) }
            } else {
                content
                    .overlay { layers.inside(turn: turn) }
                    .overlay { layers.edge(turn: turn) }
                    .background { layers.glow(turn: turn) }
            }
        }
        .animation(reduceMotion ? nil : .easeInOut(duration: 1.2), value: lighting.palette)
        .animation(.easeInOut(duration: 0.25), value: lighting.level)
        .animation(.easeInOut(duration: 0.6), value: strength)
    }
}

/// The light itself, layer by layer. Decoration only: never tapped, never
/// read by VoiceOver.
private struct LightLayers<S: InsettableShape> {
    let palette: LightingPalette
    let intensity: LightingIntensity
    let treatments: Set<LightingTreatment>
    let shape: S
    let dark: Bool

    /// How far round its slow turn the moving light is, 0 to 1.
    static func turn(at date: Date, cycle: Double) -> Double {
        date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: cycle) / cycle
    }

    /// Light on the glass, under the content: the artwork's tint and spill,
    /// iridescence, and the reflection.
    func inside(turn: Double) -> some View {
        ZStack {
            if treatments.contains(.content) {
                shape.fill(palette.tint.color.opacity(intensity.tintOpacity))
                // Light spilling from the artwork at the card's leading side.
                RadialGradient(
                    colors: [palette.glow.color.opacity(min(intensity.tintOpacity * 2.5, 0.5)), .clear],
                    center: UnitPoint(x: 0.12, y: 0.5), startRadius: 0, endRadius: 180
                )
            }
            if treatments.contains(.iridescence) {
                AngularGradient(
                    colors: palette.iridescentStops.map(\.color),
                    center: .center,
                    angle: .degrees(turn * 360)
                )
                .opacity(intensity.iridescenceOpacity)
                .blendMode(dark ? .plusLighter : .normal)
            }
            if treatments.contains(.reflection) {
                LinearGradient(stops: reflectionStops(turn: turn), startPoint: .topLeading, endPoint: .bottomTrailing)
                    .blendMode(dark ? .plusLighter : .normal)
                // A fine highlight along the top, where light catches the edge.
                shape.strokeBorder(
                    LinearGradient(colors: [.white.opacity(min(intensity.reflectionOpacity * 2, 0.6)), .clear],
                                   startPoint: .top, endPoint: .center),
                    lineWidth: 1
                )
            }
        }
        .clipShape(shape)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    /// Fine coloured light along the edge: the edge colour from the top
    /// leading corner, the glow colour at the bottom trailing one.
    @ViewBuilder func edge(turn: Double) -> some View {
        if treatments.contains(.edge) {
            shape.strokeBorder(
                AngularGradient(
                    colors: [
                        palette.edge.color,
                        palette.edge.color.opacity(0.15),
                        palette.glow.color.opacity(0.9),
                        palette.edge.color.opacity(0.15),
                        palette.edge.color,
                    ],
                    center: .center,
                    angle: .degrees(-135 + turn * 360)
                ),
                lineWidth: intensity.edgeWidth
            )
            .opacity(intensity.edgeOpacity)
            .blendMode(dark ? .plusLighter : .normal)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
        }
    }

    /// Diffused light behind the surface, falling a little below it. At
    /// Level 3 it breathes, slowly.
    @ViewBuilder func glow(turn: Double) -> some View {
        if treatments.contains(.glow) {
            let breath = intensity.animated ? 0.85 + 0.15 * sin(turn * 4 * .pi) : 1
            shape.fill(palette.glow.color)
                .scaleEffect(1.02)
                .offset(y: 6)
                .blur(radius: intensity.glowRadius)
                .opacity(intensity.glowOpacity * breath)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
        }
    }

    /// A soft diagonal band of light; at Level 3 it drifts to and fro.
    private func reflectionStops(turn: Double) -> [Gradient.Stop] {
        let centre = 0.35 + 0.3 * (0.5 - 0.5 * cos(turn * 2 * .pi))
        let light = Color.white.opacity(intensity.reflectionOpacity)
        return [
            .init(color: .white.opacity(0), location: centre - 0.25),
            .init(color: light, location: centre),
            .init(color: .white.opacity(0), location: centre + 0.25),
        ]
    }
}

/// A round glass control lit like the surface it sits on, one level
/// brighter while pressed (the proposed IlluminatedButton).
struct IlluminatedButtonStyle: ButtonStyle {
    let lighting: AmbientLighting

    func makeBody(configuration: Configuration) -> some View {
        var lit = lighting
        if configuration.isPressed { lit.level = lighting.level.raised }
        return configuration.label
            .font(.title3.weight(.semibold))
            .frame(width: 48, height: 48)
            .contentShape(Circle())
            .ambientGlass(lit, in: Circle())
            .scaleEffect(configuration.isPressed ? 0.94 : 1)
            .animation(.snappy(duration: 0.2), value: configuration.isPressed)
    }
}

#endif
