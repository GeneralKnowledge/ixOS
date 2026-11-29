@testable import SoundscapeApp
import XCTest

/// The Lighting Lab's rules (AmbientLighting.swift): light comes from the
/// artwork, stays short of neon, and gives way to accessibility settings.
final class AmbientLightingTests: XCTestCase {
    func testBlueAndPurpleCoverGivesBlueEdgeAndPurpleGlow() throws {
        let palette = try XCTUnwrap(LightingPalette.from(rgba: SampleArtwork.blueHour.rgba))
        let edgeHue = palette.edge.hueSaturationBrightness.hue
        let glowHue = palette.glow.hueSaturationBrightness.hue
        XCTAssert((0.55...0.68).contains(edgeHue), "edge hue \(edgeHue) is not blue")
        XCTAssert((0.68...0.85).contains(glowHue), "glow hue \(glowHue) is not purple")
    }

    func testEdgeAndGlowAreDistinctColours() throws {
        for sample in SampleArtwork.allCases where sample != .paper {
            let palette = try XCTUnwrap(LightingPalette.from(rgba: sample.rgba))
            let distance = LightingPalette.hueDistance(
                palette.edge.hueSaturationBrightness.hue, palette.glow.hueSaturationBrightness.hue
            )
            XCTAssertGreaterThanOrEqual(distance, 0.05, sample.title)
        }
    }

    func testLightIsBrightAndNeverNeon() throws {
        for sample in SampleArtwork.allCases {
            let palette = try XCTUnwrap(LightingPalette.from(rgba: sample.rgba))
            for colour in [palette.edge, palette.glow] {
                let hsb = colour.hueSaturationBrightness
                XCTAssertLessThanOrEqual(hsb.saturation, LightingPalette.saturationCap + 0.001, sample.title)
                XCTAssertGreaterThanOrEqual(hsb.brightness, 0.85 - 0.001, sample.title)
            }
        }
    }

    func testGreyCoverGivesNeutralLightTintedByIt() throws {
        let palette = try XCTUnwrap(LightingPalette.from(rgba: SampleArtwork.paper.rgba))
        XCTAssertEqual(palette.edge, LightingPalette.neutral.edge)
        XCTAssertEqual(palette.glow, LightingPalette.neutral.glow)
        XCTAssertNotEqual(palette.tint, LightingPalette.neutral.tint)
    }

    func testNoOpaquePixelsGivesNoPalette() {
        XCTAssertNil(LightingPalette.from(rgba: []))
        XCTAssertNil(LightingPalette.from(rgba: [255, 0, 0, 0]))
    }

    func testLightAppearanceDrawsDeeperLight() throws {
        let palette = try XCTUnwrap(LightingPalette.from(rgba: SampleArtwork.fern.rgba))
        let light = palette.adapted(darkAppearance: false)
        XCTAssertLessThan(light.edge.hueSaturationBrightness.brightness, palette.edge.hueSaturationBrightness.brightness)
        XCTAssertEqual(palette.adapted(darkAppearance: true), palette)
    }

    func testIridescenceTurnsWithoutASeam() {
        let stops = LightingPalette.standIn(title: "Ω").iridescentStops
        XCTAssertEqual(stops.first, stops.last)
    }

    func testLevelsGrowStrongerAndOnlyImmersiveMoves() {
        let levels = LightingLevel.allCases.map(LightingIntensity.at)
        for (lower, higher) in zip(levels, levels.dropFirst()) {
            XCTAssertLessThan(lower.edgeOpacity, higher.edgeOpacity)
            XCTAssertLessThan(lower.glowOpacity, higher.glowOpacity)
            XCTAssertLessThan(lower.iridescenceOpacity, higher.iridescenceOpacity)
        }
        XCTAssertEqual(levels.map(\.animated), [false, false, true])
        XCTAssertEqual(LightingLevel.ambient.raised, .interactive)
        XCTAssertEqual(LightingLevel.immersive.raised, .immersive)
    }

    func testAccessibilitySettingsWin() {
        let immersive = LightingIntensity.at(.immersive)
        XCTAssertFalse(immersive.adapted(reduceMotion: true, reduceTransparency: false, increaseContrast: false).animated)
        let solid = immersive.adapted(reduceMotion: false, reduceTransparency: true, increaseContrast: false)
        XCTAssertEqual(solid.glowOpacity, 0)
        XCTAssertEqual(solid.iridescenceOpacity, 0)
        XCTAssertEqual(solid.tintOpacity, 0)
        XCTAssertGreaterThan(solid.edgeOpacity, 0)
        let contrast = LightingIntensity.at(.ambient).adapted(reduceMotion: false, reduceTransparency: false,
                                                              increaseContrast: true)
        XCTAssertGreaterThanOrEqual(contrast.edgeOpacity, 0.8)
        XCTAssertEqual(contrast.glowOpacity, 0)
    }

    func testScalingDimsEveryLightAndNeverPassesOpaque() {
        let ambient = LightingIntensity.at(.ambient)
        let dim = ambient.scaled(by: AmbientLightingController.pausedStrength)
        XCTAssertLessThan(dim.edgeOpacity, ambient.edgeOpacity)
        XCTAssertLessThan(dim.glowOpacity, ambient.glowOpacity)
        XCTAssertLessThanOrEqual(LightingIntensity.at(.immersive).scaled(by: 5).edgeOpacity, 1)
    }

    @MainActor
    func testControllerTakesTheSongsLightAndDimsWhilePaused() throws {
        let controller = AmbientLightingController()
        XCTAssertEqual(controller.palette, .neutral)
        controller.show(pixels: SampleArtwork.blueHour.rgba, title: "Blue")
        XCTAssertEqual(controller.palette, try XCTUnwrap(LightingPalette.from(rgba: SampleArtwork.blueHour.rgba)))
        controller.show(pixels: nil, title: "Ω")
        XCTAssertEqual(controller.palette, .standIn(title: "Ω"))
        controller.clear()
        XCTAssertEqual(controller.palette, .neutral)

        XCTAssertEqual(controller.strength(at: .ambient), AmbientLightingController.pausedStrength)
        controller.setPlaying(true)
        XCTAssertEqual(controller.strength(at: .ambient), 1)
    }

    @MainActor
    func testOnlyLevelTwoAndAboveReactToSound() {
        let controller = AmbientLightingController()
        controller.setPlaying(true)
        controller.setEnergy(1)
        XCTAssertEqual(controller.strength(at: .ambient), 1)
        XCTAssertGreaterThan(controller.strength(at: .interactive), 1)
        controller.setEnergy(7)
        XCTAssertEqual(controller.energy, 1)
    }

    func testIncreaseContrastEdgeSurvivesPause() {
        let paused = LightingIntensity.drawn(
            at: .ambient, strength: AmbientLightingController.pausedStrength,
            reduceMotion: false, reduceTransparency: false, increaseContrast: true
        )
        XCTAssertGreaterThanOrEqual(paused.edgeOpacity, 0.8)
        let ordinary = LightingIntensity.drawn(
            at: .ambient, strength: AmbientLightingController.pausedStrength,
            reduceMotion: false, reduceTransparency: false, increaseContrast: false
        )
        XCTAssertLessThan(ordinary.edgeOpacity, LightingIntensity.at(.ambient).edgeOpacity)
    }
}
