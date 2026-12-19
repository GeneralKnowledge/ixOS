@preconcurrency import BBWFFI
import ForgeUI
import SwiftUI

/// Account and settings: where the stories come from. Sign in with Apple
/// arrives with the community service (the next milestone).
struct SettingsView: View {
    let model: BBWModel
    @State private var server = ""
    @State private var error: String?
    @State private var busy = false
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    LabeledContent("Showing", value: model.info.source == .demo ? "Fictional demo" : "BBW server")
                    LabeledContent("Stories", value: model.info.stories, format: .number)
                    LabeledContent("Analyses kept offline", value: model.info.articlesOffline, format: .number)
                } header: {
                    Text("Stories")
                }

                Section {
                    TextField("https://…/api/v1", text: $server)
                        .urlEntry()
                        .accessibilityIdentifier("settings.server")
                    if let error {
                        Text(error).forgeForeground(.danger).accessibilityIdentifier("settings.error")
                    }
                    Button(busy ? "Connecting…" : "Use This Server") { apply(server) }
                        .disabled(busy || server.trimmingCharacters(in: .whitespaces).isEmpty)
                        .accessibilityIdentifier("settings.useServer")
                    Button("Use the Fictional Demo") { apply("") }
                        .disabled(busy)
                        .accessibilityIdentifier("settings.useDemo")
                } header: {
                    Text("BBW server")
                } footer: {
                    Text("A server on your own network (for example over Tailscale) may use plain http.")
                }

                Section {
                    ParodyNotice()
                }
            }
            .navigationTitle("Account and settings")
            .inlineNavigationTitle()
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                        .accessibilityIdentifier("settings.done")
                }
            }
            .onAppear { server = model.info.server ?? "" }
        }
    }

    private func apply(_ url: String) {
        busy = true
        error = nil
        Task {
            defer { busy = false }
            do {
                try await model.setServer(url)
            } catch let AppError.InvalidInput(_, reason) {
                error = reason
            } catch {
                self.error = error.localizedDescription
            }
        }
    }
}
