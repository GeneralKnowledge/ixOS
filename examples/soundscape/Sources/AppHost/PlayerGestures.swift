#if os(iOS)
import SwiftUI

/// Swiping across what's playing changes the song: left for the next one,
/// right for the one before, and (where `up` is given) up to open it. What
/// is under the finger follows it, stretching against an edge with no song
/// beyond, and springs back. A skip taps lightly.
///
/// The buttons stay the way to do the same with VoiceOver; this is a
/// shortcut for a thumb, not the only way.
struct SkipSwipe: ViewModifier {
    var enabled = true
    let hasNext: Bool
    let hasPrevious: Bool
    let next: () -> Void
    let previous: () -> Void
    var up: (() -> Void)?
    /// How far a drag must go to count, or a quick flick a little less.
    var threshold: CGFloat = 70

    @State private var offset: CGFloat = 0
    @State private var skips = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .offset(x: offset)
            .opacity(1 - min(Double(abs(offset)) / 400, 0.4))
            .gesture(drag, including: enabled ? .all : .subviews)
            .sensoryFeedback(.impact(weight: .light), trigger: skips)
    }

    private var drag: some Gesture {
        DragGesture(minimumDistance: 16)
            .onChanged { value in
                let dx = value.translation.width
                // Mostly sideways only: a pull down still closes a sheet.
                guard abs(dx) > abs(value.translation.height) else {
                    if offset != 0 { offset = 0 }
                    return
                }
                let canGo = dx < 0 ? hasNext : hasPrevious
                offset = canGo ? dx : dx / 4
            }
            .onEnded { value in
                let dx = value.translation.width
                let dy = value.translation.height
                let flick = value.predictedEndTranslation.width
                if abs(dx) > abs(dy) {
                    if (dx < -threshold || flick < -threshold * 2), hasNext {
                        skips += 1
                        next()
                    } else if (dx > threshold || flick > threshold * 2), hasPrevious {
                        skips += 1
                        previous()
                    }
                } else if let up, dy < -threshold / 2 || value.predictedEndTranslation.height < -threshold {
                    up()
                }
                withAnimation(reduceMotion ? nil : .spring(response: 0.35, dampingFraction: 0.8)) {
                    offset = 0
                }
            }
    }
}

extension View {
    /// See `SkipSwipe`.
    func skipSwipe(enabled: Bool = true, hasNext: Bool, hasPrevious: Bool,
                   next: @escaping () -> Void, previous: @escaping () -> Void,
                   up: (() -> Void)? = nil) -> some View {
        modifier(SkipSwipe(enabled: enabled, hasNext: hasNext, hasPrevious: hasPrevious,
                           next: next, previous: previous, up: up))
    }
}

/// The mark on the song playing, in any list: three bars that bounce while
/// it plays and rest low while it's paused. Still under Reduce Motion.
struct PlayingMark: View {
    let playing: Bool

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @ScaledMetric private var height: CGFloat = 12

    var body: some View {
        TimelineView(.animation(minimumInterval: 1.0 / 20, paused: !playing || reduceMotion)) { context in
            let t = context.date.timeIntervalSinceReferenceDate
            HStack(alignment: .bottom, spacing: max(height / 8, 1.5)) {
                ForEach(0..<3, id: \.self) { bar in
                    Capsule()
                        .fill(.tint)
                        .frame(width: max(height / 4.5, 2), height: height * level(bar, at: t))
                }
            }
            .frame(height: height, alignment: .bottom)
        }
        .accessibilityElement()
        .accessibilityLabel(playing ? "Playing" : "Paused")
    }

    /// How high a bar stands, 0.25 to 1: three uneven waves while playing,
    /// fixed steps when paused or under Reduce Motion.
    private func level(_ bar: Int, at t: TimeInterval) -> CGFloat {
        let rest: [CGFloat] = [0.45, 0.8, 0.6]
        guard playing, !reduceMotion else { return playing ? rest[bar] : 0.3 }
        let speeds = [7.1, 9.3, 5.7]
        let phases = [0.0, 1.7, 3.1]
        let wave = (sin(t * speeds[bar] + phases[bar]) + sin(t * speeds[bar] * 0.53 + phases[bar] * 2)) / 2
        return 0.25 + 0.75 * CGFloat((wave + 1) / 2)
    }
}
#endif
