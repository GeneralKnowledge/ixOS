@preconcurrency import ForgeFFI
import Foundation
import Observation

/// The llama.cpp models screen: which GGUF files are on the phone, their
/// downloads, and one AI Lab per model (AiLabLlama.swift runs them).
///
/// Downloads are ordinary foreground `URLSession` downloads: keep Device Lab
/// open until one finishes (1.2 GB for the 4B model).
@MainActor
@Observable
final class LlamaLabModel {
    enum FileState: Equatable {
        case missing
        case downloading(Double)
        case ready
        case failed(String)
    }

    /// The catalogue, plus the 9B with MTP from the laptop once its address
    /// is known.
    var files: [LlamaModelFile] {
        let host = laptopAddressValid ? (ServersModel.url(laptopAddress)?.host ?? "") : ""
        return LlamaModelFile.catalogue + [LlamaModelFile.bonsai9BMTP(host: host)].compactMap { $0 }
    }
    /// MTP drafts per pass (0 = off); kept between launches.
    var mtpDrafts: Int {
        didSet {
            defaults.set(mtpDrafts, forKey: LlamaRuntime.mtpDraftsKey)
            LlamaRuntime.shared.setMtpDrafts(mtpDrafts)
            refresh()
        }
    }
    /// The K/V cache format (lossy apart from 16-bit); kept between launches.
    var kvCache: LlamaKvCache {
        didSet {
            defaults.set(kvCache.rawValue, forKey: LlamaRuntime.kvCacheKey)
            LlamaRuntime.shared.setKvCache(kvCache)
            refresh()
        }
    }
    /// What drafting did since the model loaded, for the screen.
    private(set) var mtpStats: (drafts: Int, drafted: Int, accepted: Int)?
    /// The backends llama.cpp found ("MTL0, BLAS, CPU" on an iPhone).
    let backends: String
    private(set) var states: [String: FileState] = [:]
    /// Space this app may still use (iOS's "important usage" figure, which
    /// can be far below what Settings shows).
    private(set) var freeBytes: Int64?
    /// What iOS lets the app allocate now.
    private(set) var availableMemory: UInt64?
    private(set) var lastLoadSeconds: Double?

    @ObservationIgnored private var tasks: [String: URLSessionDownloadTask] = [:]
    @ObservationIgnored private var labs: [String: AiLabModel] = [:]

    // MARK: Laptop model

    /// What the laptop server check found.
    enum LaptopCheck: Equatable {
        case notChecked
        case checking
        case models([String])
        case failed(String)
    }

    /// The model server on the laptop, as typed ("100.x.y.z:8099"). Kept
    /// between launches.
    var laptopAddress: String {
        didSet {
            defaults.set(laptopAddress, forKey: Self.laptopAddressKey)
            if laptopAddress != oldValue { laptopLab = nil; laptopCheck = .notChecked }
        }
    }
    /// The model to ask; empty asks the server's default.
    var laptopModelName: String {
        didSet {
            defaults.set(laptopModelName, forKey: Self.laptopModelKey)
            if laptopModelName != oldValue { laptopLab = nil }
        }
    }
    private(set) var laptopCheck: LaptopCheck = .notChecked
    @ObservationIgnored private var laptopLab: AiLabModel?
    @ObservationIgnored private let defaults: UserDefaults

    static let laptopAddressKey = "llamaLab.laptopAddress"
    static let laptopModelKey = "llamaLab.laptopModel"

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        laptopAddress = defaults.string(forKey: Self.laptopAddressKey) ?? ""
        laptopModelName = defaults.string(forKey: Self.laptopModelKey) ?? ""
        let drafts = defaults.integer(forKey: LlamaRuntime.mtpDraftsKey)
        mtpDrafts = drafts
        let cache = LlamaKvCache(rawValue: defaults.integer(forKey: LlamaRuntime.kvCacheKey)) ?? .f16
        kvCache = cache
        LlamaRuntime.shared.setKvCache(cache)
        backends = LlamaProbe.describe()
        LlamaRuntime.shared.setMtpDrafts(drafts)
        refresh()
    }

    /// Whether the address can be used at all (the server isn't asked).
    var laptopAddressValid: Bool { laptopServerBaseUrl(address: laptopAddress) != nil }

    /// Asks the server which models it offers, off the main thread.
    func checkLaptop() async {
        let address = laptopAddress
        laptopCheck = .checking
        let result = await Task.detached { () -> LaptopCheck in
            do {
                return .models(try laptopServerModels(address: address))
            } catch LaptopModelError.BadAddress {
                return .failed("Type the server's address, such as 100.101.102.103:8099.")
            } catch LaptopModelError.Unreachable(let reason) {
                return .failed(reason)
            } catch {
                return .failed(error.localizedDescription)
            }
        }.value
        guard address == laptopAddress else { return }
        laptopCheck = result
        if case .models(let models) = result, laptopModelName.isEmpty, models.count == 1 {
            laptopModelName = models[0]
        }
    }

    /// AI Lab on the laptop's model (made again when the address or model
    /// changes); nil for an unusable address.
    func laptopAiLab() -> AiLabModel? {
        if let laptopLab { return laptopLab }
        let name = laptopModelName.trimmingCharacters(in: .whitespaces)
        guard
            let lab = try? AiLab.laptop(
                address: laptopAddress, model: name.isEmpty ? nil : name, contextTokens: nil)
        else { return nil }
        let model = AiLabModel(lab: lab, structured: nil)
        laptopLab = model
        return model
    }

    func state(_ file: LlamaModelFile) -> FileState { states[file.id] ?? .missing }

    func refresh() {
        for file in files where tasks[file.id] == nil {
            if file.isDownloaded {
                states[file.id] = .ready
            } else if case .failed = states[file.id] {
                // Keep the error on screen until the next try.
            } else {
                states[file.id] = .missing
            }
        }
        freeBytes = Self.freeSpace()
        availableMemory = LlamaRuntime.availableMemory()
        lastLoadSeconds = LlamaRuntime.shared.lastLoadSeconds
        mtpStats = LlamaRuntime.shared.mtpStats()
    }

    /// AI Lab running this model (made once per model).
    func lab(for file: LlamaModelFile) -> AiLabModel {
        if let lab = labs[file.id] { return lab }
        let lab = AiLabModel(lab: AiLab(model: LlamaCppModel(file: file)), structured: nil)
        labs[file.id] = lab
        return lab
    }

    func download(_ file: LlamaModelFile) {
        guard tasks[file.id] == nil, let destination = file.localURL else { return }
        refresh()
        let headroom: Int64 = 200_000_000
        if let free = freeBytes, free < file.bytes + headroom {
            states[file.id] = .failed(
                "Needs about \(Format.storage(UInt64(file.bytes + headroom))) free; this app can use \(Format.storage(UInt64(max(free, 0)))). Free some space and try again."
            )
            return
        }
        let id = file.id
        let task = URLSession.shared.downloadTask(with: file.url) { temporary, response, error in
            // Runs off the main thread; the file must move before it returns.
            var failure: String?
            var cancelled = false
            if let error {
                cancelled = (error as NSError).code == NSURLErrorCancelled
                failure = cancelled ? nil : error.localizedDescription
            } else if let http = response as? HTTPURLResponse, http.statusCode != 200 {
                failure = "The server answered \(http.statusCode)."
            } else if let temporary {
                do {
                    try? FileManager.default.removeItem(at: destination)
                    try FileManager.default.moveItem(at: temporary, to: destination)
                } catch {
                    failure = "Could not save the model: \(error.localizedDescription)"
                }
            }
            Task { @MainActor [weak self] in
                self?.finished(id, failure: failure, cancelled: cancelled)
            }
        }
        tasks[id] = task
        states[id] = .downloading(0)
        task.resume()
        let started = ObjectIdentifier(task)
        Task { [weak self] in
            while let self, let running = self.tasks[id], ObjectIdentifier(running) == started {
                self.states[id] = .downloading(running.progress.fractionCompleted)
                try? await Task.sleep(for: .milliseconds(500))
            }
        }
    }

    func cancel(_ file: LlamaModelFile) {
        tasks[file.id]?.cancel()
    }

    func remove(_ file: LlamaModelFile) {
        guard let url = file.localURL else { return }
        LlamaRuntime.shared.unload(path: url.path)
        try? FileManager.default.removeItem(at: url)
        states[file.id] = .missing
        refresh()
    }

    private func finished(_ id: String, failure: String?, cancelled: Bool) {
        tasks[id] = nil
        if let failure {
            states[id] = .failed(failure)
        } else if cancelled {
            states[id] = .missing
        }
        refresh()
    }

    private static func freeSpace() -> Int64? {
        guard let folder = try? LlamaModelFile.folder,
            let values = try? folder.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey])
        else { return nil }
        return values.volumeAvailableCapacityForImportantUsage
    }
}
