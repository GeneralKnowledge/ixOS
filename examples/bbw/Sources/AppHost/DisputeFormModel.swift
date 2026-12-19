@preconcurrency import BBWFFI
import Foundation
import Observation

/// The "Challenge this claim" form. Rust checks the input and keeps the draft
/// pinned to the claim and the analysis revision the person was reading; this
/// model only holds what is typed and shows Rust's refusals by field.
@Observable
@MainActor
public final class DisputeFormModel {
    public let storyId: String
    public let claim: Claim
    public private(set) var draftId: Int64?

    public var reason = ""
    public var whatIsWrong = ""
    /// One link per line.
    public var links = ""
    /// One quotation per line.
    public var quotations = ""
    public var credit: Credit = .named
    public var pseudonym = ""
    public var confidentiality: Confidentiality = .public

    /// Rust's refusals, by field ("reason", "urls", "pseudonym", "claim").
    public private(set) var fieldErrors: [String: String] = [:]
    public private(set) var isSaving = false

    private let core: AppCore

    public init(core: AppCore, storyId: String, claim: Claim, draft: DisputeDraft? = nil) {
        self.core = core
        self.storyId = storyId
        self.claim = claim
        if let draft {
            draftId = draft.id
            reason = draft.input.reason
            whatIsWrong = draft.input.whatIsWrong
            links = draft.input.urls.joined(separator: "\n")
            quotations = draft.input.quotations.joined(separator: "\n")
            credit = draft.input.credit
            pseudonym = draft.input.pseudonym ?? ""
            confidentiality = draft.input.confidentiality
        }
    }

    var input: DisputeInput {
        DisputeInput(
            storyId: storyId,
            claimId: claim.id,
            reason: reason,
            whatIsWrong: whatIsWrong,
            urls: Self.lines(links),
            quotations: Self.lines(quotations),
            credit: credit,
            pseudonym: credit == .pseudonymous ? pseudonym : nil,
            confidentiality: confidentiality
        )
    }

    /// Saves the draft on the phone. Returns false with `fieldErrors` set when
    /// Rust refuses something.
    public func save() async -> Bool {
        isSaving = true
        defer { isSaving = false }
        do {
            let draft = try await core.saveDisputeDraft(id: draftId, input: input)
            draftId = draft.id
            fieldErrors = [:]
            return true
        } catch let AppError.InvalidInput(field, reason) {
            fieldErrors = [field: reason]
        } catch {
            fieldErrors = ["form": error.localizedDescription]
        }
        return false
    }

    static func lines(_ text: String) -> [String] {
        text.split(whereSeparator: \.isNewline).map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
    }
}
