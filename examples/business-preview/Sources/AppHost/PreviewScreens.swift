@preconcurrency import BusinessPreviewFFI
import ForgeAppKit
import ForgeUI
import SwiftUI
#if canImport(SafariServices) && canImport(UIKit)
    import SafariServices
#endif
#if canImport(UIKit)
    import UIKit
#endif
#if canImport(MapKit)
    import MapKit
#endif

/// One business's preview, full screen: the services-business template
/// (Home, Services, Visit) in the business's colours. Above Device Lab's own
/// controls, so the owner sees only their app.
struct PreviewRoot: View {
    @State private var model: PreviewModel
    @Environment(\.dismiss) private var dismiss

    init(core: BusinessPreviewCore, prospect: Prospect) {
        _model = State(initialValue: PreviewModel(core: core, id: prospect.id))
    }

    var body: some View {
        Group {
            switch model.state {
            case .loading:
                ForgeStateView.loading("Opening")
            case .failed(let failure):
                ForgeStateView.failed(
                    "Can't Show This Business",
                    message: failure.message,
                    retry: ForgeStateAction("Close", identifier: "preview.close") { dismiss() }
                )
            case .ready(let business):
                BusinessApp(business: business) { dismiss() }
            }
        }
        .task { await model.load() }
    }
}

/// A page opened in the in-app browser.
private struct WebPage: Identifiable {
    let url: URL
    var id: URL { url }
}

private enum PreviewTab: Hashable {
    case home, shop, services, visit
}

/// What the screens can do: open a contact or the book button, copy a
/// detail, or jump to another tab.
private struct Actions {
    let open: (String, Bool) -> Void
    let copy: (ContactView) -> Void
    let show: (PreviewTab) -> Void
}

/// The business's app. Outside presenter mode it has Done and Present
/// buttons; in presenter mode it has nothing of ours, and a long press
/// anywhere leaves it.
private struct BusinessApp: View {
    let business: BusinessView
    let close: () -> Void
    @State private var tab = PreviewTab.home
    @State private var presenting = false
    @State private var page: WebPage?
    @State private var banner: ForgeBanner<Never>?
    @State private var feedback = ForgeFeedback()
    @Environment(\.openURL) private var openURL

    var body: some View {
        let actions = Actions(open: openLink, copy: copy, show: { tab = $0 })
        TabView(selection: $tab) {
            screen { HomeScreen(business: business, actions: actions) }
                .tabItem { Label("Home", systemImage: "house").accessibilityIdentifier("preview.tab.home") }
                .tag(PreviewTab.home)
            if !business.products.isEmpty {
                screen { ShopScreen(business: business, actions: actions) }
                    .tabItem { Label("Shop", systemImage: "bag").accessibilityIdentifier("preview.tab.shop") }
                    .tag(PreviewTab.shop)
            }
            // A shop with nothing on the services list doesn't need the tab.
            if !business.serviceGroups.isEmpty || business.products.isEmpty {
                screen { ServicesScreen(business: business, actions: actions) }
                    .tabItem { Label(business.words.servicesTitle, systemImage: "list.bullet.rectangle").accessibilityIdentifier("preview.tab.services") }
                    .tag(PreviewTab.services)
            }
            screen { VisitScreen(business: business, actions: actions) }
                .tabItem { Label("Visit", systemImage: "mappin.and.ellipse").accessibilityIdentifier("preview.tab.visit") }
                .tag(PreviewTab.visit)
        }
        .forgeTheme(BrandTheme.theme(business.brand, cornerRadius: business.cornerRadius))
        .fontDesign(BrandTheme.design(business.bodyFace))
        .environment(\.headingDesign, BrandTheme.design(business.headingFace))
        .forgeFeedback(feedback)
        .sheet(item: $page) { page in
            InAppBrowser(url: page.url)
                .ignoresSafeArea()
        }
        // Presenter mode: one long press anywhere leaves it.
        .simultaneousGesture(
            LongPressGesture(minimumDuration: 1.2).onEnded { _ in
                if presenting { presenting = false }
            },
            including: presenting ? .all : .subviews
        )
        .accessibilityAction(.escape) {
            if presenting { presenting = false } else { close() }
        }
    }

    /// One tab's stack, with the concept label and our controls.
    private func screen<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        NavigationStack {
            content()
                .safeAreaInset(edge: .top, spacing: 0) {
                    if let label = business.conceptLabel {
                        ConceptLabel(text: label)
                    }
                }
                .toolbar {
                    if !presenting {
                        ToolbarItem(placement: .cancellationAction) {
                            Button("Done", action: close)
                                .accessibilityIdentifier("preview.done")
                        }
                        ToolbarItem(placement: .primaryAction) {
                            Button("Present", systemImage: "play.rectangle") { presenting = true }
                                .accessibilityIdentifier("preview.present")
                                .accessibilityHint("Hides these buttons. A long press anywhere brings them back.")
                        }
                    }
                }
        }
        .forgeBanner($banner)
    }

    /// Their own page in the in-app browser; a call, an email or Maps
    /// through the system.
    private func openLink(_ url: String, inApp: Bool) {
        guard let url = URL(string: url) else { return }
        if inApp {
            page = WebPage(url: url)
        } else {
            openURL(url)
        }
    }

    /// Puts the detail as written (the number, the address) on the clipboard.
    private func copy(_ contact: ContactView) {
        #if canImport(UIKit)
            UIPasteboard.general.string = Contacts.copyText(contact)
        #endif
        feedback.play(.success)
        banner = ForgeBanner("\(Contacts.noun(contact.kind)) copied", duration: 2)
    }
}

/// The label every screen of a concept preview carries (Rust decides when).
private struct ConceptLabel: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.footnote.weight(.semibold))
            .multilineTextAlignment(.center)
            .padding(.vertical, 6)
            .padding(.horizontal)
            .frame(maxWidth: .infinity)
            .background(.regularMaterial)
            .accessibilityIdentifier("preview.concept")
    }
}

/// The business's colours and corners as a ForgeUI theme, so every control
/// wears them, and its fonts as the nearest Apple system face.
enum BrandTheme {
    static func theme(_ brand: BrandColors?, cornerRadius: UInt32?) -> ForgeTheme {
        var theme = palette(brand)
        if let points = cornerRadius {
            // The store's button radius sets buttons and fields; cards and
            // sheets follow it, so a square-cornered store stays square.
            let m = Double(min(points, 24))
            theme.radius = ForgeRadius(s: min(7, m), m: m, l: max(m, 4), xl: max(m, 8))
        }
        return theme
    }

    static func design(_ face: FontFace) -> Font.Design {
        switch face {
        case .standard: .default
        case .serif: .serif
        case .rounded: .rounded
        case .mono: .monospaced
        }
    }

    private static func palette(_ brand: BrandColors?) -> ForgeTheme {
        guard let brand else { return ForgeTheme(accent: .blue) }
        let light = ForgeToneColors(
            solid: ForgeRGBA(hex: brand.lightSolid), onSolid: ForgeRGBA(hex: brand.lightOnSolid),
            text: ForgeRGBA(hex: brand.lightText), softOpacity: ForgePalette.lightSoft)
        let dark = ForgeToneColors(
            solid: ForgeRGBA(hex: brand.darkSolid), onSolid: ForgeRGBA(hex: brand.darkOnSolid),
            text: ForgeRGBA(hex: brand.darkText), softOpacity: ForgePalette.darkSoft)
        return ForgeTheme(palette: ForgePalette.standard.withAccent(light: light, dark: dark))
    }
}

/// How each kind of contact is named, drawn and opened.
private enum Contacts {
    static func symbol(_ kind: ContactKind) -> String {
        switch kind {
        case .phone: "phone.fill"
        case .email: "envelope.fill"
        case .address: "mappin.and.ellipse"
        case .website: "safari.fill"
        }
    }

    static func noun(_ kind: ContactKind) -> String {
        switch kind {
        case .phone: "Phone number"
        case .email: "Email address"
        case .address: "Address"
        case .website: "Web address"
        }
    }

    static func hint(_ kind: ContactKind) -> String {
        switch kind {
        case .phone: "Calls them."
        case .email: "Writes them an email."
        case .address: "Shows it in Maps."
        case .website: "Opens the page."
        }
    }

    /// What Copy puts on the clipboard: the row's words, except for a
    /// website, whose row shows only the site's name.
    static func copyText(_ contact: ContactView) -> String {
        contact.kind == .website ? contact.url : contact.label
    }

    static func first(_ business: BusinessView, _ kind: ContactKind) -> ContactView? {
        business.contact.first { $0.kind == kind }
    }
}

/// Today in Rust's terms: 0 is Monday, and minutes since midnight.
private enum Today {
    static let days = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"]

    static func weekday(_ date: Date) -> UInt8 {
        // Calendar counts Sunday as 1.
        UInt8((Calendar.current.component(.weekday, from: date) + 5) % 7)
    }

    static func minute(_ date: Date) -> UInt32 {
        let parts = Calendar.current.dateComponents([.hour, .minute], from: date)
        return UInt32((parts.hour ?? 0) * 60 + (parts.minute ?? 0))
    }

    static func name(_ date: Date) -> String {
        days[Int(weekday(date))]
    }

    static func status(_ business: BusinessView, at date: Date) -> OpenStatus? {
        businessPreviewOpenStatus(spans: business.openSpans, weekday: weekday(date), minute: minute(date))
    }
}

/// "Open until 19:00" with a coloured dot, kept current.
private struct OpenNow: View {
    let business: BusinessView
    var onBrand = false
    @Environment(\.forgeTheme) private var theme

    var body: some View {
        TimelineView(.periodic(from: .now, by: 60)) { context in
            if let status = Today.status(business, at: context.date) {
                HStack(spacing: 6) {
                    Circle()
                        .fill(status.open ? Color.green : Color.orange)
                        .frame(width: 8, height: 8)
                    Text(status.open ? "Open" : "Closed")
                        .fontWeight(.semibold)
                    Text("·")
                    Text(status.text)
                }
                .font(.subheadline)
                .foregroundStyle(onBrand ? theme.colors.accent.onSolid : theme.colors.textPrimary)
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(
                    onBrand ? AnyShapeStyle(Color.black.opacity(0.18)) : AnyShapeStyle(theme.colors.surface),
                    in: Capsule())
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("preview.open-status")
            }
        }
    }
}

/// A picture from the pack, decoded at the size shown.
private struct PackImage: View {
    let path: String
    let width: CGFloat
    var fit = false
    @State private var image: CGImage?
    @Environment(\.displayScale) private var displayScale

    var body: some View {
        Group {
            if let image {
                Image(decorative: image, scale: 1)
                    .resizable()
                    .aspectRatio(contentMode: fit ? .fit : .fill)
            } else {
                ForgeThumbnailPlaceholder(.loading)
            }
        }
        .task(id: path) {
            image = await ForgeImages.thumbnail(
                of: URL(fileURLWithPath: path), maxPixels: ForgeImages.pixels(width, scale: displayScale))
        }
    }
}

/// The logo on a white tile, or the business's initials when there is none.
private struct LogoTile: View {
    let business: BusinessView
    let size: CGFloat
    @Environment(\.forgeTheme) private var theme

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: size * 0.24, style: .continuous)
        Group {
            if let logo = business.logoPath {
                PackImage(path: logo, width: size, fit: true)
                    .padding(size * 0.1)
                    .background(Color.white)
            } else {
                Text(Self.initials(business.name))
                    .font(.system(size: size * 0.38, weight: .bold, design: .rounded))
                    .foregroundStyle(theme.colors.accent.solid)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(Color.white)
            }
        }
        .frame(width: size, height: size)
        .clipShape(shape)
        .overlay(shape.strokeBorder(.black.opacity(0.08)))
        .shadow(color: .black.opacity(0.18), radius: 10, y: 4)
        .accessibilityLabel("\(business.name) logo")
    }

    /// "CC Equestrian" -> "CE"; leading "The" is skipped.
    static func initials(_ name: String) -> String {
        let words = name.split(separator: " ").filter { $0.lowercased() != "the" }
        return words.prefix(2).compactMap { $0.first.map(String.init) }.joined().uppercased()
    }
}

// MARK: Home

private struct HomeScreen: View {
    let business: BusinessView
    let actions: Actions
    @Environment(\.forgeTheme) private var theme
    @ScaledMetric(relativeTo: .largeTitle) private var logoSize: CGFloat = 84

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: theme.spacing.l) {
                header
                VStack(alignment: .leading, spacing: theme.spacing.l) {
                    QuickActions(business: business, actions: actions)
                    if let book = business.book {
                        BookButton(book: book, open: actions.open)
                    }
                    shopShelf
                    featured
                    todayCard
                    if let description = business.description {
                        ForgeCard {
                            Text("About")
                                .font(.headline)
                                .accessibilityAddTraits(.isHeader)
                            Text(description)
                                .font(.body)
                                .foregroundStyle(theme.colors.textPrimary)
                        }
                    }
                    if let address = Contacts.first(business, .address) {
                        Button {
                            actions.show(.visit)
                        } label: {
                            MapCard(name: business.name, address: address.label, height: 150)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("Map: \(address.label)")
                        .accessibilityHint("Shows how to find them.")
                        .accessibilityIdentifier("preview.home.map")
                    }
                }
                .padding(.horizontal)
            }
            .padding(.bottom, theme.spacing.xl)
        }
        .background(theme.colors.groupedBackground.ignoresSafeArea())
        .navigationTitle(business.name)
        .navigationBarTitleDisplayMode(.inline)
    }

    /// The business's colour (or its own picture) with the logo, name and
    /// whether they're open.
    private var header: some View {
        ZStack(alignment: .bottomLeading) {
            Group {
                if let hero = business.heroPath {
                    PackImage(path: hero, width: 500)
                        .overlay(LinearGradient(
                            colors: [.clear, .black.opacity(0.65)], startPoint: .top, endPoint: .bottom))
                } else {
                    LinearGradient(
                        colors: [theme.colors.accent.solid, theme.colors.accent.solid.opacity(0.78)],
                        startPoint: .topLeading, endPoint: .bottomTrailing)
                }
            }
            .frame(height: 250)
            .frame(maxWidth: .infinity)
            .clipped()
            .accessibilityHidden(true)

            VStack(alignment: .leading, spacing: theme.spacing.s) {
                LogoTile(business: business, size: logoSize)
                Text(business.name)
                    .font(.largeTitle.bold())
                    .headingDesign()
                    .lineLimit(2)
                    .minimumScaleFactor(0.7)
                    .accessibilityAddTraits(.isHeader)
                    .accessibilityIdentifier("preview.name")
                Text(business.tagline ?? business.category)
                    .font(.headline)
                    .opacity(0.9)
                    .lineLimit(2)
                OpenNow(business: business, onBrand: true)
            }
            .foregroundStyle(business.heroPath == nil ? theme.colors.accent.onSolid : .white)
            .padding()
        }
    }

    /// The first few services, as cards to swipe through.
    @ViewBuilder
    private var featured: some View {
        if !business.serviceGroups.isEmpty {
            VStack(alignment: .leading, spacing: theme.spacing.s) {
                ForgeSectionHeader(
                    LocalizedStringKey(business.words.servicesTitle), actionTitle: "See All"
                ) { actions.show(.services) }
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: theme.spacing.m) {
                        ForEach(Array(business.serviceGroups.prefix(6).enumerated()), id: \.offset) { index, group in
                            Button {
                                actions.show(.services)
                            } label: {
                                FeaturedCard(group: group)
                            }
                            .buttonStyle(.plain)
                            .accessibilityIdentifier("preview.home.service.\(index)")
                        }
                    }
                    .padding(.vertical, 4)
                }
                .scrollClipDisabled()
            }
        }
    }

    /// The first few products, each opening its page on their store.
    @ViewBuilder
    private var shopShelf: some View {
        if !business.products.isEmpty {
            VStack(alignment: .leading, spacing: theme.spacing.s) {
                ForgeSectionHeader("Shop", actionTitle: "See All") { actions.show(.shop) }
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(alignment: .top, spacing: theme.spacing.m) {
                        ForEach(Array(business.products.prefix(8).enumerated()), id: \.offset) { index, product in
                            ProductLink(business: business, product: product, actions: actions, width: 150)
                                .accessibilityIdentifier("preview.home.product.\(index)")
                        }
                    }
                    .padding(.vertical, 4)
                }
                .scrollClipDisabled()
            }
        }
    }

    /// Today's hours, with the full week one tap away.
    @ViewBuilder
    private var todayCard: some View {
        if !business.hours.isEmpty {
            Button {
                actions.show(.visit)
            } label: {
                ForgeCard {
                    HStack {
                        Label("Today", systemImage: "clock")
                            .font(.headline)
                        Spacer()
                        Image(systemName: "chevron.right")
                            .font(.footnote.weight(.semibold))
                            .foregroundStyle(theme.colors.textTertiary)
                    }
                    TimelineView(.periodic(from: .now, by: 60)) { context in
                        let today = business.hours.first { $0.day == Today.name(context.date) }
                        Text(today?.times ?? "Closed today")
                            .font(.title3.weight(.semibold))
                            .foregroundStyle(theme.colors.textPrimary)
                    }
                    OpenNow(business: business)
                }
            }
            .buttonStyle(.plain)
            .accessibilityHint("Shows the opening hours for the week.")
            .accessibilityIdentifier("preview.home.today")
        }
    }
}

/// Call, Directions, Email and Website as round buttons, like a place card
/// in Maps.
private struct QuickActions: View {
    let business: BusinessView
    let actions: Actions
    @Environment(\.forgeTheme) private var theme

    var body: some View {
        let kinds: [(String, ContactKind)] = [
            ("Call", .phone), ("Directions", .address), ("Email", .email), ("Website", .website),
        ]
        let items: [(String, ContactView)] = kinds.compactMap { title, kind in
            Contacts.first(business, kind).map { (title, $0) }
        }
        if !items.isEmpty {
            HStack(spacing: theme.spacing.s) {
                ForEach(items, id: \.0) { title, contact in
                    Button {
                        actions.open(contact.url, contact.kind == .website)
                    } label: {
                        VStack(spacing: 6) {
                            Image(systemName: Contacts.symbol(contact.kind))
                                .font(.title3)
                            Text(title)
                                .font(.caption.weight(.semibold))
                                .lineLimit(1)
                                .minimumScaleFactor(0.8)
                        }
                        .frame(maxWidth: .infinity, minHeight: 64)
                        .foregroundStyle(theme.colors.accent.text)
                        .background(theme.colors.surfaceRaised, in: RoundedRectangle(cornerRadius: theme.radius.m, style: .continuous))
                    }
                    .buttonStyle(.plain)
                    .contextMenu {
                        Button("Copy \(Contacts.noun(contact.kind))", systemImage: "doc.on.doc") {
                            actions.copy(contact)
                        }
                    }
                    .accessibilityHint(Contacts.hint(contact.kind))
                    .accessibilityIdentifier("preview.home.\(title.lowercased())")
                }
            }
        }
    }
}

/// One service on the Home screen.
private struct FeaturedCard: View {
    let group: ServiceGroup
    @Environment(\.forgeTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing.xs) {
            Image(systemName: "sparkles")
                .font(.title3)
                .foregroundStyle(theme.colors.accent.text)
                .frame(width: 40, height: 40)
                .background(theme.colors.accent.soft, in: Circle())
            Spacer(minLength: 0)
            Text(group.name)
                .font(.headline)
                .headingDesign()
                .foregroundStyle(theme.colors.textPrimary)
                .lineLimit(2)
                .multilineTextAlignment(.leading)
            Text(subtitle)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(group.priceSummary == nil ? theme.colors.textSecondary : theme.colors.accent.text)
                .lineLimit(1)
        }
        .padding(theme.spacing.m)
        .frame(width: 170, height: 150, alignment: .leading)
        .background(theme.colors.surfaceRaised, in: RoundedRectangle(cornerRadius: theme.radius.l, style: .continuous))
        .shadow(color: .black.opacity(0.06), radius: 8, y: 3)
        .accessibilityElement(children: .combine)
    }

    private var subtitle: String {
        if let price = group.priceSummary { return price }
        let lengths = group.options.compactMap(\.duration)
        return lengths.isEmpty ? "Ask for a price" : lengths.joined(separator: " · ")
    }
}

/// The primary action: their own booking page, a call or an email.
private struct BookButton: View {
    let book: BookView
    let open: (String, Bool) -> Void

    var body: some View {
        Button {
            open(book.url, book.kind == .page)
        } label: {
            Label(book.label, systemImage: symbol)
                .frame(maxWidth: .infinity)
        }
        .buttonStyle(ForgeButtonStyle(.primary, expands: true))
        .accessibilityIdentifier("preview.book")
        .accessibilityHint(hint)
    }

    private var symbol: String {
        switch book.kind {
        case .page: "calendar"
        case .call: "phone"
        case .email: "envelope"
        }
    }

    private var hint: String {
        switch book.kind {
        case .page: "Opens their booking page."
        case .call: "Calls them."
        case .email: "Writes them an email."
        }
    }
}

// MARK: Shop

/// What they sell, as a photo grid, by the store's own product types when
/// it has several. Each product opens a product page; buying happens on
/// their store, never in the preview.
private struct ShopScreen: View {
    let business: BusinessView
    let actions: Actions
    @Environment(\.forgeTheme) private var theme

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: theme.spacing.l) {
                if business.productGroups.isEmpty {
                    grid(Array(business.products.indices))
                } else {
                    ForEach(Array(business.productGroups.enumerated()), id: \.offset) { _, group in
                        VStack(alignment: .leading, spacing: theme.spacing.s) {
                            Text(group.name)
                                .font(.title3.weight(.semibold))
                                .headingDesign()
                                .foregroundStyle(theme.colors.textPrimary)
                                .accessibilityAddTraits(.isHeader)
                            grid(group.products.map { Int($0) })
                        }
                    }
                }
                if business.hiddenPrices > 0 {
                    Text("Some prices are shown once the business confirms them.")
                        .font(.footnote)
                        .foregroundStyle(theme.colors.textSecondary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .padding()
        }
        .background(theme.colors.groupedBackground.ignoresSafeArea())
        .navigationTitle("Shop")
    }

    private func grid(_ indexes: [Int]) -> some View {
        LazyVGrid(
            columns: [GridItem(.adaptive(minimum: 150), spacing: theme.spacing.m, alignment: .top)],
            alignment: .leading, spacing: theme.spacing.l
        ) {
            ForEach(indexes, id: \.self) { index in
                ProductLink(business: business, product: business.products[index], actions: actions, width: nil)
                    .accessibilityIdentifier("preview.shop.product.\(index)")
            }
        }
    }
}

/// A product tile that opens its product page.
private struct ProductLink: View {
    let business: BusinessView
    let product: ProductView
    let actions: Actions
    let width: CGFloat?

    var body: some View {
        NavigationLink {
            ProductPage(business: business, product: product, actions: actions)
        } label: {
            ProductTile(product: product, width: width)
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([product.name, product.price, product.soldOut ? "Sold out" : nil]
            .compactMap { $0 }.joined(separator: ", "))
        .accessibilityHint("Shows its photos, options and details.")
        .accessibilityAddTraits(.isButton)
    }
}

/// One product: its photos, price, options and description, and a way to
/// buy it on their own store.
private struct ProductPage: View {
    let business: BusinessView
    let product: ProductView
    let actions: Actions
    @Environment(\.forgeTheme) private var theme

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: theme.spacing.l) {
                photos
                VStack(alignment: .leading, spacing: theme.spacing.s) {
                    if let kind = product.productType {
                        Text(kind)
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(theme.colors.textSecondary)
                    }
                    Text(product.name)
                        .font(.title2.bold())
                        .headingDesign()
                        .foregroundStyle(theme.colors.textPrimary)
                        .accessibilityAddTraits(.isHeader)
                        .accessibilityIdentifier("preview.product.name")
                    HStack(spacing: theme.spacing.s) {
                        if let price = product.price {
                            Text(price)
                                .font(.title3.weight(.semibold).monospacedDigit())
                                .foregroundStyle(theme.colors.accent.text)
                        }
                        if product.soldOut {
                            Text("Sold Out")
                                .font(.subheadline.weight(.semibold))
                                .padding(.horizontal, 8)
                                .padding(.vertical, 3)
                                .background(theme.colors.surfaceRaised, in: Capsule())
                        }
                    }
                }
                if let url = product.url {
                    Button {
                        actions.open(url, true)
                    } label: {
                        Label("Buy on Their Store", systemImage: "bag")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(ForgeButtonStyle(.primary, expands: true))
                    .accessibilityHint("Opens this product on \(business.name)'s own store.")
                    .accessibilityIdentifier("preview.product.buy")
                }
                if !product.variants.isEmpty {
                    ForgeCard {
                        Text("Options")
                            .font(.headline)
                            .accessibilityAddTraits(.isHeader)
                        VStack(spacing: 0) {
                            ForEach(Array(product.variants.enumerated()), id: \.offset) { index, variant in
                                if index > 0 { Divider() }
                                VariantRow(variant: variant)
                                    .accessibilityIdentifier("preview.product.variant.\(index)")
                            }
                        }
                    }
                }
                if let description = product.description {
                    ForgeCard {
                        Text("Details")
                            .font(.headline)
                            .accessibilityAddTraits(.isHeader)
                        Text(description)
                            .font(.body)
                            .foregroundStyle(theme.colors.textPrimary)
                    }
                }
                if let note = product.priceNote {
                    Text(note)
                        .font(.footnote)
                        .foregroundStyle(theme.colors.textSecondary)
                }
            }
            .padding()
        }
        .background(theme.colors.groupedBackground.ignoresSafeArea())
        .navigationTitle(product.name)
        .navigationBarTitleDisplayMode(.inline)
    }

    /// The photos to swipe through, or a placeholder when there are none.
    @ViewBuilder
    private var photos: some View {
        if product.imagePaths.count > 1 {
            ForgeThumbnail {
                TabView {
                    ForEach(product.imagePaths, id: \.self) { path in
                        PackImage(path: path, width: 400, fit: true)
                    }
                }
                .tabViewStyle(.page(indexDisplayMode: .always))
                .indexViewStyle(.page(backgroundDisplayMode: .always))
            }
            .accessibilityLabel("\(product.imagePaths.count) photos of \(product.name)")
            .accessibilityIdentifier("preview.product.photos")
        } else {
            ForgeThumbnail {
                if let path = product.imagePaths.first {
                    PackImage(path: path, width: 400, fit: true)
                } else {
                    ForgeThumbnailPlaceholder(.empty, systemImage: "bag")
                }
            }
            .accessibilityHidden(true)
        }
    }
}

private struct VariantRow: View {
    let variant: VariantView
    @Environment(\.forgeTheme) private var theme

    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            Text(variant.name)
                .font(.body)
                .foregroundStyle(variant.soldOut ? theme.colors.textSecondary : theme.colors.textPrimary)
                .frame(maxWidth: .infinity, alignment: .leading)
            if variant.soldOut {
                Text("Sold Out")
                    .font(.subheadline)
                    .foregroundStyle(theme.colors.textSecondary)
            }
            if let price = variant.price {
                Text(price)
                    .font(.body.weight(.semibold).monospacedDigit())
                    .foregroundStyle(theme.colors.accent.text)
            }
        }
        .padding(.vertical, theme.spacing.s)
        .accessibilityElement(children: .combine)
    }
}

private struct ProductTile: View {
    let product: ProductView
    let width: CGFloat?
    @Environment(\.forgeTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing.xs) {
            ForgeThumbnail {
                if let path = product.imagePaths.first {
                    PackImage(path: path, width: width ?? 200)
                } else {
                    ForgeThumbnailPlaceholder(.empty, systemImage: "bag")
                }
            }
                .overlay(alignment: .topLeading) {
                    if product.soldOut {
                        Text("Sold Out")
                            .font(.caption.weight(.semibold))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 4)
                            .background(.regularMaterial, in: Capsule())
                            .padding(8)
                    }
                }
                .accessibilityHidden(true)
            Text(product.name)
                .font(.subheadline.weight(.semibold))
                .headingDesign()
                .foregroundStyle(theme.colors.textPrimary)
                .lineLimit(2, reservesSpace: true)
            if let price = product.price {
                Text(price)
                    .font(.subheadline.monospacedDigit())
                    .foregroundStyle(theme.colors.accent.text)
            }
        }
        .frame(width: width)
        .contentShape(Rectangle())
    }
}

// MARK: Services

private struct ServicesScreen: View {
    let business: BusinessView
    let actions: Actions
    @Environment(\.forgeTheme) private var theme

    var body: some View {
        Group {
            if business.serviceGroups.isEmpty {
                ForgeStateView.empty(
                    "No \(business.words.servicesTitle) Listed",
                    systemImage: "list.bullet.rectangle",
                    message: "Their website doesn't list them yet."
                )
            } else {
                ScrollView {
                    VStack(spacing: theme.spacing.m) {
                        ForEach(Array(business.serviceGroups.enumerated()), id: \.offset) { index, group in
                            ServiceCard(group: group, index: index, book: business.book, open: actions.open)
                                .accessibilityIdentifier("preview.service.\(index)")
                        }
                        if business.hiddenPrices > 0 {
                            Text("Some prices are shown once the business confirms them.")
                                .font(.footnote)
                                .foregroundStyle(theme.colors.textSecondary)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                    .padding()
                }
                .background(theme.colors.groupedBackground.ignoresSafeArea())
            }
        }
        .navigationTitle(business.words.servicesTitle)
    }
}

/// One service, with each length and price it comes in.
private struct ServiceCard: View {
    let group: ServiceGroup
    let index: Int
    let book: BookView?
    let open: (String, Bool) -> Void
    @Environment(\.forgeTheme) private var theme

    var body: some View {
        ForgeCard {
            HStack(alignment: .firstTextBaseline) {
                Text(group.name)
                    .font(.title3.weight(.semibold))
                    .headingDesign()
                    .foregroundStyle(theme.colors.textPrimary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .accessibilityAddTraits(.isHeader)
                if let summary = group.priceSummary, group.options.count > 1 {
                    Text(summary)
                        .font(.subheadline.weight(.semibold))
                        .forgeForeground(.accent)
                }
            }
            if let notes = group.notes {
                Text(notes)
                    .font(.subheadline)
                    .foregroundStyle(theme.colors.textSecondary)
            }
            VStack(spacing: 0) {
                ForEach(Array(group.options.enumerated()), id: \.offset) { index, option in
                    if index > 0 { Divider() }
                    OptionRow(option: option)
                }
            }
            if let book {
                Button {
                    open(book.url, book.kind == .page)
                } label: {
                    Text(book.label)
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(ForgeButtonStyle(.secondary, expands: true))
                .accessibilityLabel("\(book.label): \(group.name)")
                .accessibilityIdentifier("preview.service.\(index).book")
            }
        }
    }
}

private struct OptionRow: View {
    let option: ServiceOption
    @Environment(\.forgeTheme) private var theme

    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            VStack(alignment: .leading, spacing: 2) {
                if let duration = option.duration {
                    Label(duration, systemImage: "clock")
                        .font(.body)
                        .foregroundStyle(theme.colors.textPrimary)
                }
                if let notes = option.notes {
                    Text(notes)
                        .font(.subheadline)
                        .foregroundStyle(theme.colors.textSecondary)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Text(option.price ?? "Ask")
                .font(.body.weight(.semibold).monospacedDigit())
                .foregroundStyle(option.price == nil ? theme.colors.textSecondary : theme.colors.accent.text)
        }
        .padding(.vertical, theme.spacing.s)
        .accessibilityElement(children: .combine)
    }
}

// MARK: Visit

private struct VisitScreen: View {
    let business: BusinessView
    let actions: Actions
    @Environment(\.forgeTheme) private var theme

    var body: some View {
        List {
            if let address = Contacts.first(business, .address) {
                Section {
                    MapCard(name: business.name, address: address.label, height: 200)
                        .listRowInsets(EdgeInsets())
                        .accessibilityLabel("Map: \(address.label)")
                    Button {
                        actions.open(address.url, false)
                    } label: {
                        Label("Directions", systemImage: "arrow.triangle.turn.up.right.diamond.fill")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(ForgeButtonStyle(.primary, expands: true))
                    .listRowBackground(Color.clear)
                    .listRowInsets(EdgeInsets(top: 8, leading: 0, bottom: 0, trailing: 0))
                    .accessibilityHint("Opens Maps.")
                    .accessibilityIdentifier("preview.visit.directions")
                }
            }
            if !business.hours.isEmpty {
                Section {
                    TimelineView(.periodic(from: .now, by: 60)) { context in
                        let today = Today.name(context.date)
                        VStack(spacing: 0) {
                            ForEach(business.hours, id: \.day) { day in
                                HStack {
                                    Text(day.day)
                                    Spacer()
                                    Text(day.times)
                                        .monospacedDigit()
                                        .multilineTextAlignment(.trailing)
                                }
                                .font(day.day == today ? .body.weight(.semibold) : .body)
                                .foregroundStyle(day.day == today ? theme.colors.accent.text : theme.colors.textPrimary)
                                .padding(.vertical, 6)
                                .accessibilityElement(children: .combine)
                                .accessibilityIdentifier("preview.hours.\(day.day.lowercased())")
                            }
                        }
                    }
                } header: {
                    HStack {
                        Text("Opening Hours")
                        Spacer()
                        OpenNow(business: business)
                            .textCase(nil)
                    }
                }
            }
            if !business.contact.isEmpty {
                Section {
                    ForEach(Array(business.contact.enumerated()), id: \.offset) { index, contact in
                        ContactRow(contact: contact, actions: actions)
                            .accessibilityIdentifier("preview.contact.\(index)")
                    }
                } header: {
                    Text("Contact")
                } footer: {
                    Text("Tap the copy button to copy a detail.")
                }
            }
            if let book = business.book {
                Section {
                    BookButton(book: book, open: actions.open)
                        .listRowInsets(EdgeInsets())
                        .listRowBackground(Color.clear)
                }
            }
        }
        .overlay {
            if business.hours.isEmpty && business.contact.isEmpty && business.book == nil {
                ForgeStateView.empty(
                    "No Visiting Details",
                    systemImage: "mappin.slash",
                    message: "Their website doesn't give an address, hours or a phone number."
                )
            }
        }
        .navigationTitle("Visit")
    }
}

/// A contact: tap the row to call, email or open it; tap the copy button
/// (or press and hold) to copy it.
private struct ContactRow: View {
    let contact: ContactView
    let actions: Actions
    @Environment(\.forgeTheme) private var theme

    var body: some View {
        HStack(spacing: theme.spacing.m) {
            Button {
                actions.open(contact.url, contact.kind == .website)
            } label: {
                HStack(spacing: theme.spacing.m) {
                    Image(systemName: Contacts.symbol(contact.kind))
                        .font(.body)
                        .foregroundStyle(theme.colors.accent.onSolid)
                        .frame(width: 32, height: 32)
                        .background(theme.colors.accent.solid, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    Text(contact.label)
                        .foregroundStyle(theme.colors.textPrimary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .multilineTextAlignment(.leading)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint(Contacts.hint(contact.kind))

            Button {
                actions.copy(contact)
            } label: {
                Image(systemName: "doc.on.doc")
                    .font(.body)
                    .foregroundStyle(theme.colors.accent.text)
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.borderless)
            .accessibilityLabel("Copy \(Contacts.noun(contact.kind))")
            .accessibilityIdentifier("preview.contact.copy.\(contact.kind)")
        }
        .contextMenu {
            Button("Copy \(Contacts.noun(contact.kind))", systemImage: "doc.on.doc") {
                actions.copy(contact)
            }
        }
    }
}

/// A map of the address, found by Apple Maps. Shows the address alone
/// until (or unless) Maps finds it.
private struct MapCard: View {
    let name: String
    let address: String
    let height: CGFloat
    @Environment(\.forgeTheme) private var theme
    #if canImport(MapKit)
        @State private var place: CLLocationCoordinate2D?
    #endif

    var body: some View {
        ZStack(alignment: .bottomLeading) {
            #if canImport(MapKit)
                if let place {
                    Map(initialPosition: .region(MKCoordinateRegion(
                        center: place, latitudinalMeters: 900, longitudinalMeters: 900))) {
                        Marker(name, coordinate: place)
                            .tint(theme.colors.accent.solid)
                    }
                    .allowsHitTesting(false)
                } else {
                    fallback
                }
            #else
                fallback
            #endif
            Text(address)
                .font(.footnote.weight(.semibold))
                .foregroundStyle(theme.colors.textPrimary)
                .lineLimit(2)
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                .padding(10)
        }
        .frame(height: height)
        .frame(maxWidth: .infinity)
        .clipShape(RoundedRectangle(cornerRadius: theme.radius.l, style: .continuous))
        #if canImport(MapKit)
            .task(id: address) { place = await Self.find(address) }
        #endif
    }

    private var fallback: some View {
        ZStack {
            theme.colors.accent.soft
            Image(systemName: "map")
                .font(.system(size: 40))
                .foregroundStyle(theme.colors.accent.text)
        }
    }

    #if canImport(MapKit)
        private static func find(_ address: String) async -> CLLocationCoordinate2D? {
            let request = MKLocalSearch.Request()
            request.naturalLanguageQuery = address
            guard let response = try? await MKLocalSearch(request: request).start() else { return nil }
            return response.mapItems.first?.placemark.coordinate
        }
    #endif
}

// MARK: In-app browser

/// Their own page, in Safari's in-app view: honest about where it is (the
/// address bar shows their site), and nothing pretends to be connected.
private struct InAppBrowser: View {
    let url: URL
    @Environment(\.openURL) private var openURL

    var body: some View {
        #if canImport(SafariServices) && canImport(UIKit)
            SafariView(url: url)
        #else
            Button("Open in Browser") { openURL(url) }
        #endif
    }
}

#if canImport(SafariServices) && canImport(UIKit)
    private struct SafariView: UIViewControllerRepresentable {
        let url: URL

        func makeUIViewController(context: Context) -> SFSafariViewController {
            SFSafariViewController(url: url)
        }

        func updateUIViewController(_ controller: SFSafariViewController, context: Context) {}
    }
#endif

/// The store's heading face, for the few headings that carry it (the
/// business's name, product names, group titles). Body text takes the
/// body face from the root.
private struct HeadingDesignKey: EnvironmentKey {
    static let defaultValue: Font.Design = .default
}

extension EnvironmentValues {
    var headingDesign: Font.Design {
        get { self[HeadingDesignKey.self] }
        set { self[HeadingDesignKey.self] = newValue }
    }
}

private struct HeadingDesign: ViewModifier {
    @Environment(\.headingDesign) private var design
    func body(content: Content) -> some View { content.fontDesign(design) }
}

extension View {
    func headingDesign() -> some View { modifier(HeadingDesign()) }
}
