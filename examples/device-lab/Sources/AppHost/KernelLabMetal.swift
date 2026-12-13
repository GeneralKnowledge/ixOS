#if canImport(Metal)
    import Foundation
    import Metal

    #if canImport(os)
        import os
    #endif

    enum KernelLabError: Error, CustomStringConvertible {
        case noDevice
        case compile(String)
        case tooHot
        case gpu(String)

        var description: String {
            switch self {
            case .noDevice: "No Metal device."
            case .compile(let message): "Metal compile failed: \(message)"
            case .tooHot: "The phone is hot (thermal state serious or critical); let it cool and run again."
            case .gpu(let message): message
            }
        }
    }

    /// Kernel Lab's Metal side: compiles `KernelLabShaders.source` on the
    /// phone, fills random ternary weights on the GPU in all three layouts
    /// (same values), checks every kernel against a CPU reference on sample
    /// rows, then times it.
    final class KernelLabMetal: KernelLabRunning, @unchecked Sendable {
        private let device: MTLDevice

        #if canImport(os)
            private static let log = Logger(subsystem: Bundle.main.bundleIdentifier ?? "DeviceLab", category: "kernel-lab")
        #endif

        static func make() -> KernelLabMetal? {
            MTLCreateSystemDefaultDevice().map(KernelLabMetal.init(device:))
        }

        init(device: MTLDevice) {
            self.device = device
        }

        func run(progress: @escaping @Sendable (String) -> Void) async throws -> [KernelLabResult] {
            try await Task.detached(priority: .userInitiated) {
                try self.runAll(progress: progress)
            }.value
        }

        static func note(_ line: String) {
            #if canImport(os)
                log.info("kernel-lab: \(line, privacy: .public)")
            #endif
        }

        // MARK: - The run

        private struct Args {
            var k: UInt32
            var rows: UInt32
            var nb: UInt32
            var total: UInt32
        }

        /// One shape's weights, `copies` times over so repeated dispatches
        /// read memory, not the GPU's caches.
        private struct Buffers {
            let q2: MTLBuffer
            let planeA: MTLBuffer
            let planeB: MTLBuffer
            let planeC: MTLBuffer
            let aos: MTLBuffer
            let copies: Int
        }

        // swift-only: benchmark settings of this Swift-only lab; Rust has no part in it.
        private static let maxColumns = 5
        /// Bytes each format's weights should cover, at least, per shape.
        private static let coldBytes = 160 << 20

        private func runAll(progress: @escaping @Sendable (String) -> Void) throws -> [KernelLabResult] {
            let thermal = ProcessInfo.processInfo.thermalState
            if thermal == .serious || thermal == .critical { throw KernelLabError.tooHot }
            let say: (String) -> Void = { line in
                Self.note(line)
                progress(line)
            }

            say("Compiling kernels…")
            let started = Date()
            let library: MTLLibrary
            do {
                library = try device.makeLibrary(source: KernelLabShaders.source, options: MTLCompileOptions())
            } catch {
                throw KernelLabError.compile(String(describing: error))
            }
            Self.note("compiled in \(String(format: "%.2f", Date().timeIntervalSince(started))) s on \(device.name)")

            var pipelines: [String: MTLComputePipelineState] = [:]
            func pipeline(_ name: String) throws -> MTLComputePipelineState {
                if let p = pipelines[name] { return p }
                guard let function = library.makeFunction(name: name) else {
                    throw KernelLabError.compile("no function \(name)")
                }
                let p = try device.makeComputePipelineState(function: function)
                pipelines[name] = p
                return p
            }
            guard let queue = device.makeCommandQueue() else { throw KernelLabError.noDevice }

            let maxK = KernelLabShape.all.map(\.k).max() ?? 0
            let maxRows = KernelLabShape.all.map(\.rows).max() ?? 0
            var activations = [Float](repeating: 0, count: Self.maxColumns * maxK)
            var seed: UInt32 = 0x1234_5678
            for i in activations.indices {
                seed = seed &* 1_664_525 &+ 1_013_904_223
                activations[i] = Float(Int32(bitPattern: seed)) / Float(Int32.max)
            }
            guard
                let x = device.makeBuffer(
                    bytes: activations, length: activations.count * 4, options: .storageModeShared),
                let dst = device.makeBuffer(length: Self.maxColumns * maxRows * 4, options: .storageModeShared)
            else { throw KernelLabError.gpu("Couldn't allocate the activation buffers.") }

            var results: [KernelLabResult] = []
            for (index, shape) in KernelLabShape.all.enumerated() {
                if ProcessInfo.processInfo.thermalState == .critical { throw KernelLabError.tooHot }
                say("Shape \(index + 1) of \(KernelLabShape.all.count): \(shape.name), filling weights…")
                let buffers = try fill(shape, pipeline: pipeline, queue: queue)
                let sample = Self.sampleRows(shape.rows)
                let reference = Self.reference(shape, q2: buffers.q2, x: activations, rows: sample)
                for variant in KernelLabVariant.allCases {
                    for columns in variant.columns {
                        say("\(shape.name): \(variant.title), \(columns) column\(columns == 1 ? "" : "s")")
                        let name =
                            switch variant {
                            case .q2: "kq2_c\(columns)"
                            case .prism: "kp_c\(columns)"
                            default: "kt_\(variant.rawValue)_c\(columns)"
                            }
                        let p = try pipeline(name)
                        let encode: (MTLComputeCommandEncoder, Int) -> Void = { encoder, copy in
                            self.encode(encoder, pipeline: p, variant: variant, columns: columns, shape: shape,
                                        buffers: buffers, copy: copy, x: x, dst: dst)
                        }
                        let error = try check(encode, queue: queue, variant: variant, shape: shape, columns: columns,
                                              dst: dst, reference: reference, rows: sample)
                        let micros = try time(encode, queue: queue, copies: buffers.copies,
                                              bytes: variant.weightBytes(k: shape.k, rows: shape.rows))
                        let result = KernelLabResult(shape: shape, variant: variant, columns: columns,
                                                     microseconds: micros, maxRelativeError: error)
                        Self.note(
                            "\(shape.name) \(variant.rawValue) c\(columns) \(String(format: "%.1f", micros)) us "
                                + "\(String(format: "%.1f", result.gigabytesPerSecond)) GB/s err \(error.map { String(format: "%.1e", $0) } ?? "-")")
                        results.append(result)
                    }
                }
            }
            for line in KernelLabReport(results: results).lines { Self.note(line) }
            return results
        }

        // MARK: - Weights

        private func fill(
            _ shape: KernelLabShape, pipeline: (String) throws -> MTLComputePipelineState, queue: MTLCommandQueue
        ) throws -> Buffers {
            let nb = shape.k / 128
            let blocks = shape.rows * nb
            let q2Bytes = KernelLabVariant.q2.weightBytes(k: shape.k, rows: shape.rows)
            let copies = max(1, (Self.coldBytes + q2Bytes - 1) / q2Bytes)
            let needed = copies * (q2Bytes + blocks * (16 + 8 + 4 + 28))
            #if os(iOS)
                let available = Int(os_proc_available_memory())
                if needed + (400 << 20) > available {
                    throw KernelLabError.gpu(
                        "\(shape.name) needs \(needed >> 20) MB and this app may use \(available >> 20) MB more.")
                }
            #endif
            func buffer(_ length: Int) throws -> MTLBuffer {
                guard length <= device.maxBufferLength,
                    let b = device.makeBuffer(length: length, options: .storageModeShared)
                else { throw KernelLabError.gpu("Couldn't allocate \(length >> 20) MB for \(shape.name).") }
                return b
            }
            let buffers = Buffers(
                q2: try buffer(copies * q2Bytes), planeA: try buffer(copies * blocks * 16),
                planeB: try buffer(copies * blocks * 8), planeC: try buffer(copies * blocks * 4),
                aos: try buffer(copies * blocks * 28), copies: copies)

            guard let command = queue.makeCommandBuffer(), let encoder = command.makeComputeCommandEncoder() else {
                throw KernelLabError.gpu("Couldn't start a command buffer.")
            }
            var q2Args = Args(
                k: UInt32(shape.k), rows: UInt32(shape.rows), nb: UInt32(nb),
                total: UInt32(copies * shape.rows * (shape.k / 64)))
            encoder.setComputePipelineState(try pipeline("fill_q2"))
            encoder.setBytes(&q2Args, length: MemoryLayout<Args>.stride, index: 0)
            encoder.setBuffer(buffers.q2, offset: 0, index: 1)
            encoder.dispatchThreads(
                MTLSize(width: Int(q2Args.total), height: 1, depth: 1),
                threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
            var tArgs = Args(k: UInt32(shape.k), rows: UInt32(shape.rows), nb: UInt32(nb), total: UInt32(copies * blocks))
            encoder.setComputePipelineState(try pipeline("fill_t"))
            encoder.setBytes(&tArgs, length: MemoryLayout<Args>.stride, index: 0)
            encoder.setBuffer(buffers.planeA, offset: 0, index: 1)
            encoder.setBuffer(buffers.planeB, offset: 0, index: 2)
            encoder.setBuffer(buffers.planeC, offset: 0, index: 3)
            encoder.setBuffer(buffers.aos, offset: 0, index: 4)
            encoder.dispatchThreads(
                MTLSize(width: Int(tArgs.total), height: 1, depth: 1),
                threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
            encoder.endEncoding()
            command.commit()
            command.waitUntilCompleted()
            if let error = command.error { throw KernelLabError.gpu("Filling weights failed: \(error)") }
            return buffers
        }

        private func encode(
            _ encoder: MTLComputeCommandEncoder, pipeline: MTLComputePipelineState, variant: KernelLabVariant,
            columns: Int, shape: KernelLabShape, buffers: Buffers, copy: Int, x: MTLBuffer, dst: MTLBuffer
        ) {
            let nb = shape.k / 128
            let blocks = shape.rows * nb
            var args = Args(k: UInt32(shape.k), rows: UInt32(shape.rows), nb: UInt32(nb), total: 0)
            encoder.setComputePipelineState(pipeline)
            encoder.setBytes(&args, length: MemoryLayout<Args>.stride, index: 0)
            encoder.setBuffer(x, offset: 0, index: 4)
            encoder.setBuffer(dst, offset: 0, index: 5)
            let groups = MTLSize(width: shape.rows / 16, height: 1, depth: 1)
            switch variant {
            case .q2:
                let bytes = variant.weightBytes(k: shape.k, rows: shape.rows)
                encoder.setBuffer(buffers.q2, offset: copy * bytes, index: 1)
                encoder.dispatchThreadgroups(groups, threadsPerThreadgroup: MTLSize(width: 64, height: 1, depth: 1))
            case .prism:
                encoder.setBuffer(buffers.aos, offset: copy * blocks * 28, index: 1)
                let prismGroups = MTLSize(width: (shape.rows + 7) / 8, height: 1, depth: 1)
                if columns == 1 {
                    // As PrismML's ggml-metal-ops: 8 rows, 1 simdgroup from 10240 rows, else 2 splitting K.
                    let simdgroups = shape.rows >= 10240 ? 1 : 2
                    encoder.setThreadgroupMemoryLength((512 + simdgroups * 8 * 4 + 15) / 16 * 16, index: 0)
                    encoder.dispatchThreadgroups(
                        prismGroups, threadsPerThreadgroup: MTLSize(width: 32 * simdgroups, height: 1, depth: 1))
                } else {
                    encoder.dispatchThreadgroups(prismGroups, threadsPerThreadgroup: MTLSize(width: 64, height: 1, depth: 1))
                }
            case .planes, .table, .aos, .raw:
                if variant == .aos {
                    encoder.setBuffer(buffers.aos, offset: copy * blocks * 28, index: 1)
                } else {
                    encoder.setBuffer(buffers.planeA, offset: copy * blocks * 16, index: 1)
                }
                encoder.setBuffer(buffers.planeB, offset: copy * blocks * 8, index: 2)
                encoder.setBuffer(buffers.planeC, offset: copy * blocks * 4, index: 3)
                encoder.setThreadgroupMemoryLength(1024, index: 0)
                encoder.dispatchThreadgroups(groups, threadsPerThreadgroup: MTLSize(width: 128, height: 1, depth: 1))
            }
        }

        // MARK: - Checking and timing

        /// Runs once on copy 0 and returns the largest error on the sample
        /// rows relative to the largest reference value (nil for raw).
        private func check(
            _ encode: (MTLComputeCommandEncoder, Int) -> Void, queue: MTLCommandQueue, variant: KernelLabVariant,
            shape: KernelLabShape, columns: Int, dst: MTLBuffer, reference: [[Double]], rows: [Int]
        ) throws -> Double? {
            memset(dst.contents(), 0, dst.length)
            guard let command = queue.makeCommandBuffer(), let encoder = command.makeComputeCommandEncoder() else {
                throw KernelLabError.gpu("Couldn't start a command buffer.")
            }
            encode(encoder, 0)
            encoder.endEncoding()
            command.commit()
            command.waitUntilCompleted()
            if let error = command.error { throw KernelLabError.gpu("\(variant.rawValue) failed: \(error)") }
            if variant == .raw { return nil }
            let out = dst.contents().bindMemory(to: Float.self, capacity: Self.maxColumns * shape.rows)
            var worst = 0.0
            var scale = 0.0
            for c in 0..<columns {
                for (i, row) in rows.enumerated() {
                    let want = reference[c][i]
                    worst = max(worst, abs(Double(out[c * shape.rows + row]) - want))
                    scale = max(scale, abs(want))
                }
            }
            return worst / max(scale, 1e-12)
        }

        /// Median GPU time of one dispatch, in microseconds.
        private func time(
            _ encode: (MTLComputeCommandEncoder, Int) -> Void, queue: MTLCommandQueue, copies: Int, bytes: Int
        ) throws -> Double {
            // About 40 MB of weights per command buffer, at least 3 dispatches.
            let reps = max(3, min(64, (40 << 20) / max(bytes, 1)))
            var samples: [Double] = []
            var copy = 0
            for round in 0..<6 {
                guard let command = queue.makeCommandBuffer(), let encoder = command.makeComputeCommandEncoder() else {
                    throw KernelLabError.gpu("Couldn't start a command buffer.")
                }
                for _ in 0..<reps {
                    encode(encoder, copy)
                    copy = (copy + 1) % copies
                }
                encoder.endEncoding()
                command.commit()
                command.waitUntilCompleted()
                if let error = command.error { throw KernelLabError.gpu("Timing failed: \(error)") }
                if round > 0 {  // the first round warms up
                    samples.append((command.gpuEndTime - command.gpuStartTime) * 1e6 / Double(reps))
                }
            }
            samples.sort()
            return samples[samples.count / 2]
        }

        /// Rows checked against the CPU: the first and last 8 and 48 spread between.
        private static func sampleRows(_ rows: Int) -> [Int] {
            var set = Set<Int>()
            for i in 0..<min(8, rows) {
                set.insert(i)
                set.insert(rows - 1 - i)
            }
            for i in 0..<48 { set.insert((i * 7919 + 13) % rows) }
            return set.sorted()
        }

        /// Exact products from the Q2_0 copy the GPU filled (the ternary
        /// layouts hold the same values), per column and sample row.
        private static func reference(_ shape: KernelLabShape, q2: MTLBuffer, x: [Float], rows: [Int]) -> [[Double]] {
            let perRow = shape.k / 64
            let bytes = q2.contents().bindMemory(to: UInt8.self, capacity: shape.rows * perRow * 18)
            var out = [[Double]](repeating: [Double](repeating: 0, count: rows.count), count: maxColumns)
            for (i, row) in rows.enumerated() {
                for j in 0..<perRow {
                    let block = bytes + (row * perRow + j) * 18
                    let d = Double(halfToFloat(UInt16(block[0]) | UInt16(block[1]) << 8))
                    for e in 0..<64 {
                        let code = Int((block[2 + e / 4] >> UInt8((e % 4) * 2)) & 3)
                        let w = Double(code - 1) * d
                        if w == 0 { continue }
                        let k = j * 64 + e
                        for c in 0..<maxColumns { out[c][i] += w * Double(x[c * shape.k + k]) }
                    }
                }
            }
            return out
        }

        /// IEEE half to float (Float16 isn't available on every host Swift builds for).
        static func halfToFloat(_ h: UInt16) -> Float {
            let sign: Float = (h & 0x8000) != 0 ? -1 : 1
            let exponent = Int((h >> 10) & 0x1f)
            let mantissa = Float(h & 0x3ff)
            if exponent == 0 { return sign * mantissa * pow(2, -24) }
            if exponent == 31 { return mantissa == 0 ? sign * .infinity : .nan }
            return sign * (1 + mantissa / 1024) * pow(2, Float(exponent - 15))
        }
    }
#endif
