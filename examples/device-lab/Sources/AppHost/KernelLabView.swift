import SwiftUI

#if canImport(UIKit)
    import UIKit
#endif

/// Kernel Lab: one button that times Metal kernels for Bonsai's weights on
/// this phone's GPU (KernelLabModel, KernelLabMetal).
struct KernelLabView: View {
    @Bindable var model: KernelLabModel

    var body: some View {
        List {
            Section {
                Button {
                    Task { await model.run() }
                } label: {
                    Label(model.running ? "Running…" : "Run", systemImage: "gauge.with.dots.needle.67percent")
                }
                .disabled(!model.canRun)
                .accessibilityIdentifier("kernelLab.run")
                Text(model.status)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .accessibilityIdentifier("kernelLab.status")
                if let error = model.error {
                    Text(error)
                        .font(.footnote)
                        .foregroundStyle(.red)
                        .accessibilityIdentifier("kernelLab.error")
                }
            } footer: {
                Text(
                    "Times llama.cpp's Q2_0 kernel against 1.75-bit ternary kernels on random weights at Bonsai-9B's shapes, "
                        + "with one weight read feeding 1, 2, 3 and 5 columns. About a minute; uses up to about 1 GB of memory while it runs."
                )
            }
            if let report = model.report {
                Section("Verdict") {
                    ForEach(Array(report.lines.enumerated()), id: \.offset) { _, line in
                        Text(line)
                            .font(.footnote)
                            .textSelection(.enabled)
                    }
                }
                ForEach(KernelLabShape.all, id: \.self) { shape in
                    Section(shape.name) {
                        ForEach(report.results.filter { $0.shape == shape }) { result in
                            LabeledContent(
                                "\(result.variant.title), \(result.columns) col",
                                value: "\(KernelLabReport.format(result.gigabytesPerSecond, digits: 1)) GB/s"
                                    + (result.passed ? "" : " WRONG"))
                        }
                    }
                }
            }
            if model.report != nil || model.error != nil {
                Section {
                    ShareLink(item: model.shareText) {
                        Label("Share results", systemImage: "square.and.arrow.up")
                    }
                    .accessibilityIdentifier("kernelLab.share")
                    #if canImport(UIKit)
                        Button {
                            UIPasteboard.general.string = model.shareText
                        } label: {
                            Label("Copy results", systemImage: "doc.on.doc")
                        }
                        .accessibilityIdentifier("kernelLab.copy")
                    #endif
                }
            }
        }
        .groupedList()
        .navigationTitle("Kernel Lab")
        .inlineNavigationTitle()
    }
}

extension KernelLabView {
    /// The phone's runner; nil where Metal is missing (Linux checks).
    static var runner: (any KernelLabRunning)? {
        #if canImport(Metal)
            KernelLabMetal.make()
        #else
            nil
        #endif
    }
}
