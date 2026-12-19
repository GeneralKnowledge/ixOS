@preconcurrency import BBWFFI
import ForgeUI
import SwiftUI

extension BBWTextStyle {
    /// The token's type role as a Dynamic Type font: headlines in the system
    /// serif (New York), labels in the system monospaced face.
    var font: Font {
        let textStyle: Font.TextStyle =
            switch style {
            case .largeTitle: .largeTitle
            case .title: .title
            case .title2: .title2
            case .title3: .title3
            case .body: .body
            case .subheadline: .subheadline
            case .caption: .caption
            }
        let design: Font.Design =
            switch family {
            case .display: .serif
            case .text: .default
            case .label: .monospaced
            }
        let weight: Font.Weight = family == .display ? .semibold : (family == .label ? .medium : .regular)
        return .system(textStyle, design: design, weight: weight)
    }
}

extension View {
    func bbw(_ style: BBWTextStyle) -> some View {
        font(style.font)
            .tracking(style.tracking)
            .textCase(style.uppercase ? .uppercase : nil)
    }
}

/// A status as a coloured label, toned from the shared status map.
struct AuditBadge: View {
    let status: String
    var body: some View {
        ForgeStatus(Labels.audit(status), tone: BBWStatusTone.audit[status] ?? .neutral)
    }
}

/// Fictional demonstration stories say so wherever they appear.
struct DemoBadge: View {
    var body: some View {
        ForgeBadge("Fictional demo", systemImage: "theatermasks", tone: BBWStatusTone.content["demo"] ?? .neutral)
    }
}

/// The parody notice, shown on every screen that shows stories.
struct ParodyNotice: View {
    var body: some View {
        Text("BBW is an independent parody and accountability project. It is not the BBC and is not affiliated with it.")
            .bbw(BBWType.small)
            .foregroundStyle(.secondary)
            .accessibilityIdentifier("notice.parody")
    }
}

/// One story in a list: BBW's headline when it has analysed the story, the
/// original's otherwise, with where and what it is about.
struct StoryRow: View {
    let story: StoryCard
    let model: BBWModel

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(kicker)
                .bbw(BBWType.label)
                .foregroundStyle(.secondary)
            Text(story.bbwHeadline ?? story.headline)
                .bbw(BBWType.h3)
                .fixedSize(horizontal: false, vertical: true)
            if story.bbwHeadline != nil {
                Text("Original: \(story.headline)")
                    .bbw(BBWType.small)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
            HStack(spacing: 6) {
                AuditBadge(status: story.auditStatus)
                if story.demo { DemoBadge() }
                if let minutes = story.readMinutes {
                    Text("\(minutes) min").bbw(BBWType.small).foregroundStyle(.secondary)
                }
            }
        }
        .padding(.vertical, 4)
        .accessibilityElement(children: .combine)
    }

    private var kicker: String {
        let subject = model.categoryName(story.primaryCategory) ?? "UK"
        let place = story.places.first ?? story.areas.first.map { model.areaName($0) } ?? "UK-wide"
        return "\(subject) · \(place)"
    }
}

/// A small, horizontally scrolling list of choices (subjects, nations).
struct ChipBar<Item: Identifiable>: View where Item.ID == String {
    let items: [Item]
    let title: (Item) -> String
    @Binding var selection: String?
    let allTitle: String
    let identifier: String

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                chip(allTitle, selected: selection == nil) { selection = nil }
                    .accessibilityIdentifier("\(identifier).all")
                ForEach(items) { item in
                    chip(title(item), selected: selection == item.id) {
                        selection = selection == item.id ? nil : item.id
                    }
                    .accessibilityIdentifier("\(identifier).\(item.id)")
                }
            }
            .padding(.horizontal)
        }
    }

    private func chip(_ text: String, selected: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(text).bbw(BBWType.small)
        }
        .buttonStyle(.forgeChoice(isSelected: selected))
    }
}

extension Category: @retroactive Identifiable {}
extension Area: @retroactive Identifiable {}
extension Investigation: @retroactive Identifiable {}
extension StoryCard: @retroactive Identifiable {}
extension SavedStory: @retroactive Identifiable {
    public var id: String { storyId }
}
extension DisputeDraft: @retroactive Identifiable {}
extension Claim: @retroactive Identifiable {}
extension Finding: @retroactive Identifiable {}
extension EvidenceDoc: @retroactive Identifiable {}
