@preconcurrency import RelayFFI
import ForgeUI
import SwiftUI
#if canImport(WebKit) && os(iOS)
import UIKit
import WebKit
#endif

/// A web workspace the companion opened (its live summary page first). The
/// page can call back into the app through one message handler; Rust
/// checks every message against this workspace's tools and grants
/// (rust/src/chat/workspace.rs), and anything that needs the person is
/// asked here, natively, never inside the page.
struct WorkspaceSheet: View {
    let model: CompanionModel
    let page: WorkspacePage
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        content
            .navigationTitle(page.title)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                        .accessibilityIdentifier("workspace.done")
                }
            }
            .confirmationDialog(
                confirmationTitle, isPresented: confirmationShown, titleVisibility: .visible,
                presenting: model.confirmation
            ) { ask in
                Button("Allow") { model.answer(ask, allowed: true) }
                    .accessibilityIdentifier("workspace.allow")
                Button("Don't Allow", role: .cancel) { model.answer(ask, allowed: false) }
                    .accessibilityIdentifier("workspace.deny")
            } message: { ask in
                Text("\(ask.purpose)\n\(ask.tool) \(ask.arguments)")
            }
    }

    @ViewBuilder
    private var content: some View {
        #if canImport(WebKit) && os(iOS)
        WorkspaceWebView(page: page) { json, reply in
            model.pageMessage(json, from: page.id, reply: reply)
        }
        .ignoresSafeArea(edges: .bottom)
        .accessibilityIdentifier("workspace.page")
        #else
        ForgeStateView.empty("Workspaces Open on iPhone", systemImage: "doc.richtext")
        #endif
    }

    private var confirmationTitle: String { "The page asks to use a tool" }

    private var confirmationShown: Binding<Bool> {
        Binding(
            get: { model.confirmation != nil },
            set: { shown in
                // Swiped away: the same as Don't Allow.
                if !shown, let ask = model.confirmation { model.answer(ask, allowed: false) }
            })
    }
}

#if canImport(WebKit) && os(iOS)
/// The page in a web view with no network access of its own: it is
/// loaded from a string with no base URL, and its one way out is the
/// `entity` message handler.
private struct WorkspaceWebView: UIViewRepresentable {
    let page: WorkspacePage
    /// A message the page posted, as JSON, and where its reply goes.
    let onMessage: @MainActor (String, @escaping (String) -> Void) -> Void

    func makeCoordinator() -> Bridge { Bridge(onMessage: onMessage) }

    func makeUIView(context: Context) -> WKWebView {
        let configuration = WKWebViewConfiguration()
        // Nothing the page stores outlives it.
        configuration.websiteDataStore = .nonPersistent()
        let content = configuration.userContentController
        // In the page's world: a handler anywhere else can't be called by
        // the page. The page can replace the wrapper below or post to the
        // handler directly, which is fine: Rust checks every message.
        content.addScriptMessageHandler(context.coordinator, contentWorld: .page, name: "entity")
        content.addUserScript(
            WKUserScript(source: Self.wrapper, injectionTime: .atDocumentStart, forMainFrameOnly: true))
        let view = WKWebView(frame: .zero, configuration: configuration)
        view.navigationDelegate = context.coordinator
        view.loadHTMLString(page.html, baseURL: nil)
        return view
    }

    func updateUIView(_ view: WKWebView, context: Context) {
        context.coordinator.onMessage = onMessage
    }

    static func dismantleUIView(_ view: WKWebView, coordinator: Bridge) {
        view.configuration.userContentController.removeScriptMessageHandler(
            forName: "entity", contentWorld: .page)
    }

    /// `entity.call(tool, args)` and `entity.note(text)`, each a promise of
    /// Rust's reply.
    static let wrapper = """
        (() => {
          let next = 0;
          const post = (message) => window.webkit.messageHandlers.entity
            .postMessage(message).then((reply) => JSON.parse(reply));
          window.entity = Object.freeze({
            call: (tool, args) => post({ op: "call", v: 1, id: String(++next), tool, args: args || {} }),
            note: (text) => post({ op: "note", v: 1, id: String(++next), text: String(text) }),
          });
        })();
        """

    @MainActor
    final class Bridge: NSObject, WKScriptMessageHandlerWithReply, WKNavigationDelegate {
        var onMessage: @MainActor (String, @escaping (String) -> Void) -> Void

        init(onMessage: @escaping @MainActor (String, @escaping (String) -> Void) -> Void) {
            self.onMessage = onMessage
        }

        func userContentController(
            _ userContentController: WKUserContentController, didReceive message: WKScriptMessage,
            replyHandler: @escaping @MainActor @Sendable (Any?, String?) -> Void
        ) {
            // Only the workspace's own page, never a frame inside it.
            guard message.frameInfo.isMainFrame,
                JSONSerialization.isValidJSONObject(message.body),
                let data = try? JSONSerialization.data(withJSONObject: message.body),
                let json = String(data: data, encoding: .utf8)
            else {
                replyHandler(#"{"status":"refused","reason":"not a message object"}"#, nil)
                return
            }
            onMessage(json) { reply in replyHandler(reply, nil) }
        }

        /// The page may not navigate anywhere: links and redirects are
        /// refused (the first load of its own HTML is allowed).
        func webView(
            _ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction
        ) async -> WKNavigationActionPolicy {
            navigationAction.navigationType == .other && navigationAction.request.url?.scheme == "about"
                ? .allow : .cancel
        }
    }
}
#endif
