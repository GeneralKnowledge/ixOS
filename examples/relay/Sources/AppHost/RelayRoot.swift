@preconcurrency import RelayFFI
import ForgeAppKit
import ForgeKit
import ForgeUI
import SwiftUI

/// The app's root: messaging (Chats, the Assistant, Settings; Chat's
/// screens before Chat merged into Relay) and Relay's Devices, one tab
/// each (docs/relay-chat-merge.md, step 1). Each side keeps its own Rust
/// core and host: `ChatModel.host` (data in Application Support/Chat, as
/// before the merge) and `host` (Relay's).
public struct RelayRoot: View {
    @Bindable private var host: ForgeHost<RelayCore>
    @State private var chat: ChatModel
    @State private var tab = Tab.chats
    @State private var chatPath: [ChatRoute] = []

    enum Tab: Hashable { case chats, assistant, devices, settings }

    /// Shows `host` and `chat`, which the app keeps for the whole process
    /// (the entry point, or Device Lab, which opens Relay in a sheet many
    /// times): one core each must outlive each sheet. The entry point
    /// attaches both hosts to `ForgeLifecycle`.
    public init(host: ForgeHost<RelayCore>, chat: ChatModel) {
        self.host = host
        _chat = State(initialValue: chat)
    }

    /// The messaging model the app uses: the Keychain account, Apple's
    /// on-device model first among the assistant's engines (the laptop's
    /// server can be added in the Assistant), and the companion's voice.
    /// Device Lab adds Bonsai and the iPhone's microphone and voice.
    @MainActor
    public static func makeChatModel(
        moreEngines: [AssistantEngineChoice] = [],
        companionVoice: (@MainActor () -> CompanionVoice)? = nil
    ) -> ChatModel {
        // Apple's model runs on the Neural Engine, not Metal; whether it
        // answers with the phone locked is what Device Lab's Background AI
        // probe measures, so it is not marked as needing the GPU.
        ChatModel(
            assistantEngines: [AssistantEngineChoice(model: ForgeAppleModel(), phoneGpu: false)] + moreEngines,
            companionVoice: companionVoice)
    }

    public var body: some View {
        tabs
            #if os(iOS)
                // Face ID at launch and after a minute away, when on in Settings.
                .forgeAppLock(isEnabled: chat.phase == .ready && chat.appLock, reason: "Unlock Relay")
            #endif
            // Opens messaging's Rust core off the main thread; does nothing
            // when already open.
            .task { await chat.open() }
            // Trusted devices are conversations in Chats once Relay is open.
            .task(id: host.core != nil) {
                if let core = host.core { chat.useRelay(core) }
            }
            // A tapped message notification opens its room (rust/src/chat/alerts.rs).
            .onForgeDeepLink { link in
                guard let route = ChatLinks.route(link) else { return }
                tab = .chats
                chatPath = [route]
            }
            // Failed swipes and menu actions in messaging.
            .forgeAlert(failure: Bindable(chat).actionError)
            // Messaging's haptics, whichever tab is showing: a message in
            // another chat, a message that failed to send.
            .forgeFeedback(chat.feedback)
            // Relay's muted blue (RelayColors), for every tab and for
            // Device Lab, which shows this root in a sheet.
            .forgeTheme(RelayColors.theme)
    }

    private var tabs: some View {
        TabView(selection: $tab) {
            chats
                .tabItem { Label("Chats", systemImage: "bubble.left.and.bubble.right") }
                .badge(chat.phase == .ready ? chat.unreadConversationCount : 0)
                .tag(Tab.chats)

            if chat.phase == .ready, let assistant = chat.assistant {
                AssistantTab(model: assistant, companion: chat.companion)
                    .tabItem { Label("Assistant", systemImage: "sparkles") }
                    .tag(Tab.assistant)
            }

            ContentView(host: host)
                // A device's Message button opens its conversation here.
                .environment(\.openDeviceConversation) { endpointID in
                    tab = .chats
                    chatPath = [ChatRoute(conversationId: deviceConversationId(endpointId: endpointID))]
                }
                .tabItem { Label("Devices", systemImage: "arrow.left.arrow.right") }
                .tag(Tab.devices)

            if chat.phase == .ready {
                NavigationStack {
                    SettingsView(model: chat, relay: host.core)
                }
                .tabItem { Label("Settings", systemImage: "gearshape") }
                .tag(Tab.settings)
            }
        }
        .relayTabBarMinimizes()
    }

    /// Sign-up, the conversations, a spinner, or a recovery screen.
    @ViewBuilder private var chats: some View {
        switch chat.phase {
        case .loading:
            ForgeStateView.loading()
        case .signedOut:
            SignUpView(model: chat)
        case .ready:
            ChatsTab(model: chat, path: $chatPath)
        case .failed(let message):
            ForgeStateView.failed(
                "Can't Open Chats",
                message: message,
                retry: ForgeStateAction("Try Again", identifier: "content.retry") { Task { await chat.open() } }
            )
        }
    }
}

/// Opens a trusted device's conversation in Chats. Set by `RelayRoot`; nil
/// where Relay's Devices screen shows without Chats.
struct OpenDeviceConversationKey: EnvironmentKey {
    // Only ever nil, so no state is shared: Swift 6 can't see that for a
    // function type.
    nonisolated(unsafe) static let defaultValue: ((String) -> Void)? = nil
}

extension EnvironmentValues {
    var openDeviceConversation: ((String) -> Void)? {
        get { self[OpenDeviceConversationKey.self] }
        set { self[OpenDeviceConversationKey.self] = newValue }
    }
}
