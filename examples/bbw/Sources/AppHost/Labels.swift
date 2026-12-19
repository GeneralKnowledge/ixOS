import Foundation

/// Words for people. Rust returns codes; the app chooses the words, so they
/// can be localized (docs/localization.md).
enum Labels {
    static func audit(_ status: String) -> String {
        switch status {
        case "published": "Analysed"
        case "insufficient_evidence": "Not enough evidence"
        case "under_review": "Under review"
        case "awaiting_analysis": "Awaiting analysis"
        case "withheld": "Withheld"
        case "failed": "Analysis failed"
        default: status
        }
    }

    static func verdict(_ label: String) -> String {
        switch label {
        case "SUPPORTED": "Supported by evidence"
        case "REFUTED": "Contradicted by evidence"
        case "NOT_ENOUGH_INFO": "Not enough information"
        case "CONFLICTING": "Evidence conflicts"
        default: label
        }
    }

    static func skeptic(_ verdict: String) -> String {
        switch verdict {
        case "upheld": "Skeptic: upheld"
        case "weakened": "Skeptic: weakened"
        case "overturned": "Skeptic: overturned"
        default: "Skeptic: \(verdict)"
        }
    }

    static func assessment(_ kind: String) -> String {
        switch kind {
        case "evidence": "Evidence"
        case "context": "Context"
        case "language": "Language"
        case "sourcing": "Sourcing"
        case "balance": "Balance"
        default: kind.capitalized
        }
    }

    static func basis(_ basis: String) -> String {
        switch basis {
        case "evidence": "Based on documents BBW fetched"
        case "text": "Based on the article's own wording"
        case "interpretation": "An interpretation"
        default: basis
        }
    }

    static func claimKind(_ kind: String) -> String {
        switch kind {
        case "fact": "Stated as fact"
        case "attributed": "Attributed"
        case "prediction": "Prediction"
        case "framing": "Framing"
        default: kind.capitalized
        }
    }
}
