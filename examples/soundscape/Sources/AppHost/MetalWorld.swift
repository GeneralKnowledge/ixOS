#if os(iOS)
@preconcurrency import Metal
@preconcurrency import MetalKit
@preconcurrency import SoundscapeFFI
import SwiftUI
import UIKit

// The Experience's GPU worlds (docs/visual-engine.md): Bloom, Flow and
// Tunnel, each a fragment shader in `WorldShaders.swift`, compiled on the
// phone when the Experience opens (`makeLibrary(source:)`), because a Linux
// build can't compile `.metal` files ahead of time. Each frame draws the
// scene frame's layers in order: one world, or two while Rust's director
// cross-fades from one preset to the next. Rust's `VisualGovernor`
// sets the frame rate and resolution from the phone's temperature, Low
// Power Mode, Reduce Motion and the measured GPU time.

/// What a world draws from at one moment, gathered by the Experience.
struct WorldSample {
    /// Rust's scene frame: eased levels, travel, glow, hue, shockwaves,
    /// and the layers to draw (world, palette, shape, opacity).
    var frame: SceneFrame
    /// 0...1, in time with Beats or the music's beat (or a slow breath).
    var pulse: Double = 0.5
    /// Dim Flashing Lights: brightness may only drift.
    var calm = false
    var reduceMotion = false
    var soundPlaying = false
}

/// Where a finger is on the world, 0...1 across and down. Main actor only.
@MainActor
final class WorldTouch {
    var point = CGPoint(x: 0.5, y: 0.5)
    var isDown = false
}

/// How the world is drawing, for Show Performance and for failures.
@MainActor
@Observable
final class WorldStats {
    var fps = 0
    var scale = 1.0
    var gpuMilliseconds = 0.0
    var thermal = "Nominal"
    /// Why the worlds couldn't be built; the Experience then draws Garden
    /// on Canvas.
    var failure: String?

    var summary: String {
        String(format: "%d fps · %d%% · %.1f ms GPU · %@",
               fps, Int((scale * 100).rounded()), gpuMilliseconds, thermal)
    }
}

/// The GPU worlds in a view.
struct MetalWorldView: UIViewRepresentable {
    let sample: @MainActor () -> WorldSample
    let touch: WorldTouch
    let stats: WorldStats

    final class Coordinator {
        var renderer: WorldRenderer?
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> MTKView {
        let view = MTKView()
        view.isUserInteractionEnabled = false
        view.colorPixelFormat = .bgra8Unorm
        view.framebufferOnly = true
        view.autoResizeDrawable = false
        view.enableSetNeedsDisplay = false
        view.isPaused = false
        view.backgroundColor = .black
        guard let device = MTLCreateSystemDefaultDevice() else {
            report("This iPhone has no Metal device.")
            return view
        }
        view.device = device
        do {
            let renderer = try WorldRenderer(device: device, view: view, sample: sample,
                                             touch: touch, stats: stats)
            context.coordinator.renderer = renderer
            view.delegate = renderer
        } catch {
            report("The worlds couldn't be built: \(error.localizedDescription)")
            view.isPaused = true
        }
        return view
    }

    /// After this update, so the view isn't changed while it is drawn.
    private func report(_ failure: String) {
        let stats = stats
        Task { @MainActor in stats.failure = failure }
    }

    func updateUIView(_ view: MTKView, context: Context) {
        context.coordinator.renderer?.sample = sample
    }

    static func dismantleUIView(_ view: MTKView, coordinator: Coordinator) {
        view.isPaused = true
        view.delegate = nil
        coordinator.renderer = nil
    }
}

/// The GPU time of the last finished frame, written on Metal's completion
/// thread and read on the main thread.
final class GPUTiming: @unchecked Sendable {
    private let lock = NSLock()
    private var seconds: Double?

    func record(_ value: Double) {
        lock.lock()
        seconds = value
        lock.unlock()
    }

    /// The latest time, once: nil until another frame finishes.
    func take() -> Double? {
        lock.lock()
        defer { lock.unlock() }
        let value = seconds
        seconds = nil
        return value
    }
}

@MainActor
final class WorldRenderer: NSObject, MTKViewDelegate {
    enum Failure: LocalizedError {
        case noQueue
        case noFunction(String)

        var errorDescription: String? {
            switch self {
            case .noQueue: "Metal gave no command queue."
            case .noFunction(let name): "The shader has no \(name)."
            }
        }
    }

    var sample: @MainActor () -> WorldSample
    private let queue: MTLCommandQueue
    private let pipelines: [SceneWorld: MTLRenderPipelineState]
    private let touch: WorldTouch
    private let stats: WorldStats
    private let timing = GPUTiming()
    private let governor: VisualGovernor
    private var conditions: VisualConditions
    private var time = 0.0
    private var last = CACurrentMediaTime()
    private var touchStrength = 0.0
    private var touchPoint = SIMD2<Float>(0.5, 0.5)
    private var lastConditionsCheck = 0.0
    private var framesSinceStats = 0
    private var lastStats = CACurrentMediaTime()
    private var plan = VisualPlan(fps: 30, scale: 1)

    init(device: MTLDevice, view: MTKView,
         sample: @escaping @MainActor () -> WorldSample, touch: WorldTouch, stats: WorldStats) throws {
        guard let queue = device.makeCommandQueue() else { throw Failure.noQueue }
        let library = try device.makeLibrary(source: WorldShader.source, options: nil)
        guard let vertex = library.makeFunction(name: "world_vertex") else { throw Failure.noFunction("world_vertex") }
        var pipelines: [SceneWorld: MTLRenderPipelineState] = [:]
        for world in [SceneWorld.bloom, .flow, .tunnel] {
            let name = world.fragment
            guard let fragment = library.makeFunction(name: name) else { throw Failure.noFunction(name) }
            let descriptor = MTLRenderPipelineDescriptor()
            descriptor.vertexFunction = vertex
            descriptor.fragmentFunction = fragment
            // A layer lies over the one below at its opacity, given as the
            // blend colour: result = layer × opacity + below × (1 − opacity).
            let colour = descriptor.colorAttachments[0]!
            colour.pixelFormat = view.colorPixelFormat
            colour.isBlendingEnabled = true
            colour.rgbBlendOperation = .add
            colour.alphaBlendOperation = .add
            colour.sourceRGBBlendFactor = .blendColor
            colour.sourceAlphaBlendFactor = .blendAlpha
            colour.destinationRGBBlendFactor = .oneMinusBlendColor
            colour.destinationAlphaBlendFactor = .oneMinusBlendAlpha
            pipelines[world] = try device.makeRenderPipelineState(descriptor: descriptor)
        }
        self.pipelines = pipelines
        self.queue = queue
        self.sample = sample
        self.touch = touch
        self.stats = stats
        let first = sample()
        self.conditions = Self.conditions(view: view, sample: first)
        self.governor = VisualGovernor(conditions: conditions)
        super.init()
        apply(governor.plan(), to: view)
    }

    nonisolated func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {}

    nonisolated func draw(in view: MTKView) {
        MainActor.assumeIsolated { self.render(view) }
    }

    private func render(_ view: MTKView) {
        let now = CACurrentMediaTime()
        let dt = min(max(now - last, 0), 0.1)
        last = now
        let sample = sample()
        time += dt * (sample.reduceMotion ? 0.2 : 1)
        followTouch(dt)
        checkConditions(view: view, sample: sample, now: now)
        resize(view)

        guard let pass = view.currentRenderPassDescriptor,
              let drawable = view.currentDrawable,
              let buffer = queue.makeCommandBuffer(),
              let encoder = buffer.makeRenderCommandEncoder(descriptor: pass)
        else { return }
        let size = view.drawableSize
        let aspect = size.width / max(size.height, 1)
        let finger = SIMD4(touchPoint.x, touchPoint.y, Float(touchStrength), 0)
        for layer in sample.frame.layers where layer.opacity > 0.001 {
            guard let pipeline = pipelines[layer.world] else { continue }
            var inputs = Self.inputs(sample, layer: layer, time: time, aspect: aspect, touch: finger)
            let opacity = Float(min(max(layer.opacity, 0), 1))
            encoder.setRenderPipelineState(pipeline)
            encoder.setBlendColor(red: opacity, green: opacity, blue: opacity, alpha: opacity)
            encoder.setFragmentBytes(&inputs, length: MemoryLayout<SIMD4<Float>>.stride * inputs.count, index: 0)
            encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        }
        encoder.endEncoding()
        let timing = timing
        buffer.addCompletedHandler { finished in
            let gpu = finished.gpuEndTime - finished.gpuStartTime
            if gpu > 0 { timing.record(gpu) }
        }
        buffer.present(drawable)
        buffer.commit()

        if let gpu = timing.take() {
            apply(governor.frame(gpuSeconds: gpu), to: view)
            stats.gpuMilliseconds += (gpu * 1000 - stats.gpuMilliseconds) * 0.1
        }
        framesSinceStats += 1
        if now - lastStats >= 0.5 {
            stats.fps = Int((Double(framesSinceStats) / (now - lastStats)).rounded())
            framesSinceStats = 0
            lastStats = now
        }
    }

    /// The shader's `Inputs`, in its order (WorldShaders.swift).
    private static func inputs(_ sample: WorldSample, layer: SceneLayer, time: Double, aspect: Double,
                               touch: SIMD4<Float>) -> [SIMD4<Float>] {
        let frame = sample.frame
        func four(_ values: [Double], from start: Int) -> SIMD4<Float> {
            func at(_ i: Int) -> Float { i < values.count ? Float(values[i]) : 0 }
            return SIMD4(at(start), at(start + 1), at(start + 2), at(start + 3))
        }
        /// Three values and a 0, for a palette term.
        func three(_ values: [Double], from start: Int) -> SIMD4<Float> {
            var value = four(values, from: start)
            value.w = 0
            return value
        }
        var withTravel = touch
        withTravel.w = Float(frame.travel)
        let palette = layer.palette
        let shape = layer.shape
        return [
            SIMD4(Float(time), Float(aspect), Float(frame.bass), Float(frame.mid)),
            SIMD4(Float(frame.treble), Float(frame.energy), Float(sample.pulse), sample.calm ? 1 : 0),
            withTravel,
            SIMD4(Float(frame.glow), Float(frame.hue), frame.hearing ? 1 : 0, 0),
            four(frame.bands, from: 0),
            four(frame.bands, from: 4),
            four(frame.shockAges, from: 0),
            four(frame.shockPowers, from: 0),
            three(palette, from: 0),
            three(palette, from: 3),
            three(palette, from: 6),
            three(palette, from: 9),
            SIMD4(Float(shape.symmetry), Float(shape.density), Float(shape.detail), Float(shape.haze)),
            SIMD4(Float(shape.streaks), Float(shape.eye), Float(shape.face), 0),
        ]
    }

    /// A finger swirls the flow where it is; the swirl fades after it lifts.
    private func followTouch(_ dt: Double) {
        if touch.isDown {
            touchStrength += (1 - touchStrength) * min(dt * 6, 1)
            let target = SIMD2<Float>(Float(touch.point.x), Float(touch.point.y))
            touchPoint += (target - touchPoint) * Float(min(dt * 10, 1))
        } else {
            touchStrength *= exp(-dt * 1.2)
        }
    }

    /// Temperature and Low Power Mode, checked about once a second.
    private func checkConditions(view: MTKView, sample: WorldSample, now: Double) {
        guard now - lastConditionsCheck >= 1 else { return }
        lastConditionsCheck = now
        let fresh = Self.conditions(view: view, sample: sample)
        stats.thermal = Self.name(fresh.thermal)
        if fresh != conditions {
            conditions = fresh
            apply(governor.setConditions(conditions: fresh), to: view)
        }
    }

    private func apply(_ plan: VisualPlan, to view: MTKView) {
        self.plan = plan
        let fps = Int(plan.fps)
        if view.preferredFramesPerSecond != fps { view.preferredFramesPerSecond = fps }
        resize(view)
        stats.scale = plan.scale
    }

    /// The drawable follows the view's size at the plan's resolution.
    private func resize(_ view: MTKView) {
        let pixels = view.traitCollection.displayScale * plan.scale
        let wanted = CGSize(width: (view.bounds.width * pixels).rounded(),
                            height: (view.bounds.height * pixels).rounded())
        if wanted.width > 0, wanted.height > 0, wanted != view.drawableSize {
            view.drawableSize = wanted
        }
    }

    private static func conditions(view: MTKView, sample: WorldSample) -> VisualConditions {
        let process = ProcessInfo.processInfo
        let thermal: Thermal = switch process.thermalState {
        case .nominal: .nominal
        case .fair: .fair
        case .serious: .serious
        case .critical: .critical
        @unknown default: .serious
        }
        return VisualConditions(
            maxFps: UInt32(max(view.window?.screen.maximumFramesPerSecond ?? 60, 1)),
            thermal: thermal,
            lowPower: process.isLowPowerModeEnabled,
            reduceMotion: sample.reduceMotion,
            soundPlaying: sample.soundPlaying
        )
    }

    private static func name(_ thermal: Thermal) -> String {
        switch thermal {
        case .nominal: "Nominal"
        case .fair: "Fair"
        case .serious: "Serious"
        case .critical: "Critical"
        }
    }
}
#endif
