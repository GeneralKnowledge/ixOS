#if os(iOS)
@preconcurrency import Metal
@preconcurrency import MetalKit
@preconcurrency import SoundscapeFFI
import SwiftUI
import UIKit

// The Experience's GPU worlds (docs/visual-engine.md), stage 1: one world,
// Flow, drawn by a fragment shader. The shader is Metal source compiled on
// the phone when the world opens (`makeLibrary(source:)`), because a Linux
// build can't compile `.metal` files ahead of time. Rust's `VisualGovernor`
// sets the frame rate and resolution from the phone's temperature, Low
// Power Mode, Reduce Motion and the measured GPU time.

/// What a world draws from at one moment, gathered by the Experience.
struct WorldSample {
    /// Bass, mid, treble and energy, each 0...1, already smoothed.
    var bass: Double = 0
    var mid: Double = 0
    var treble: Double = 0
    var energy: Double = 0
    /// 0...1, in time with Beats (or a slow breath).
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
    /// Set when the shader couldn't be built; the Experience then draws a
    /// Canvas scene instead.
    var failure: String?

    var summary: String {
        String(format: "%d fps · %d%% · %.1f ms GPU · %@",
               fps, Int((scale * 100).rounded()), gpuMilliseconds, thermal)
    }
}

/// The Flow world in a view.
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
            let renderer = try WorldRenderer(device: device, view: view, sample: sample, touch: touch, stats: stats)
            context.coordinator.renderer = renderer
            view.delegate = renderer
        } catch {
            report("The Flow world couldn't be built: \(error.localizedDescription)")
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
    private let pipeline: MTLRenderPipelineState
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

    init(device: MTLDevice, view: MTKView, sample: @escaping @MainActor () -> WorldSample,
         touch: WorldTouch, stats: WorldStats) throws {
        guard let queue = device.makeCommandQueue() else { throw Failure.noQueue }
        let library = try device.makeLibrary(source: FlowShader.source, options: nil)
        guard let vertex = library.makeFunction(name: "world_vertex") else { throw Failure.noFunction("world_vertex") }
        guard let fragment = library.makeFunction(name: "flow_fragment") else { throw Failure.noFunction("flow_fragment") }
        let descriptor = MTLRenderPipelineDescriptor()
        descriptor.vertexFunction = vertex
        descriptor.fragmentFunction = fragment
        descriptor.colorAttachments[0].pixelFormat = view.colorPixelFormat
        self.pipeline = try device.makeRenderPipelineState(descriptor: descriptor)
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
        var inputs: [SIMD4<Float>] = [
            SIMD4(Float(time), Float(size.width / max(size.height, 1)), Float(sample.bass), Float(sample.mid)),
            SIMD4(Float(sample.treble), Float(sample.energy), Float(sample.pulse), sample.calm ? 1 : 0),
            SIMD4(touchPoint.x, touchPoint.y, Float(touchStrength), 0),
        ]
        encoder.setRenderPipelineState(pipeline)
        encoder.setFragmentBytes(&inputs, length: MemoryLayout<SIMD4<Float>>.stride * inputs.count, index: 0)
        encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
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

/// The Flow world's shader, as Metal source. Colour fields warped through
/// layered noise (domain warping): bass warps further, mid adds detail,
/// treble shifts the colours and lights the ridges, energy brightens, the
/// pulse breathes, and a finger swirls the field. With `calm` (Dim Flashing
/// Lights) the ridge light and the breathing are kept small.
enum FlowShader {
    static let source = """
    #include <metal_stdlib>
    using namespace metal;

    struct VOut {
        float4 position [[position]];
        float2 uv;
    };

    // One triangle that covers the screen.
    vertex VOut world_vertex(uint id [[vertex_id]]) {
        float2 p = float2(float((id << 1) & 2), float(id & 2));
        VOut out;
        out.position = float4(p * 2.0 - 1.0, 0.0, 1.0);
        out.uv = float2(p.x, 1.0 - p.y);
        return out;
    }

    // a: time, aspect, bass, mid. b: treble, energy, pulse, calm.
    // c: touch x, touch y, touch strength.
    struct Inputs {
        float4 a;
        float4 b;
        float4 c;
    };

    static float hash(float2 p) {
        p = fract(p * float2(123.34, 456.21));
        p += dot(p, p + 45.32);
        return fract(p.x * p.y);
    }

    static float noise(float2 p) {
        float2 i = floor(p);
        float2 f = fract(p);
        float2 u = f * f * (3.0 - 2.0 * f);
        return mix(mix(hash(i), hash(i + float2(1.0, 0.0)), u.x),
                   mix(hash(i + float2(0.0, 1.0)), hash(i + float2(1.0, 1.0)), u.x), u.y);
    }

    static float layered(float2 p, int octaves) {
        float value = 0.0;
        float amplitude = 0.5;
        float2x2 turn = float2x2(float2(1.6, 1.2), float2(-1.2, 1.6));
        for (int i = 0; i < octaves; i++) {
            value += amplitude * noise(p);
            p = turn * p;
            amplitude *= 0.5;
        }
        return value;
    }

    static float3 palette(float t, float shift) {
        return 0.5 + 0.5 * cos(6.28318 * (t + float3(0.0, 0.33, 0.67) + shift));
    }

    fragment float4 flow_fragment(VOut in [[stage_in]], constant Inputs &k [[buffer(0)]]) {
        float time = k.a.x;
        float aspect = k.a.y;
        float bass = k.a.z;
        float mid = k.a.w;
        float treble = k.b.x;
        float energy = k.b.y;
        float pulse = k.b.z;
        float calm = k.b.w;

        float2 scale = float2(aspect, 1.0) * 3.0;
        float2 p = (in.uv - 0.5) * scale;

        // A finger swirls the field around it.
        float2 t = (k.c.xy - 0.5) * scale;
        float2 d = p - t;
        float swirl = k.c.z * exp(-dot(d, d) * 1.5) * 2.5;
        float s = sin(swirl);
        float c = cos(swirl);
        p = t + float2(c * d.x - s * d.y, s * d.x + c * d.y);

        int octaves = 4 + int(clamp(mid, 0.0, 1.0) * 2.0);
        float slow = time * 0.05;
        float2 q = float2(layered(p + slow, octaves),
                          layered(p + float2(5.2, 1.3) - slow, octaves));
        float warp = 1.5 + bass * 2.5;
        float2 r = float2(layered(p + warp * q + float2(1.7, 9.2) + 0.015 * time, octaves),
                          layered(p + warp * q + float2(8.3, 2.8) - 0.0126 * time, octaves));
        float f = layered(p + warp * r, octaves);

        float3 colour = palette(f + length(q) * 0.5, time * 0.01 + treble * 0.3);
        colour *= 0.35 + 0.9 * f * f + 0.25 * energy;
        float ridge = pow(saturate(1.0 - abs(f - 0.5) * 6.0), 6.0);
        colour += ridge * treble * mix(0.6, 0.15, calm);
        colour *= 1.0 + (pulse - 0.5) * mix(0.12, 0.03, calm);

        float edge = length((in.uv - 0.5) * float2(aspect, 1.0));
        colour *= 1.0 - smoothstep(0.3, 1.2, edge);
        return float4(colour, 1.0);
    }
    """
}
#endif
