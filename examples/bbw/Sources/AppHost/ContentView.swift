@preconcurrency import BBWFFI
@preconcurrency import ForgeKit
import ForgeAppKit
import ForgeUI
import SwiftUI

/// The app's root. ForgeKit's `ForgeRoot` shows a spinner while the Rust core
/// opens, the app once it has, or a recovery screen if it failed.
public struct ContentView: View {
    @Bindable private var host: ForgeHost<AppCore>

    public init(host: ForgeHost<AppCore>) {
        self.host = host
    }

    public var body: some View {
        ForgeRoot(host) { core in
            RootScreen(core: core, changes: host.changes)
        }
        // The BBW look, generated from the same tokens as the website
        // (BBWTheme.swift; source in GeneralKnowledge/1060 bbw/design/tokens.json).
        .forgeTheme(BBWTheme.theme)
    }
}

/// Where a tab's navigation stack can go.
enum Route: ForgeSurfaceRoute {
    case story(String)
    case investigation(String)
    case category(String)
    case area(String)

    /// A story opened from the feed and again from search is the same screen,
    /// gone back to rather than stacked twice (ForgeAppKit's Layered Navigation).
    var surfaceID: String? {
        switch self {
        case .story(let id): "story:\(id)"
        case .investigation(let id): "investigation:\(id)"
        case .category(let id): "category:\(id)"
        case .area(let id): "area:\(id)"
        }
    }
}

enum Tab: Hashable {
    case discover, investigate, report, saved
}

/// Owns the model while the core is open, and the four tabs.
private struct RootScreen: View {
    @State private var model: BBWModel
    @State private var tab: Tab = .discover
    @State private var showSettings = false
    let changes: UInt64

    init(core: AppCore, changes: UInt64) {
        _model = State(initialValue: BBWModel(core: core))
        self.changes = changes
    }

    var body: some View {
        TabView(selection: $tab) {
            stack { DiscoverView(model: model) }
                .tabItem { Label("Discover", systemImage: "newspaper") }
                .tag(Tab.discover)
                .accessibilityIdentifier("tab.discover")
            stack { InvestigateView(model: model) }
                .tabItem { Label("Investigate", systemImage: "magnifyingglass") }
                .tag(Tab.investigate)
                .accessibilityIdentifier("tab.investigate")
            stack { ReportView(model: model) }
                .tabItem { Label("Report", systemImage: "square.and.pencil") }
                .tag(Tab.report)
                .accessibilityIdentifier("tab.report")
            stack { SavedView(model: model) }
                .tabItem { Label("Saved", systemImage: "bookmark") }
                .tag(Tab.saved)
                .accessibilityIdentifier("tab.saved")
        }
        .sheet(isPresented: $showSettings) { SettingsView(model: model) }
        // Held back while Settings is up, which shows its own errors.
        .forgeAlert(showSettings ? .constant(nil) : $model.alert)
        // Rust committed a change, or the app came back: show what Rust holds now.
        .onChange(of: changes) { model.reload() }
    }

    /// Each tab has its own stack, with the account and settings button in its toolbar.
    private func stack<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        TabStack(showSettings: $showSettings, destination: { destination($0) }, root: content())
    }

    @ViewBuilder
    private func destination(_ route: Route) -> some View {
        switch route {
        case .story(let id):
            StoryDestination(model: model, storyId: id)
        case .investigation(let id):
            InvestigationView(model: model, investigationId: id)
        case .category(let id):
            FeedScreen(model: model, title: model.categoryName(id) ?? id, category: id, area: nil)
        case .area(let id):
            FeedScreen(model: model, title: model.areaName(id), category: nil, area: id)
        }
    }
}

/// One tab's navigation stack, on Layered Navigation.
private struct TabStack<Content: View, Destination: View>: View {
    @Binding var showSettings: Bool
    let destination: (Route) -> Destination
    let root: Content
    @State private var path: [Route] = []

    var body: some View {
        NavigationStack(path: $path.forgeLayered()) {
            root
                .forgeLayeredDestination(for: Route.self) { route in
                    destination(route)
                }
                .toolbar {
                    ToolbarItem(placement: .trailing) {
                        Button {
                            showSettings = true
                        } label: {
                            Label("Account and settings", systemImage: "person.crop.circle")
                        }
                        .accessibilityIdentifier("root.settings")
                    }
                }
        }
    }
}
