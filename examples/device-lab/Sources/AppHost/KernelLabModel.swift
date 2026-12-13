import Foundation
import Observation

/// Kernel Lab: times hand-written Metal mat-vec kernels on the phone's GPU
/// for Bonsai's ternary weights, Q2_0 (llama.cpp's format) against a
/// 1.75-bit ternary format, and one weight read feeding 1, 2, 3 and 5
/// activation columns. Step 1 of examples/device-lab/docs/metal-kernels-plan.md.
/// The Metal side is `KernelLabMetal.swift`; this file is the screen's state
/// and the arithmetic on the timings, so it compiles and tests on Linux.

/// A weight matrix shape, with its share of one 9B token's weight bytes.
struct KernelLabShape: Hashable, Sendable {
    let name: String
    /// Weights per row (the activation length).
    let k: Int
    let rows: Int
    /// Fraction of Bonsai-2-9B's per-token weight bytes this shape stands
    /// for; 0 for shapes shown for information only.
    let share: Double

    /// Bonsai-2-9B (hidden 4096, FFN 12288, vocabulary 248,320, 32 layers):
    /// FFN gate and up 36%, FFN down 18%, the attention and DeltaNet
    /// projections (as a square 4096 matrix) 35%, the tied output head 11%.
    static let all: [KernelLabShape] = [
        KernelLabShape(name: "ffn up 4096→12288", k: 4096, rows: 12288, share: 0.36),
        KernelLabShape(name: "ffn down 12288→4096", k: 12288, rows: 4096, share: 0.18),
        KernelLabShape(name: "proj 4096→4096", k: 4096, rows: 4096, share: 0.35),
        KernelLabShape(name: "head 4096→248320", k: 4096, rows: 248_320, share: 0.11),
        KernelLabShape(name: "4B-like 2560→9216", k: 2560, rows: 9216, share: 0),
    ]
}

/// A kernel layout under test.
enum KernelLabVariant: String, CaseIterable, Sendable {
    /// llama.cpp b12596's Q2_0 mat-vec (2.25 bits per weight).
    case q2
    /// Ternary, 1.75 bits per weight, split into planes, arithmetic decode.
    case planes
    /// The same planes, decoded through a 256-entry byte table.
    case table
    /// Ternary in 28-byte blocks as stored on disk, arithmetic decode.
    case aos
    /// PrismML's own PTQ1_0 kernels from their llama.cpp fork, on the same
    /// blocks: their 1-column default and their multi-column kernel.
    case prism
    /// Reads the ternary planes and throws them away: the speed limit.
    case raw

    var title: String {
        switch self {
        case .q2: "Q2_0 (llama.cpp)"
        case .planes: "Ternary, planes"
        case .table: "Ternary, byte table"
        case .aos: "Ternary, blocks"
        case .prism: "PTQ1_0 (PrismML fork)"
        case .raw: "Raw read (limit)"
        }
    }

    var isTernary: Bool { self == .planes || self == .table || self == .aos || self == .prism }

    /// Weight bytes for a matrix of `k` x `rows`.
    func weightBytes(k: Int, rows: Int) -> Int {
        switch self {
        case .q2: rows * (k / 64) * 18
        case .planes, .table, .aos, .prism, .raw: rows * (k / 128) * 28
        }
    }

    /// The column counts measured.
    var columns: [Int] { self == .raw ? [1] : [1, 2, 3, 5] }
}

/// One kernel timed on one shape.
struct KernelLabResult: Identifiable, Hashable, Sendable {
    var id: String { "\(shape.name)/\(variant.rawValue)/\(columns)" }
    let shape: KernelLabShape
    let variant: KernelLabVariant
    let columns: Int
    /// Median GPU time of one dispatch.
    let microseconds: Double
    /// Largest error against the CPU reference, relative to the largest
    /// reference value; nil where the kernel computes nothing (raw).
    let maxRelativeError: Double?

    var weightBytes: Int { variant.weightBytes(k: shape.k, rows: shape.rows) }
    var gigabytesPerSecond: Double { Double(weightBytes) / (microseconds * 1e3) }
    /// Float sums in another order differ around 1e-6; a wrong kernel is off by far more.
    var passed: Bool { (maxRelativeError ?? 0) < 1e-3 }
}

/// What a run measured, ready to show and share.
struct KernelLabReport: Sendable {
    let results: [KernelLabResult]
    /// The 9B's measured speed with Q2_0 on this phone (tok/s), which the
    /// projection scales.
    static let baselineTokensPerSecond = 18.7

    func result(_ shape: KernelLabShape, _ variant: KernelLabVariant, columns: Int = 1) -> KernelLabResult? {
        results.first { $0.shape == shape && $0.variant == variant && $0.columns == columns }
    }

    /// Time of `variant` relative to Q2_0 over one 9B token (shapes
    /// weighted by their share), or nil if a shape is missing or failed.
    func timeRatio(_ variant: KernelLabVariant) -> Double? {
        var ratio = 0.0
        var weight = 0.0
        for shape in KernelLabShape.all where shape.share > 0 {
            guard let base = result(shape, .q2), base.passed,
                let other = result(shape, variant), other.passed
            else { return nil }
            ratio += shape.share * other.microseconds / base.microseconds
            weight += shape.share
        }
        return weight > 0 ? ratio / weight : nil
    }

    /// The fastest ternary layout that computed the right answer everywhere.
    var bestTernary: (variant: KernelLabVariant, ratio: Double)? {
        KernelLabVariant.allCases.filter(\.isTernary)
            .compactMap { v in timeRatio(v).map { (v, $0) } }
            .min { $0.1 < $1.1 }
    }

    /// Projected 9B decode speed with the best ternary layout.
    var projectedTokensPerSecond: Double? {
        bestTernary.map { Self.baselineTokensPerSecond / $0.ratio }
    }

    /// Cost of one column when `columns` share a weight read, as a
    /// fraction of a lone column's time (1 = no saving).
    func perColumnCost(_ shape: KernelLabShape, _ variant: KernelLabVariant, columns: Int) -> Double? {
        guard let one = result(shape, variant), let many = result(shape, variant, columns: columns),
            one.passed, many.passed
        else { return nil }
        return many.microseconds / (Double(columns) * one.microseconds)
    }

    /// The lines shown under "Verdict", copied and logged.
    var lines: [String] {
        var out: [String] = []
        let failed = results.filter { !$0.passed }
        if !failed.isEmpty {
            out.append("WRONG OUTPUT: " + failed.map { "\($0.variant.rawValue) c\($0.columns) \($0.shape.name)" }
                .joined(separator: ", "))
        }
        if let best = bestTernary, let tps = projectedTokensPerSecond {
            out.append(
                "Best ternary: \(best.variant.title), \(Self.format(1 / best.ratio))x Q2_0's speed per token "
                    + "→ 9B about \(Self.format(tps, digits: 1)) tok/s (Q2_0 \(Self.baselineTokensPerSecond)).")
        } else {
            out.append("No ternary layout passed on every 9B shape.")
        }
        let ours = [KernelLabVariant.planes, .table, .aos].compactMap { v in timeRatio(v).map { (v, $0) } }
            .min { $0.1 < $1.1 }
        if let ours, let prism = timeRatio(.prism) {
            out.append(
                "Ours (\(ours.0.rawValue)) vs PrismML's PTQ1_0 kernel: \(Self.format(prism / ours.1))x "
                    + "(above 1 means ours is faster).")
        }
        for shape in KernelLabShape.all {
            guard let q2 = result(shape, .q2) else { continue }
            var parts = ["\(shape.name): Q2_0 \(Self.format(q2.gigabytesPerSecond, digits: 1)) GB/s"]
            for v in KernelLabVariant.allCases where v != .q2 {
                if let r = result(shape, v) {
                    parts.append("\(v.rawValue) \(Self.format(r.gigabytesPerSecond, digits: 1))\(r.passed ? "" : " FAIL")")
                }
            }
            out.append(parts.joined(separator: ", "))
        }
        for shape in KernelLabShape.all where shape.share > 0 {
            for v in [KernelLabVariant.q2, bestTernary?.variant ?? .planes] {
                let costs = [2, 3, 5].compactMap { c in
                    perColumnCost(shape, v, columns: c).map { "\(c) cols \(Self.format($0))" }
                }
                if !costs.isEmpty {
                    out.append("Reuse, \(v.rawValue) on \(shape.name), time per column vs 1: " + costs.joined(separator: ", "))
                }
            }
        }
        return out
    }

    static func format(_ value: Double, digits: Int = 2) -> String {
        String(format: "%.\(digits)f", value)
    }
}

/// Runs the kernels; the phone's is Metal (`KernelLabMetal`).
protocol KernelLabRunning: Sendable {
    /// Times every variant on every shape; `progress` gets one line per step.
    func run(progress: @escaping @Sendable (String) -> Void) async throws -> [KernelLabResult]
}

@MainActor
@Observable
final class KernelLabModel {
    private(set) var status = "Not run yet. A run takes about a minute; keep Device Lab open."
    private(set) var running = false
    private(set) var report: KernelLabReport?
    private(set) var error: String?

    @ObservationIgnored private let runner: (any KernelLabRunning)?

    init(runner: (any KernelLabRunning)?) {
        self.runner = runner
        if runner == nil { status = "Metal isn't available here." }
    }

    var canRun: Bool { runner != nil && !running }

    /// Everything a person would paste into a thread.
    var shareText: String {
        var lines = ["Kernel Lab (\(KernelLabModel.deviceLine))"]
        lines += report?.lines ?? [status]
        if let error { lines.append("Error: \(error)") }
        lines += (report?.results ?? []).map {
            "\($0.shape.name) \($0.variant.rawValue) c\($0.columns): "
                + "\(KernelLabReport.format($0.microseconds, digits: 1)) us, "
                + "\(KernelLabReport.format($0.gigabytesPerSecond, digits: 1)) GB/s"
                + ($0.maxRelativeError.map { ", err \(String(format: "%.1e", $0))" } ?? "")
        }
        return lines.joined(separator: "\n")
    }

    static var deviceLine: String {
        "\(ProcessInfo.processInfo.operatingSystemVersionString), \(ProcessInfo.processInfo.activeProcessorCount) CPU cores"
    }

    func run() async {
        guard let runner, !running else { return }
        running = true
        error = nil
        report = nil
        status = "Starting…"
        do {
            let results = try await runner.run { line in
                Task { @MainActor [weak self] in self?.status = line }
            }
            report = KernelLabReport(results: results)
            status = "Done: \(results.count) measurements."
        } catch {
            self.error = String(describing: error)
            status = "Stopped."
        }
        running = false
    }
}
